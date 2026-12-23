//! Replays `tests/cases.json` against `bb-json`.
//!
//! `rust/tools/gen-jsjson-cases.mjs` records the expected text with Node's
//! `JSON.stringify` (and `String(number)` for `format_number`, and
//! `JSON.stringify` of a units-built string for `json_quote_units`). Inputs are
//! either:
//!
//! * `input`: the marker encoding of a JavaScript value;
//! * `inputText`: raw JSON text, used when the insertion order of integer-like
//!   keys or the parser's own rounding is under test;
//! * `graph`: a node/reference graph with optional cycles.
//!
//! A case has `expected` text, a `throws` name/message, or `returnsUndefined`
//! for the top-level `undefined` result. Error names, messages and the
//! `Display` form are compared exactly.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use bb_json::{
    format_number, json_quote_units, stringify, stringify_graph, Graph, GraphNode, GraphValue,
    JsonError,
};
use serde_json::Value;

fn cases_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("cases.json")
}

fn load_cases() -> Value {
    let path = cases_path();
    let source = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let model: Value = serde_json::from_str(&source)
        .unwrap_or_else(|error| panic!("cannot parse {}: {error}", path.display()));
    assert_eq!(model["schema"].as_u64(), Some(1), "schema");
    assert_eq!(
        model["source"].as_str(),
        Some("rust/tools/gen-jsjson-cases.mjs")
    );
    let cases = model["cases"].as_array().expect("cases array");
    assert_eq!(
        model["count"].as_u64().expect("count"),
        cases.len() as u64,
        "count field"
    );
    model
}

fn decode_number(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number
            .as_f64()
            .unwrap_or_else(|| panic!("number is not representable as f64: {value}")),
        Value::Object(map) if map.len() == 1 => match map.get("$num").and_then(Value::as_str) {
            Some("NaN") => f64::NAN,
            Some("Infinity") => f64::INFINITY,
            Some("-Infinity") => f64::NEG_INFINITY,
            Some("-0") => -0.0,
            other => panic!("unknown $num marker: {other:?}"),
        },
        other => panic!("expected a number or $num marker, got {other}"),
    }
}

fn decode_units_array(value: &Value) -> Vec<u16> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("expected an array of units, got {value}"))
        .iter()
        .map(|unit| {
            let number = unit
                .as_u64()
                .unwrap_or_else(|| panic!("unit is not a non-negative integer: {unit}"));
            u16::try_from(number).unwrap_or_else(|_| panic!("unit does not fit u16: {number}"))
        })
        .collect()
}

fn decode_usize(value: &Value) -> usize {
    let number = value
        .as_u64()
        .unwrap_or_else(|| panic!("expected a non-negative integer, got {value}"));
    usize::try_from(number).unwrap_or_else(|_| panic!("integer does not fit usize: {number}"))
}

fn decode_graph_value(value: &Value) -> GraphValue {
    let map = value
        .as_object()
        .unwrap_or_else(|| panic!("graph value must be an object, got {value}"));
    if let Some(reference) = map.get("ref") {
        GraphValue::Ref(decode_usize(reference))
    } else if let Some(inner) = map.get("value") {
        GraphValue::Value(inner.clone())
    } else {
        panic!("graph value needs a `ref` or `value` key, got {value}");
    }
}

fn decode_graph(value: &Value) -> Graph {
    let root = decode_graph_value(&value["root"]);
    let nodes = value["nodes"]
        .as_array()
        .expect("graph nodes array")
        .iter()
        .map(|node| {
            let map = node.as_object().expect("graph node object");
            if let Some(entries) = map.get("object") {
                let entries = entries
                    .as_array()
                    .expect("graph object entries")
                    .iter()
                    .map(|entry| {
                        let pair = entry.as_array().expect("graph entry pair");
                        assert_eq!(pair.len(), 2, "graph entry pair length");
                        (
                            pair[0].as_str().expect("graph entry key").to_owned(),
                            decode_graph_value(&pair[1]),
                        )
                    })
                    .collect();
                GraphNode::Object(entries)
            } else if let Some(items) = map.get("array") {
                let items = items
                    .as_array()
                    .expect("graph array items")
                    .iter()
                    .map(decode_graph_value)
                    .collect();
                GraphNode::Array(items)
            } else {
                panic!("graph node needs an `object` or `array` key, got {node}");
            }
        })
        .collect();
    Graph { root, nodes }
}

fn assert_error(error: &JsonError, expected: &Value) {
    let name = expected["name"].as_str().expect("throws.name");
    let message = expected["message"].as_str().expect("throws.message");
    assert_eq!(error.name(), name, "error name");
    assert_eq!(error.message(), message, "error message");
    assert_eq!(
        error.to_string(),
        format!("{name}: {message}"),
        "error display"
    );
    if name == "TypeError" {
        assert!(error.is_type_error(), "TypeError must be marked as such");
    }
}

fn check_case(case: &Value) {
    let fn_name = case["fn"].as_str().expect("case fn");
    match fn_name {
        "format_number" => {
            let value = decode_number(&case["input"]);
            let expected = case["expected"].as_str().expect("expected number text");
            assert_eq!(format_number(value), expected);
        }
        "json_quote_units" => {
            let units = decode_units_array(&case["units"]);
            let expected = case["expected"].as_str().expect("expected JSON text");
            assert_eq!(json_quote_units(&units), expected);
        }
        "stringify" => {
            let outcome = if let Some(graph) = case.get("graph") {
                stringify_graph(&decode_graph(graph))
            } else if let Some(text) = case.get("inputText") {
                let value: Value = serde_json::from_str(text.as_str().expect("inputText"))
                    .unwrap_or_else(|error| panic!("inputText does not parse: {error}"));
                stringify(&value)
            } else {
                let value = case.get("input").expect("stringify case input");
                stringify(value)
            };
            if case.get("returnsUndefined").and_then(Value::as_bool) == Some(true) {
                let error = outcome.expect_err("expected the undefined result");
                assert_eq!(error, JsonError::Undefined);
                assert!(error.returns_undefined());
                assert_eq!(error.to_string(), "undefined");
            } else if let Some(throws) = case.get("throws") {
                let error = outcome.expect_err("expected an error");
                assert_error(&error, throws);
            } else {
                let expected = case["expected"].as_str().expect("expected JSON text");
                let actual = outcome.unwrap_or_else(|error| panic!("unexpected error: {error}"));
                assert_eq!(actual, expected);
            }
        }
        other => panic!("unknown case function: {other}"),
    }
}

fn panic_text(payload: Box<dyn Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[test]
fn oracle_cases() {
    let model = load_cases();
    let cases = model["cases"].as_array().expect("cases array");
    let mut checked = 0usize;
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut failures = Vec::new();

    for (index, case) in cases.iter().enumerate() {
        let fn_name = case["fn"].as_str().expect("case fn");
        *counts.entry(fn_name).or_default() += 1;
        names.insert(case["name"].as_str().expect("case name").to_owned());
        let outcome = catch_unwind(AssertUnwindSafe(|| check_case(case)));
        match outcome {
            Ok(()) => checked += 1,
            Err(payload) => failures.push(format!(
                "case {index} ({}): {}\n  case: {}",
                case["name"].as_str().unwrap_or("?"),
                panic_text(payload),
                serde_json::to_string(case).unwrap_or_default()
            )),
        }
    }

    // The corpus must exercise each entry point and the marker / error classes
    // the crate promises, not just one happy path.
    assert!(
        counts.get("stringify").copied().unwrap_or(0) >= 100,
        "{counts:?}"
    );
    assert!(
        counts.get("format_number").copied().unwrap_or(0) >= 30,
        "{counts:?}"
    );
    assert!(
        counts.get("json_quote_units").copied().unwrap_or(0) >= 10,
        "{counts:?}"
    );
    for required in [
        "buffer marker uses Buffer toJSON",
        "bigint top level",
        "circular self object",
        "circular two objects",
        "object unwrap keeps inner values",
        "utf16 marker with a valid pair",
        "plain object shaped like $bigint",
        "graph with a shared reference is not circular",
        "numbers in object and array",
        "raw integers above 2^53",
    ] {
        assert!(
            names.contains(required),
            "corpus is missing case {required:?}"
        );
    }
    assert!(
        cases
            .iter()
            .any(|case| case.get("returnsUndefined").is_some()),
        "corpus has no top-level undefined case"
    );
    assert!(
        cases.iter().any(|case| case["throws"]["message"]
            .as_str()
            .is_some_and(|text| text.contains("BigInt"))),
        "corpus has no bigint TypeError case"
    );
    assert!(
        cases.iter().any(|case| case["throws"]["message"]
            .as_str()
            .is_some_and(|text| text.contains("circular"))),
        "corpus has no circular TypeError case"
    );

    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
    assert_eq!(checked, cases.len(), "every case must run");
}

#[test]
fn public_api_contract() {
    // format_number is String(number), not JSON's null rule.
    assert_eq!(format_number(f64::NAN), "NaN");
    assert_eq!(format_number(f64::INFINITY), "Infinity");
    assert_eq!(format_number(f64::NEG_INFINITY), "-Infinity");
    assert_eq!(format_number(-0.0), "0");
    assert_eq!(format_number(1e20), "100000000000000000000");
    assert_eq!(format_number(1e21), "1e+21");
    assert_eq!(format_number(1e-7), "1e-7");
    assert_eq!(format_number(1e-6), "0.000001");

    assert_eq!(json_quote_units(&[0xD83D, 0xDE00, 0xD800]), "\"😀\\ud800\"");
    assert_eq!(
        json_quote_units(&[0x61, 0x22, 0x5C, 0x0A]),
        "\"a\\\"\\\\\\n\""
    );

    // Top-level undefined, bigint and the two TypeError forms.
    assert_eq!(
        stringify(&serde_json::json!({"$undefined": true})).unwrap_err(),
        JsonError::Undefined
    );
    assert_eq!(
        stringify(&serde_json::json!({"$bigint": "1"})).unwrap_err(),
        JsonError::BigInt
    );
    assert_eq!(
        stringify(&serde_json::json!({"$bigint": "1"}))
            .unwrap_err()
            .to_string(),
        "TypeError: Do not know how to serialize a BigInt"
    );
    assert_eq!(
        stringify(&serde_json::json!({"$num": "NaN"})).unwrap(),
        "null"
    );
    assert_eq!(stringify(&serde_json::json!({"$num": "-0"})).unwrap(), "0");
    assert_eq!(
        stringify(&serde_json::json!({"$buffer": [1, 2]})).unwrap(),
        r#"{"type":"Buffer","data":[1,2]}"#
    );
    assert_eq!(
        stringify(&serde_json::json!({"$object": {"$bigint": "1"}})).unwrap(),
        r#"{"$bigint":"1"}"#
    );

    // A raw insertion order is reordered to JavaScript property order.
    let raw: Value = serde_json::from_str(r#"{"b":1,"2":2,"a":3,"1":4}"#).unwrap();
    assert_eq!(stringify(&raw).unwrap(), r#"{"1":4,"2":2,"b":1,"a":3}"#);

    // An invalid graph link is not a JavaScript error.
    let bad = stringify_graph(&Graph {
        root: GraphValue::Ref(1),
        nodes: Vec::new(),
    })
    .unwrap_err();
    assert_eq!(bad.name(), "Error");
    assert_eq!(bad.to_string(), format!("Error: {}", bad.message()));

    // A cycle carries the full runtime message and maps to TypeError.
    let graph = Graph {
        root: GraphValue::Ref(0),
        nodes: vec![GraphNode::Object(vec![(
            "self".to_owned(),
            GraphValue::Ref(0),
        )])],
    };
    let cycle = stringify_graph(&graph).unwrap_err();
    assert_eq!(cycle.name(), "TypeError");
    assert_eq!(
        cycle.to_string(),
        "TypeError: Converting circular structure to JSON\n    --> starting at object with constructor 'Object'\n    --- property 'self' closes the circle"
    );
    assert!(cycle.is_type_error());
    assert!(!cycle.returns_undefined());
}
