//! JS bindings for `mcp/tool-args.mjs`: generated from the signatures in `port.rs` by rust-anything.
//! Regenerate with `rust-anything refresh` after changing them.

use napi_derive::napi;

pub mod js;
pub mod port;
pub mod wire;

#[allow(unused_imports)]
use serde_json::Value;

/// mimalloc: faster than the system allocator per call, and batches on all cores do not
/// serialize on it.
#[cfg(feature = "global-allocator")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub mod utf16;

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

#[allow(dead_code)]
fn run<T>(f: impl FnOnce() -> Result<T, String>) -> napi::Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
        Ok(result) => result.map_err(napi::Error::from_reason),
        Err(payload) => Err(napi::Error::from_reason(format!(
            "Rust panic: {}",
            panic_message(&*payload)
        ))),
    }
}

/// `valueType`.
#[napi(js_name = "valueType")]
pub fn value_type(value: String) -> napi::Result<String> {
    crate::run(move || {
        let value = crate::js::from_json(&value)?;
        let out = port::value_type(value)?;
        crate::js::to_json(&out)
    })
}

/// `validateToolArgs`.
#[napi(js_name = "validateToolArgs")]
pub fn validate_tool_args(schema: String, args: String) -> napi::Result<String> {
    crate::run(move || {
        let schema = crate::js::from_json(&schema)?;
        let args = crate::js::from_json(&args)?;
        let out = port::validate_tool_args(schema, args)?;
        crate::js::to_json(&out)
    })
}

/// `assertToolArgs`.
#[napi(js_name = "assertToolArgs")]
pub fn assert_tool_args(schema: String, args: String) -> napi::Result<String> {
    crate::run(move || {
        let schema = crate::js::from_json(&schema)?;
        let args = crate::js::from_json(&args)?;
        let out = port::assert_tool_args(schema, args)?;
        crate::js::to_json(&out)
    })
}

/// `formatArgErrors`.
#[napi(js_name = "formatArgErrors")]
pub fn format_arg_errors(errors: String) -> napi::Result<String> {
    crate::run(move || {
        let errors = crate::js::from_json(&errors)?;
        let out = port::format_arg_errors(errors)?;
        crate::js::to_json(&out)
    })
}

// ---- the binary wire ------------------------------------------------------------------------

type WireBuffers = (
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint8Array,
    napi::bindgen_prelude::Uint32Array,
);

thread_local! {
    static WIRE: std::cell::RefCell<Option<WireBuffers>> = const { std::cell::RefCell::new(None) };
    static PENDING: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Registers the argument, result and argument-length buffers `index.cjs` uses.
#[napi(js_name = "rustAnythingWireInit")]
pub fn rust_anything_wire_init(
    input: napi::bindgen_prelude::Uint8Array,
    output: napi::bindgen_prelude::Uint8Array,
    mut len: napi::bindgen_prelude::Uint32Array,
) {
    WIRE.with(|w| {
        let mut w = w.borrow_mut();
        if let Some((_, _, old)) = w.as_mut() {
            // SAFETY: the call is synchronous; JS does not touch `wLen` until it returns.
            let old = unsafe { old.as_mut() };
            if let Some(owner) = old.get_mut(1) {
                *owner = 0;
            }
        }
        // SAFETY: the call is synchronous; JS does not touch `wLen` until it returns.
        if let Some(owner) = unsafe { len.as_mut() }.get_mut(1) {
            *owner = 1;
        }
        *w = Some((input, output, len));
    });
}

/// Copies a result that did not fit into the (now larger) result buffer.
#[napi(js_name = "rustAnythingWireFlush")]
pub fn rust_anything_wire_flush() -> f64 {
    let bytes = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    WIRE.with(|w| {
        let mut w = w.borrow_mut();
        let Some((_, output, _)) = w.as_mut() else {
            return -1.0;
        };
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = bytes.len().min(out.len());
        out[..n].copy_from_slice(&bytes[..n]);
        n as f64
    })
}

/// Reads the argument bytes (`wLen[0]` of them), runs `f`, and writes its result; a negative
/// return is the size of a result that did not fit, kept for `rustAnythingWireFlush`.
fn wire_io(
    f: impl FnOnce(&mut wire::Reader, &mut wire::Writer) -> Result<(), String>,
) -> napi::Result<f64> {
    WIRE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some((input, output, len)) = guard.as_mut() else {
            return Err(napi::Error::from_reason(
                "rust-anything: the wire buffers are not registered",
            ));
        };
        let len = (len.first().copied().unwrap_or(0) as usize).min(input.len());
        let mut w = wire::Writer(SCRATCH.with(|s| std::mem::take(&mut *s.borrow_mut())));
        w.0.clear();
        let result = run(|| f(&mut wire::Reader::new(&input[..len]), &mut w));
        let keep = |w: wire::Writer| SCRATCH.with(|s| *s.borrow_mut() = w.0);
        match result {
            // A result of another shape than the TS type: JS runs the call through JSON.
            Err(e) if e.reason.starts_with(wire::MISMATCH) => {
                keep(w);
                return Ok(f64::NAN);
            }
            Err(e) => {
                keep(w);
                let mut m = wire::Writer::default();
                m.string16(&e.reason);
                // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
                let out = unsafe { output.as_mut() };
                if m.0.len() > out.len() {
                    return Err(e);
                }
                out[..m.0.len()].copy_from_slice(&m.0);
                return Ok(f64::INFINITY);
            }
            Ok(()) => {}
        }
        // SAFETY: the call is synchronous; JS does not touch `output` until it returns.
        let out = unsafe { output.as_mut() };
        let n = w.0.len();
        if n > out.len() {
            PENDING.with(|p| *p.borrow_mut() = w.0);
            return Ok(-(n as f64));
        }
        out[..n].copy_from_slice(&w.0);
        keep(w);
        Ok(n as f64)
    })
}

static S_VALUE_TYPE_0: wire::Schema = wire::Schema::Dyn;
static S_VALUE_TYPE_OUT: wire::Schema = wire::Schema::Dyn;

/// `valueType` over the binary wire.
#[napi(js_name = "valueTypeWire")]
pub fn value_type_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let value: serde_json::Value = wire::read_value(r, &S_VALUE_TYPE_0)?;
        let out = &port::value_type(value)?;
        wire::write_value(w, out, &S_VALUE_TYPE_OUT)?;
        Ok(())
    })
}

static S_VALIDATE_TOOL_ARGS_0: wire::Schema = wire::Schema::Dyn;
static S_VALIDATE_TOOL_ARGS_1: wire::Schema = wire::Schema::Dyn;
static S_VALIDATE_TOOL_ARGS_OUT: wire::Schema = wire::Schema::Obj(&[
    ("ok", wire::Schema::Bool),
    (
        "errors",
        wire::Schema::List(&wire::Schema::Obj(&[
            ("code", wire::Schema::Str16),
            ("path", wire::Schema::Str16),
            ("message", wire::Schema::Str16),
        ])),
    ),
]);

/// `validateToolArgs` over the binary wire.
#[napi(js_name = "validateToolArgsWire")]
pub fn validate_tool_args_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let schema: serde_json::Value = wire::read_value(r, &S_VALIDATE_TOOL_ARGS_0)?;
        let args: serde_json::Value = wire::read_value(r, &S_VALIDATE_TOOL_ARGS_1)?;
        let out = &port::validate_tool_args(schema, args)?;
        wire::write_value(w, out, &S_VALIDATE_TOOL_ARGS_OUT)?;
        Ok(())
    })
}

static S_ASSERT_TOOL_ARGS_0: wire::Schema = wire::Schema::Dyn;
static S_ASSERT_TOOL_ARGS_1: wire::Schema = wire::Schema::Dyn;
static S_ASSERT_TOOL_ARGS_OUT: wire::Schema = wire::Schema::Dyn;

/// `assertToolArgs` over the binary wire.
#[napi(js_name = "assertToolArgsWire")]
pub fn assert_tool_args_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let schema: serde_json::Value = wire::read_value(r, &S_ASSERT_TOOL_ARGS_0)?;
        let args: serde_json::Value = wire::read_value(r, &S_ASSERT_TOOL_ARGS_1)?;
        let out = &port::assert_tool_args(schema, args)?;
        wire::write_value(w, out, &S_ASSERT_TOOL_ARGS_OUT)?;
        Ok(())
    })
}

static S_FORMAT_ARG_ERRORS_0: wire::Schema = wire::Schema::Dyn;
static S_FORMAT_ARG_ERRORS_OUT: wire::Schema = wire::Schema::Dyn;

/// `formatArgErrors` over the binary wire.
#[napi(js_name = "formatArgErrorsWire")]
pub fn format_arg_errors_wire() -> napi::Result<f64> {
    wire_io(|r, w| {
        let errors: serde_json::Value = wire::read_value(r, &S_FORMAT_ARG_ERRORS_0)?;
        let out = &port::format_arg_errors(errors)?;
        wire::write_value(w, out, &S_FORMAT_ARG_ERRORS_OUT)?;
        Ok(())
    })
}
