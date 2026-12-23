//! Golden/parity checks against `cases.json`, recorded from the Node sandbox by
//! `rust/tools/gen-exec-cases.mjs` (fake page host; no daemon or browser).

mod common;

use bb_quickjs::{
    run_exec, ExecError, ExecOutcome, ExecRequest, LogEntry, LOCATOR_METHODS, PAGE_METHODS,
};
use serde_json::Value;

use common::{fake_host, CallLog};

fn fixture() -> Value {
    serde_json::from_str(include_str!("cases.json")).expect("cases.json must be valid JSON")
}

fn logs_from_json(value: Option<&Value>) -> Vec<LogEntry> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| LogEntry {
                    level: item["level"].as_str().unwrap_or_default().to_string(),
                    text: item["text"].as_str().unwrap_or_default().to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn check_calls(problems: &mut Vec<String>, case: &Value, calls: &CallLog) {
    let expected = case["calls"].as_array().cloned().unwrap_or_default();
    let actual = calls.borrow().clone();
    if actual.len() != expected.len() {
        problems.push(format!(
            "calls: expected {} call(s), got {}: {actual:?}",
            expected.len(),
            actual.len()
        ));
        return;
    }
    for (index, expected) in expected.iter().enumerate() {
        let method = expected["method"].as_str().unwrap_or_default();
        let params = &expected["params"];
        let (actual_method, actual_params) = &actual[index];
        if actual_method != method || actual_params != params {
            problems.push(format!(
                "call[{index}]: expected {method} {params}, got {actual_method} {actual_params}"
            ));
        }
    }
}

fn check_like_node(
    problems: &mut Vec<String>,
    expect: &Value,
    outcome: Result<ExecOutcome, ExecError>,
) {
    let ok = expect["ok"].as_bool().unwrap_or(false);
    if ok {
        match outcome {
            Ok(outcome) => {
                let has_result = expect["has_result"].as_bool().unwrap_or(true);
                if has_result {
                    if outcome.result.as_ref() != Some(&expect["result"]) {
                        problems.push(format!(
                            "result: expected {}, got {:?}",
                            expect["result"], outcome.result
                        ));
                    }
                } else if outcome.result.is_some() {
                    problems.push(format!(
                        "result: expected undefined, got {:?}",
                        outcome.result
                    ));
                }
                let expected_logs = logs_from_json(expect.get("logs"));
                if outcome.logs != expected_logs {
                    problems.push(format!(
                        "logs: expected {expected_logs:?}, got {:?}",
                        outcome.logs
                    ));
                }
            }
            Err(error) => problems.push(format!("expected success, got {error:?}")),
        }
        return;
    }

    match outcome {
        Ok(outcome) => problems.push(format!(
            "expected error {} {}, got result {:?}",
            expect["code"], expect["message"], outcome.result
        )),
        Err(error) => {
            let code = expect["code"].as_str().unwrap_or_default();
            let message = expect["message"].as_str().unwrap_or_default();
            if error.code != code {
                problems.push(format!("code: expected {code:?}, got {:?}", error.code));
            }
            if error.message != message {
                problems.push(format!(
                    "message: expected {message:?}, got {:?}",
                    error.message
                ));
            }
            let expected_data = expect.get("data").filter(|value| !value.is_null()).cloned();
            if error.data != expected_data {
                problems.push(format!(
                    "data: expected {expected_data:?}, got {:?}",
                    error.data
                ));
            }
        }
    }
}

#[test]
fn recorded_cases_match_the_node_sandbox() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().expect("cases must be an array");
    assert!(!cases.is_empty(), "cases.json has no cases");

    let mut failures: Vec<String> = Vec::new();
    for case in cases {
        let id = case["id"].as_str().unwrap_or("<missing id>");
        let code = case["code"].as_str().expect("case code");
        let timeout_ms = case["timeout_ms"].as_u64().unwrap_or(30_000);
        let (calls, host) = fake_host();
        let outcome = run_exec(
            &ExecRequest::new(code).with_timeout(timeout_ms),
            Box::new(host),
        );
        let mut problems = Vec::new();
        check_calls(&mut problems, case, &calls);
        check_like_node(&mut problems, &case["expect"], outcome);
        if !problems.is_empty() {
            failures.push(format!("{id}:\n  - {}", problems.join("\n  - ")));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} recorded cases diverged from the Node sandbox:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
}

#[test]
fn page_surface_matches_the_recorded_node_surface() {
    let fixture = fixture();
    let recorded_methods: Vec<String> = fixture["surface"]["methods"]
        .as_array()
        .expect("surface.methods")
        .iter()
        .map(|value| value.as_str().unwrap_or_default().to_string())
        .collect();
    let mut expected_methods: Vec<String> = PAGE_METHODS
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    expected_methods.push("locator".to_string());
    expected_methods.push("webmcp".to_string());
    assert_eq!(recorded_methods, expected_methods);

    let recorded_locator: Vec<String> = fixture["surface"]["locator"]
        .as_array()
        .expect("surface.locator")
        .iter()
        .map(|value| value.as_str().unwrap_or_default().to_string())
        .collect();
    let expected_locator: Vec<String> = LOCATOR_METHODS
        .iter()
        .map(|name| (*name).to_string())
        .collect();
    assert_eq!(recorded_locator, expected_locator);
    assert_eq!(fixture["reference_tests"]["ok"], true);
}

/// The record captures the Node outcome for intentional extensions; the Rust
/// side must produce the documented native behaviour while the Node gap stays
/// visible in the fixture.
#[test]
fn intentional_divergences_match_documented_rust_behaviour() {
    let fixture = fixture();
    let divergences = fixture["divergences"]
        .as_array()
        .expect("divergences must be an array");
    assert!(
        !divergences.is_empty(),
        "expected documented console.info gap"
    );
    for item in divergences {
        let id = item["id"].as_str().unwrap_or("<missing id>");
        let code = item["code"].as_str().expect("divergence code");
        assert!(
            item["node"].is_object(),
            "{id}: missing recorded Node outcome"
        );
        assert_eq!(
            item["node"]["ok"], item["node_ok"],
            "{id}: the recorded Node outcome no longer matches the documented divergence; re-record the oracle"
        );
        let (calls, host) = fake_host();
        let outcome = run_exec(&ExecRequest::new(code), Box::new(host));
        let mut problems = Vec::new();
        check_calls(&mut problems, item, &calls);
        check_like_node(&mut problems, &item["rust"], outcome);
        assert!(
            problems.is_empty(),
            "{id}: {}\nnote: {}",
            problems.join("; "),
            item["note"]
        );
    }
}
