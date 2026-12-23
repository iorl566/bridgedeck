//! Replays the recorded `cases.jsonl` against the pure-Rust port.
//! Success values compare as JSON; thrown cases compare the recorded message (the napi
//! wrapper's error class is checked by `rust-anything diff` on a toolchain that can build it).

use bb_mcp_args_check::port;
use serde_json::Value;

fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    match name {
        "valueType" => port::value_type(args[0].clone()),
        "validateToolArgs" => port::validate_tool_args(args[0].clone(), args[1].clone()),
        "assertToolArgs" => port::assert_tool_args(args[0].clone(), args[1].clone()),
        "formatArgErrors" => port::format_arg_errors(args[0].clone()),
        other => Err(format!("unknown function {other}")),
    }
}

#[test]
fn recorded_cases_match() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cases.jsonl");
    let text = std::fs::read_to_string(&path).expect("cases.jsonl");
    let mut total = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for (line_no, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        total += 1;
        let case: Value = serde_json::from_str(line).expect("case json");
        let name = case["fn"].as_str().unwrap_or("");
        let args = case["args"].as_array().cloned().unwrap_or_default();
        let expected_error = case.get("error").and_then(Value::as_str);
        let expected_ok = case.get("ok");
        let actual = call(name, &args);
        match (expected_error, expected_ok) {
            (Some(expected), _) => match actual {
                Ok(value) => failures.push(format!(
                    "line {} {name} {}: expected error {expected:?}, got {value}",
                    line_no + 1,
                    compact(&args)
                )),
                Err(message) => {
                    if message != expected {
                        failures.push(format!(
                            "line {} {name} {}: error text\n  expected: {expected}\n  actual:   {message}",
                            line_no + 1,
                            compact(&args)
                        ));
                    }
                }
            },
            (None, Some(expected)) => match actual {
                Ok(value) => {
                    if &value != expected {
                        failures.push(format!(
                            "line {} {name} {}: value\n  expected: {}\n  actual:   {}",
                            line_no + 1,
                            compact(&args),
                            compact(expected),
                            compact(&value)
                        ));
                    }
                }
                Err(message) => failures.push(format!(
                    "line {} {name} {}: expected {}, got error {message}",
                    line_no + 1,
                    compact(&args),
                    compact(expected)
                )),
            },
            (None, None) => failures.push(format!("line {}: case has neither ok nor error", line_no + 1)),
        }
    }
    eprintln!("cases: {total}, failures: {}", failures.len());
    for line in failures.iter().take(25) {
        eprintln!("{line}");
    }
    assert_eq!(failures.len(), 0, "{} of {total} recorded cases differ", failures.len());
}

fn compact<T: serde::Serialize>(value: &T) -> String {
    let mut text = serde_json::to_string(value).unwrap_or_default();
    if text.len() > 240 {
        text.truncate(240);
        text.push('…');
    }
    text
}
