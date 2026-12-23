// Existing style lints kept as-is to preserve byte-level behavior; gate runs clippy with -D warnings.
#![allow(
    clippy::format_in_format_args,
    clippy::manual_map,
    clippy::vec_init_then_push
)]

//! Native QuickJS exec sandbox for `bridge exec --sandbox quickjs`.
//!
//! The crate embeds the vendored QuickJS C engine (see `vendor/quickjs`) and
//! evaluates the same wrapper/prelude contract as `cli/exec-quickjs.mjs`:
//!
//! * the script body runs in a synchronous IIFE; its return value (or thrown
//!   error with `code`/`message`/`data`) is captured as JSON;
//! * `page` / `locator` / `webmcp` are synchronous host functions backed by
//!   [`BridgeHost`] (the CLI implements it with the blocking daemon RPC);
//! * `console.log/info/warn/error` are captured as log entries in call order;
//! * a deadline drives QuickJS' interrupt handler, so a synchronous infinite
//!   loop fails with `E_EXEC_FAILED` and `exec 超时（Nms）`;
//! * `async`/`await` is rejected with `E_BAD_ARG`, matching the Node sandbox;
//! * Promise jobs are not drained (matching `evalCodeAsync` without a job
//!   loop): `Promise.resolve().then(...)` callbacks do not run during `exec`.
//!
//! The engine runs on the caller's thread and owns no global state, so a
//! process can run repeated scripts (the CLI runs one per invocation).
//!
//! # Example
//!
//! ```
//! use std::cell::RefCell;
//! use std::rc::Rc;
//! use bb_quickjs::{run_exec, BridgeHost, ExecRequest, HostError};
//! use serde_json::{json, Value};
//!
//! struct Fake(Rc<RefCell<Vec<(String, Value)>>>);
//! impl BridgeHost for Fake {
//!     fn call(&mut self, method: &str, params: Value) -> Result<Value, HostError> {
//!         self.0.borrow_mut().push((method.to_string(), params));
//!         Ok(json!({"value": "ok"}))
//!     }
//! }
//!
//! let calls = Rc::new(RefCell::new(Vec::new()));
//! let outcome = run_exec(
//!     &ExecRequest::new("page.fill('#q', 42); return page.locator('#q').inputValue();"),
//!     Box::new(Fake(calls.clone())),
//! )
//! .unwrap();
//! assert_eq!(outcome.result, Some(json!("ok")));
//! assert_eq!(calls.borrow()[0].0, "fill");
//! assert_eq!(calls.borrow()[0].1, json!({"selector": "#q", "value": "42"}));
//! ```

mod ffi;
mod page;
mod surface;

use std::fmt;

use serde_json::Value;

pub use surface::{build_prelude, LOCATOR_METHODS, PAGE_METHODS};

/// QuickJS heap limit (matches the Node sandbox's `setMemoryLimit(64 MiB)`).
pub const DEFAULT_MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
/// QuickJS native stack limit (matches `setMaxStackSize(512 KiB)`).
pub const DEFAULT_STACK_LIMIT_BYTES: usize = 512 * 1024;
/// Script timeout when `--timeout` is absent.
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;
/// Node clamps the effective deadline to at least one second.
pub const MIN_TIMEOUT_MS: u64 = 1_000;

/// Error code for invalid exec arguments or unsupported script shapes.
pub const E_BAD_ARG: &str = "E_BAD_ARG";
/// Error code for script failures (uncaught exception, syntax error, timeout).
pub const E_EXEC_FAILED: &str = "E_EXEC_FAILED";

/// Message used when a script contains `async`/`await`. Kept byte-identical to
/// the Node QuickJS sandbox so both implementations give the same hint.
pub const ASYNC_REJECTED_MESSAGE: &str = "QuickJS 沙箱使用同步 page API：脚本里不要写 await/async function（host 调用会阻塞返回）。去掉 await，或改用默认 vm 沙箱。";

/// One captured `console` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// `log` (also used for `console.info`), `warn`, or `error`.
    pub level: String,
    pub text: String,
}

impl LogEntry {
    /// The `{level, text}` object shape used by `{result, logs}` output.
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "level": self.level, "text": self.text })
    }
}

/// A structured host/RPC failure. `code` and `message` cross the JS boundary
/// as `Error.code` / `Error.message`; `data` becomes `Error.data` when present.
#[derive(Debug, Clone, PartialEq)]
pub struct HostError {
    pub code: String,
    pub message: String,
    pub data: Option<Value>,
}

impl HostError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(code: impl Into<String>, message: impl Into<String>, data: Value) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: Some(data),
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for HostError {}

/// Synchronous bridge used by `page`/`locator` host functions.
///
/// Implementations perform one blocking RPC and return its `result` value. The
/// CLI implements this over `rpc::call` (daemon discovery/timeout/control
/// parameters live there); tests implement it with a fake route table.
pub trait BridgeHost {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, HostError>;
}

/// Input for one sandbox run.
#[derive(Debug, Clone)]
pub struct ExecRequest {
    /// Script body (runs inside a synchronous function; `return` is allowed).
    pub code: String,
    /// Requested timeout in milliseconds. `0` falls back to
    /// [`DEFAULT_TIMEOUT_MS`]; the effective deadline is clamped to at least
    /// [`MIN_TIMEOUT_MS`], mirroring the Node sandbox.
    pub timeout_ms: u64,
}

impl ExecRequest {
    pub fn new(code: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
        }
    }

    pub fn with_timeout(mut self, timeout_ms: u64) -> Self {
        self.timeout_ms = timeout_ms;
        self
    }
}

/// Successful script result.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecOutcome {
    /// JSON result; `None` means the script returned `undefined` (JSON
    /// serialisation omits the value, e.g. `return function () {}`).
    pub result: Option<Value>,
    pub logs: Vec<LogEntry>,
}

/// Failed script run.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecError {
    pub code: String,
    pub message: String,
    pub data: Option<Value>,
}

impl ExecError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }

    pub fn bad_arg(message: impl Into<String>) -> Self {
        Self::new(E_BAD_ARG, message)
    }
}

impl fmt::Display for ExecError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ExecError {}

/// Evaluates `request.code` in a fresh QuickJS runtime.
///
/// The prelude and wrapper are the same contract as the Node sandbox; see the
/// crate docs for the async/timeout/job semantics.
pub fn run_exec(
    request: &ExecRequest,
    host: Box<dyn BridgeHost>,
) -> Result<ExecOutcome, ExecError> {
    if request.code.trim().is_empty() {
        return Err(ExecError::new(E_EXEC_FAILED, "exec 需要脚本内容"));
    }
    if contains_async_function(&request.code) {
        return Err(ExecError::bad_arg(ASYNC_REJECTED_MESSAGE));
    }

    let program = build_program(&request.code);
    let effective_timeout = effective_timeout_ms(request.timeout_ms);
    let engine = ffi::eval(&program, host, effective_timeout);
    let logs = engine.logs;

    if let Some(message) = engine.error {
        if engine.interrupted || is_interrupted(&message) {
            return Err(ExecError::new(
                E_EXEC_FAILED,
                format!("exec 超时（{}ms）", request.timeout_ms),
            ));
        }
        // `await` without a following whitespace (`await(...)`, `await;`)
        // parses as an identifier in QuickJS and fails at runtime; Node maps
        // that failure back to the actionable async hint.
        if looks_like_async_failure(&request.code) {
            return Err(ExecError::bad_arg(ASYNC_REJECTED_MESSAGE));
        }
        return Err(ExecError::new(
            E_EXEC_FAILED,
            format!("QuickJS 执行失败：{message}"),
        ));
    }

    let payload = engine.payload.unwrap_or_else(|| "null".to_string());
    let outcome: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
    match outcome {
        Value::Object(map) => match map.get("kind").and_then(Value::as_str) {
            Some("ok") => Ok(ExecOutcome {
                // A missing `value` means the script returned a function or
                // symbol, which JSON.stringify drops from the wrapper object.
                result: map.get("value").cloned(),
                logs,
            }),
            Some("error") => {
                let info = map.get("error").cloned().unwrap_or(Value::Null);
                let (code, message, data) = match &info {
                    Value::Object(error) => {
                        let code = error
                            .get("code")
                            .and_then(Value::as_str)
                            .filter(|value| !value.is_empty())
                            .unwrap_or(E_EXEC_FAILED)
                            .to_string();
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .filter(|value| !value.is_empty())
                            .unwrap_or("exec 失败")
                            .to_string();
                        let data = error.get("data").cloned().filter(|value| !value.is_null());
                        (code, message, data)
                    }
                    _ => (E_EXEC_FAILED.to_string(), "exec 失败".to_string(), None),
                };
                Err(ExecError {
                    code,
                    message,
                    data,
                })
            }
            // Dumping the wrapper failed (for example a BigInt result): the
            // Node host observes a non-object outcome and returns `null`.
            _ => Ok(ExecOutcome {
                result: Some(Value::Null),
                logs,
            }),
        },
        _ => Ok(ExecOutcome {
            result: Some(Value::Null),
            logs,
        }),
    }
}

fn effective_timeout_ms(timeout_ms: u64) -> u64 {
    let requested = if timeout_ms == 0 {
        DEFAULT_TIMEOUT_MS
    } else {
        timeout_ms
    };
    requested.max(MIN_TIMEOUT_MS)
}

fn is_interrupted(message: &str) -> bool {
    message.to_ascii_lowercase().contains("interrupted")
}

fn build_program(code: &str) -> String {
    format!(
        "{prelude}\n{wrapper}",
        prelude = build_prelude(),
        wrapper = format!(
            r#"(() => {{
  let outcome;
  try {{
    const value = (() => {{
{code}
    }})();
    outcome = {{ kind: "ok", value: value === undefined ? null : value }};
  }} catch (e) {{
    outcome = {{ kind: "error", error: {{
      code: e && e.code ? String(e.code) : "",
      message: e && e.message ? String(e.message) : String(e),
      data: e && e.data !== undefined ? e.data : null,
    }} }};
  }}
  try {{
    return JSON.stringify(outcome);
  }} catch (_) {{
    return "null";
  }}
}})()"#,
            code = code
        )
    )
}

fn contains_async_function(source: &str) -> bool {
    // \basync\s+(function\b|\(|[A-Za-z_$][\w$]*\s*=>)
    let bytes = source.as_bytes();
    let mut from = 0;
    while let Some(at) = find_word(bytes, b"async", from) {
        let after = at + "async".len();
        if let Some(next) = skip_whitespace(source, after) {
            if word_at(bytes, next, b"function") {
                return true;
            }
            if bytes.get(next) == Some(&b'(') {
                return true;
            }
            if let Some(ident_end) = skip_identifier(bytes, next) {
                let arrow = skip_whitespace_zero(source, ident_end);
                if bytes.get(arrow) == Some(&b'=') && bytes.get(arrow + 1) == Some(&b'>') {
                    return true;
                }
            }
        }
        from = at + 1;
    }
    false
}

fn looks_like_async_failure(source: &str) -> bool {
    // \bawait\s|\basync\s+function\b|\basync\s*\(
    let bytes = source.as_bytes();
    let mut from = 0;
    while let Some(at) = find_word(bytes, b"await", from) {
        let after = at + "await".len();
        if skip_whitespace(source, after).is_some() {
            return true;
        }
        from = at + 1;
    }
    from = 0;
    while let Some(at) = find_word(bytes, b"async", from) {
        let after = at + "async".len();
        if let Some(next) = skip_whitespace(source, after) {
            if word_at(bytes, next, b"function") {
                return true;
            }
        }
        let next = skip_whitespace_zero(source, after);
        if bytes.get(next) == Some(&b'(') {
            return true;
        }
        from = at + 1;
    }
    false
}

fn is_word(byte: u8) -> bool {
    byte == b'_' || byte.is_ascii_alphanumeric()
}

fn is_identifier_start(byte: u8) -> bool {
    byte == b'_' || byte == b'$' || byte.is_ascii_alphabetic()
}

fn is_identifier_continue(byte: u8) -> bool {
    byte == b'_' || byte == b'$' || byte.is_ascii_alphanumeric()
}

fn word_at(bytes: &[u8], at: usize, word: &[u8]) -> bool {
    bytes.get(at..at + word.len()) == Some(word)
        && (at == 0 || !is_word(bytes[at - 1]))
        && (at + word.len() >= bytes.len() || !is_word(bytes[at + word.len()]))
}

fn find_word(bytes: &[u8], word: &[u8], from: usize) -> Option<usize> {
    if word.is_empty() || bytes.len() < word.len() {
        return None;
    }
    let mut at = from;
    while at + word.len() <= bytes.len() {
        if &bytes[at..at + word.len()] == word && (at == 0 || !is_word(bytes[at - 1])) {
            return Some(at);
        }
        at += 1;
    }
    None
}

fn skip_identifier(bytes: &[u8], from: usize) -> Option<usize> {
    let first = *bytes.get(from)?;
    if !is_identifier_start(first) {
        return None;
    }
    let mut at = from + 1;
    while at < bytes.len() && is_identifier_continue(bytes[at]) {
        at += 1;
    }
    Some(at)
}

fn is_js_space(character: char) -> bool {
    character.is_whitespace() || character == '\u{feff}'
}

fn skip_whitespace(source: &str, from: usize) -> Option<usize> {
    let rest = source.get(from..)?;
    let mut end = from;
    let mut seen = false;
    for character in rest.chars() {
        if is_js_space(character) {
            seen = true;
            end += character.len_utf8();
        } else {
            break;
        }
    }
    seen.then_some(end)
}

fn skip_whitespace_zero(source: &str, from: usize) -> usize {
    skip_whitespace(source, from).unwrap_or(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_rejection_matches_node_patterns() {
        for source in [
            "async function f() {}",
            "async () => 1",
            "async x => x",
            "async\nfunction f() {}",
            "const f = async function () { return 1; };",
            "const f = async (x) => x;",
            "foo async x => x",
        ] {
            assert!(contains_async_function(source), "{source}");
        }
        for source in [
            "async",
            "asyncx => x",
            "notasync function f() {}",
            "async_x => x",
            "const f = async;",
        ] {
            assert!(!contains_async_function(source), "{source}");
        }
        assert!(contains_async_function("async\u{a0}function f() {}"));
    }

    #[test]
    fn async_failure_patterns_match_node() {
        for source in [
            "const r = await page.read('#x');",
            "await\npage.read('#x');",
            "async function f() {}",
            "const f = async(x) => x;",
            "async\n(x) => x",
        ] {
            assert!(looks_like_async_failure(source), "{source}");
        }
        for source in [
            "const r = await(page.read('#x'));",
            "const x = await;",
            "myawait 'x'",
            "asyncx => x",
            "notawait 'x'",
        ] {
            assert!(!looks_like_async_failure(source), "{source}");
        }
        assert!(looks_like_async_failure(
            "const x = await\u{3000}page.read('#x');"
        ));
    }

    #[test]
    fn effective_timeout_matches_node_clamp() {
        assert_eq!(effective_timeout_ms(0), DEFAULT_TIMEOUT_MS);
        assert_eq!(effective_timeout_ms(1), MIN_TIMEOUT_MS);
        assert_eq!(effective_timeout_ms(999), MIN_TIMEOUT_MS);
        assert_eq!(effective_timeout_ms(1000), 1000);
        assert_eq!(effective_timeout_ms(30_000), 30_000);
    }

    #[test]
    fn wrapper_keeps_user_returns_and_error_fields() {
        let program = build_program("return 1 + 1;");
        assert!(program.contains("const value = (() => {"));
        assert!(program.contains("return 1 + 1;"));
        assert!(program.contains("JSON.stringify(outcome)"));
        assert!(program.contains("kind: \"ok\""));
        assert!(program.contains("kind: \"error\""));
    }
}
