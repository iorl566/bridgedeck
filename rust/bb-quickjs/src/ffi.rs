//! FFI glue for the vendored QuickJS engine (`shim.c`).

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::page;
use crate::{BridgeHost, HostError, LogEntry};

#[repr(C)]
struct BbHost {
    opaque: *mut c_void,
    page: Option<
        extern "C" fn(*mut c_void, *const c_char, usize, *const c_char, usize) -> *mut c_char,
    >,
    log: Option<extern "C" fn(*mut c_void, *const c_char, usize, *const c_char, usize)>,
    free_string: Option<extern "C" fn(*mut c_void, *mut c_char)>,
    interrupted: Option<extern "C" fn(*mut c_void) -> c_int>,
}

#[repr(C)]
struct BbEvalResult {
    ok: c_int,
    payload: *mut c_char,
    name: *mut c_char,
    stack: *mut c_char,
}

extern "C" {
    fn bb_eval(
        source: *const c_char,
        source_len: usize,
        filename: *const c_char,
        host: *mut BbHost,
        memory_limit: usize,
        stack_limit: usize,
        out: *mut BbEvalResult,
    );
    fn bb_free_eval(out: *mut BbEvalResult);
}

struct EngineState {
    host: Box<dyn BridgeHost>,
    deadline: Instant,
    interrupted: bool,
    logs: Vec<LogEntry>,
}

pub(crate) struct EngineResult {
    /// On success: the JSON string returned by the script wrapper.
    pub payload: Option<String>,
    /// On an engine-level failure (syntax error, interrupt, OOM, ...):
    /// the exception message.
    pub error: Option<String>,
    pub logs: Vec<LogEntry>,
    pub interrupted: bool,
}

fn bytes_to_string(ptr: *const c_char, len: usize) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: ptr/len come from the QuickJS C API (or a static buffer) and are only read within this call.
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len) };
    String::from_utf8_lossy(bytes).into_owned()
}

fn take_c_string(ptr: *mut c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    Some(
        // SAFETY: ptr is a non-null NUL-terminated C string from the QuickJS API, valid for this call.
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned(),
    )
}

/// `__bbPage(name, argsJson)` host callback.
///
/// Mirrors the Node host: parse the JSON argument array, run the page mapping
/// (blocking RPC through [`BridgeHost`]), and return `{ok, value}` or
/// `{ok:false, error:{code, message, data}}` as JSON. `argsJson` that is not an
/// array is wrapped into a single argument; malformed JSON becomes `[]`.
extern "C" fn page_cb(
    opaque: *mut c_void,
    name: *const c_char,
    name_len: usize,
    args: *const c_char,
    args_len: usize,
) -> *mut c_char {
    // SAFETY: opaque is the EngineState that owns the running engine and lives
    // for the whole bb_eval call; the engine calls this synchronously.
    let state = unsafe { &mut *(opaque as *mut EngineState) };
    let name = bytes_to_string(name, name_len);
    let args_text = bytes_to_string(args, args_len);

    let outcome = catch_unwind(AssertUnwindSafe(|| -> Result<Value, HostError> {
        let parsed: Value = if args_text.trim().is_empty() {
            json!([])
        } else {
            serde_json::from_str(&args_text).unwrap_or_else(|_| json!([]))
        };
        let arguments = match parsed {
            Value::Array(items) => items,
            other => vec![other],
        };
        page::dispatch(state.host.as_mut(), &name, &arguments)
    }));

    let reply = match outcome {
        Ok(Ok(value)) => json!({"ok": true, "value": value}),
        Ok(Err(error)) => json!({
            "ok": false,
            "error": {
                "code": error.code,
                "message": error.message,
                "data": error.data.unwrap_or(Value::Null),
            }
        }),
        Err(_) => json!({
            "ok": false,
            "error": {
                "code": "E_EXEC_FAILED",
                "message": "page 回调执行失败",
                "data": null
            }
        }),
    };
    let text = serde_json::to_string(&reply).unwrap_or_else(|_| "null".to_string());
    reply_c_string(text)
}

fn reply_c_string(text: String) -> *mut c_char {
    match CString::new(text) {
        Ok(value) => value.into_raw(),
        Err(_) => CString::new(
            "{\"ok\":false,\"error\":{\"code\":\"E_EXEC_FAILED\",\"message\":\"host reply serialization failed\",\"data\":null}}",
        )
        .unwrap_or_default()
        .into_raw(),
    }
}

/// `__bbLog(level, text)` host callback.
extern "C" fn log_cb(
    opaque: *mut c_void,
    level: *const c_char,
    level_len: usize,
    text: *const c_char,
    text_len: usize,
) {
    // SAFETY: same lifetime argument as page_cb.
    let state = unsafe { &mut *(opaque as *mut EngineState) };
    state.logs.push(LogEntry {
        level: bytes_to_string(level, level_len),
        text: bytes_to_string(text, text_len),
    });
}

extern "C" fn free_string_cb(_opaque: *mut c_void, text: *mut c_char) {
    if !text.is_null() {
        // SAFETY: every non-null pointer here comes from CString::into_raw.
        unsafe { drop(CString::from_raw(text)) };
    }
}

/// Interrupt handler: returning non-zero makes QuickJS throw its uncatchable
/// `InternalError: interrupted`, which is how `while (true) {}` is stopped.
extern "C" fn interrupted_cb(opaque: *mut c_void) -> c_int {
    // SAFETY: same lifetime argument as page_cb.
    let state = unsafe { &mut *(opaque as *mut EngineState) };
    if Instant::now() >= state.deadline {
        state.interrupted = true;
        1
    } else {
        0
    }
}

/// Evaluates one program string and returns its wrapper payload or error.
///
/// `effective_timeout_ms` is already clamped by the caller (Node semantics:
/// at least 1000 ms; 0 falls back to the 30 s default).
pub(crate) fn eval(
    program: &str,
    host: Box<dyn BridgeHost>,
    effective_timeout_ms: u64,
) -> EngineResult {
    let mut state = EngineState {
        host,
        deadline: Instant::now() + Duration::from_millis(effective_timeout_ms),
        interrupted: false,
        logs: Vec::new(),
    };
    let mut bridge = BbHost {
        opaque: (&mut state as *mut EngineState).cast::<c_void>(),
        page: Some(page_cb),
        log: Some(log_cb),
        free_string: Some(free_string_cb),
        interrupted: Some(interrupted_cb),
    };
    let mut result = BbEvalResult {
        ok: 0,
        payload: std::ptr::null_mut(),
        name: std::ptr::null_mut(),
        stack: std::ptr::null_mut(),
    };
    let filename = CString::new("eval.js").unwrap_or_default();
    // QuickJS' JS_Eval contract requires input[input_len] == '\0' (it may read
    // one byte past the end while lexing). A Rust String is not NUL-terminated,
    // so copy the source and append the terminator; embedded NULs stay part of
    // the program and are rejected by the lexer like any other invalid byte.
    let mut source = Vec::with_capacity(program.len() + 1);
    source.extend_from_slice(program.as_bytes());
    source.push(0);
    // SAFETY: source is a NUL-terminated UTF-8 buffer alive across the call; result is initialized by bb_eval.
    unsafe {
        bb_eval(
            source.as_ptr().cast::<c_char>(),
            program.len(),
            filename.as_ptr(),
            &mut bridge,
            crate::DEFAULT_MEMORY_LIMIT_BYTES,
            crate::DEFAULT_STACK_LIMIT_BYTES,
            &mut result,
        );
    }
    let payload = if result.ok != 0 {
        take_c_string(result.payload)
    } else {
        None
    };
    let error = if result.ok == 0 {
        take_c_string(result.payload)
    } else {
        None
    };
    // SAFETY: result was produced by bb_eval above and is freed exactly once here.
    unsafe { bb_free_eval(&mut result) };

    EngineResult {
        payload,
        error,
        logs: std::mem::take(&mut state.logs),
        interrupted: state.interrupted,
    }
}
