//! Engine smoke tests: pure JS, console capture, exceptions, timeout and the
//! synchronous page bridge, without a daemon or Node.

mod common;

use bb_quickjs::{run_exec, ExecRequest};
use serde_json::json;

use common::{fake_host, CallLog};

fn run(
    code: &str,
) -> (
    CallLog,
    Result<bb_quickjs::ExecOutcome, bb_quickjs::ExecError>,
) {
    run_with_timeout(code, 30_000)
}

fn run_with_timeout(
    code: &str,
    timeout_ms: u64,
) -> (
    CallLog,
    Result<bb_quickjs::ExecOutcome, bb_quickjs::ExecError>,
) {
    let (calls, host) = fake_host();
    let outcome = run_exec(
        &ExecRequest::new(code).with_timeout(timeout_ms),
        Box::new(host),
    );
    (calls, outcome)
}

#[test]
fn evaluates_arithmetic_and_json_results() {
    let (_, outcome) = run("return { sum: 1 + 2 * 3, text: '中文😀', list: [1, 2, 3] };");
    let outcome = outcome.expect("script succeeds");
    assert_eq!(
        outcome.result,
        Some(json!({"sum": 7, "text": "中文😀", "list": [1, 2, 3]}))
    );
    assert!(outcome.logs.is_empty());
}

#[test]
fn captures_console_levels_in_order() {
    let (_, outcome) = run(
        "console.log('hello', 'quickjs'); console.info({a: 1}); console.warn('w'); console.error('e'); return 1;",
    );
    let outcome = outcome.expect("script succeeds");
    assert_eq!(outcome.result, Some(json!(1)));
    assert_eq!(outcome.logs.len(), 4);
    assert_eq!(outcome.logs[0].level, "log");
    assert_eq!(outcome.logs[0].text, "hello quickjs");
    assert_eq!(outcome.logs[1].level, "log");
    assert_eq!(outcome.logs[1].text, "{\"a\":1}");
    assert_eq!(outcome.logs[2].level, "warn");
    assert!(outcome.logs[3].level == "error" && outcome.logs[3].text == "e");
}

#[test]
fn uncaught_errors_keep_code_message_and_data() {
    let (_, outcome) =
        run("const e = new Error('bad'); e.code = 'E_CUSTOM'; e.data = { a: 1 }; throw e;");
    let error = outcome.expect_err("script fails");
    assert_eq!(error.code, "E_CUSTOM");
    assert_eq!(error.message, "bad");
    assert_eq!(error.data, Some(json!({"a": 1})));
}

#[test]
fn page_and_locator_calls_are_synchronous_and_mapped() {
    let (calls, outcome) =
        run("page.fill('#kw', 'hi'); const v = page.locator('#kw').inputValue(); return v;");
    let outcome = outcome.expect("script succeeds");
    assert_eq!(outcome.result, Some(json!("v1")));
    let calls = calls.borrow();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0, "fill");
    assert_eq!(calls[0].1, json!({"selector": "#kw", "value": "hi"}));
    assert_eq!(calls[1].0, "read");
    assert_eq!(calls[1].1, json!({"selector": "#kw"}));
}

#[test]
fn host_error_keeps_code_and_is_catchable() {
    let (calls, outcome) = run(
        "try { page.locator('#missing').click(); return 'no-throw'; } catch (e) { return { code: e.code, message: e.message, selector: e.data && e.data.selector }; }",
    );
    let outcome = outcome.expect("script catches the host error");
    assert_eq!(
        outcome.result,
        Some(
            json!({"code": "E_NOT_FOUND", "message": "找不到元素：#missing", "selector": "#missing"})
        )
    );
    assert_eq!(calls.borrow().len(), 1);
}

#[test]
fn timeout_interrupts_a_synchronous_infinite_loop() {
    let (_, outcome) = run_with_timeout("while (true) {}", 1_000);
    let error = outcome.expect_err("script times out");
    assert_eq!(error.code, "E_EXEC_FAILED");
    assert!(error.message.contains("超时"), "message: {}", error.message);
}

#[test]
fn async_script_is_rejected_with_the_actionable_hint() {
    let (_, outcome) = run("const r = await page.read('#x'); return r;");
    let error = outcome.expect_err("async is rejected");
    assert_eq!(error.code, "E_BAD_ARG");
    assert!(error.message.contains("同步 page API"));
}

#[test]
fn repeated_runs_in_one_process_are_stable() {
    for _ in 0..3 {
        let (_, first) = run("return page.read('#a').fields[0].value;");
        assert_eq!(first.expect("read").result, Some(json!("v1")));
        let (_, second) = run("page.locator('#b').click(); return page.locator('#b').isVisible();");
        assert_eq!(second.expect("visible").result, Some(json!(true)));
    }
}

#[test]
fn function_result_is_undefined_not_null() {
    let (_, outcome) = run("return function () {};");
    let outcome = outcome.expect("script succeeds");
    assert_eq!(outcome.result, None);
}

#[test]
fn undefined_result_is_json_null() {
    let (_, outcome) = run("return undefined;");
    let outcome = outcome.expect("script succeeds");
    assert_eq!(outcome.result, Some(json!(null)));
}

#[test]
fn syntax_error_uses_the_quickjs_message() {
    let (_, outcome) = run("return (");
    let error = outcome.expect_err("syntax error");
    assert_eq!(error.code, "E_EXEC_FAILED");
    assert!(
        error.message.starts_with("QuickJS 执行失败："),
        "message: {}",
        error.message
    );
}

/// Documented divergence: a lone-surrogate result cannot be represented by
/// `serde_json::Value` (the JSON payload parses but the escape is rejected), so
/// the native sandbox reports `null`; the Node sandbox returns the lone
/// surrogate string itself. NUL and normal Unicode in results are preserved.
#[test]
fn lone_surrogate_result_is_null() {
    let (_, outcome) = run(r"return '\ud800';");
    assert_eq!(outcome.expect("script succeeds").result, Some(json!(null)));
}

/// Documented divergence: the native build checks the C stack inside QuickJS,
/// so deep recursion becomes a catchable `InternalError: stack overflow`
/// instead of killing the process (the Node WASM sandbox fails at the host
/// stack with an uncatchable `Maximum call stack size exceeded`).
#[test]
fn deep_recursion_is_a_catchable_stack_overflow() {
    let (_, caught) = run(
        "function f(n){ return n === 0 ? 0 : 1 + f(n - 1); } try { return f(100000); } catch (e) { return { name: e.name, message: e.message }; }",
    );
    assert_eq!(
        caught.expect("script catches the overflow").result,
        Some(json!({"name": "InternalError", "message": "stack overflow"}))
    );
    let (_, uncaught) =
        run("function f(n){ return n === 0 ? 0 : 1 + f(n - 1); } return f(100000);");
    let error = uncaught.expect_err("uncaught overflow fails the run");
    assert_eq!(error.code, "E_EXEC_FAILED");
    assert_eq!(error.message, "stack overflow");
}
