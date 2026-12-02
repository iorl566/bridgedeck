//! `args` 单测：required / 类型 / 未知键 / 枚举 / 范围 / 数组项 / 文本渲染。

use super::*;
use serde_json::json;

fn schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "session": {"type": "string", "minLength": 1},
            "limit": {"type": "integer", "minimum": 1, "maximum": 10},
            "mode": {"type": "string", "enum": ["a", "b"]},
            "tags": {
                "type": "array",
                "minItems": 1,
                "maxItems": 2,
                "items": {"type": "string"}
            }
        },
        "required": ["session"]
    })
}

fn codes(errors: &[ArgError]) -> Vec<&'static str> {
    errors.iter().map(|error| error.code).collect()
}

#[test]
fn valid_arguments_pass() {
    assert!(validate(&schema(), &json!({"session": "s1", "limit": 3})).is_ok());
    assert!(validate(&schema(), &json!({"session": "s1", "mode": "b"})).is_ok());
    assert!(validate(&schema(), &json!({"session": "s1", "tags": ["x"]})).is_ok());
}

#[test]
fn missing_required_argument_is_reported() {
    let errors = validate(&schema(), &json!({"limit": 2})).expect_err("缺少必填应失败");
    assert_eq!(codes(&errors), vec!["E_ARG_MISSING"]);
    assert_eq!(errors[0].path, "session");
    assert_eq!(errors[0].message, "缺少必填参数");
    assert_eq!(
        format_errors(&errors),
        "E_ARG_MISSING session: 缺少必填参数"
    );
}

#[test]
fn wrong_type_is_reported() {
    let errors =
        validate(&schema(), &json!({"session": "s1", "limit": "3"})).expect_err("类型错应失败");
    assert_eq!(codes(&errors), vec!["E_ARG_TYPE"]);
    assert_eq!(errors[0].path, "limit");
    assert!(
        errors[0].message.contains("期望 integer"),
        "{}",
        errors[0].message
    );
}

#[test]
fn unknown_key_is_reported_when_additional_properties_false() {
    let errors =
        validate(&schema(), &json!({"session": "s1", "nope": true})).expect_err("未知键应失败");
    assert_eq!(codes(&errors), vec!["E_ARG_UNEXPECTED"]);
    assert_eq!(errors[0].path, "nope");
}

#[test]
fn enum_violation_is_reported() {
    let errors =
        validate(&schema(), &json!({"session": "s1", "mode": "zzz"})).expect_err("枚举应失败");
    assert_eq!(codes(&errors), vec!["E_ARG_ENUM"]);
    assert_eq!(errors[0].path, "mode");
}

#[test]
fn numeric_range_is_reported() {
    let too_small = validate(&schema(), &json!({"session": "s1", "limit": 0})).expect_err("下限");
    assert_eq!(codes(&too_small), vec!["E_ARG_RANGE"]);
    assert!(too_small[0].message.contains("不能小于 1"));
    let too_big = validate(&schema(), &json!({"session": "s1", "limit": 11})).expect_err("上限");
    assert_eq!(codes(&too_big), vec!["E_ARG_RANGE"]);
}

#[test]
fn array_items_and_bounds_are_validated() {
    let empty = validate(&schema(), &json!({"session": "s1", "tags": []})).expect_err("minItems");
    assert_eq!(codes(&empty), vec!["E_ARG_RANGE"]);
    let too_many = validate(
        &schema(),
        &json!({"session": "s1", "tags": ["a", "b", "c"]}),
    )
    .expect_err("maxItems");
    assert_eq!(codes(&too_many), vec!["E_ARG_RANGE"]);
    let bad_item = validate(&schema(), &json!({"session": "s1", "tags": [1]})).expect_err("items");
    assert_eq!(codes(&bad_item), vec!["E_ARG_TYPE"]);
    assert_eq!(bad_item[0].path, "tags[0]");
}

#[test]
fn string_min_length_is_validated() {
    let errors = validate(&schema(), &json!({"session": ""})).expect_err("minLength");
    assert_eq!(codes(&errors), vec!["E_ARG_RANGE"]);
    assert_eq!(errors[0].path, "session");
}

#[test]
fn non_object_arguments_is_type_error() {
    let errors = validate(&schema(), &json!([1, 2])).expect_err("数组 arguments");
    assert_eq!(codes(&errors), vec!["E_ARG_TYPE"]);
    assert_eq!(errors[0].path, "");
    assert_eq!(
        format_errors(&errors),
        "E_ARG_TYPE <arguments>: arguments 必须是对象"
    );
    let text = validate(&schema(), &json!("nope")).expect_err("字符串 arguments");
    assert_eq!(codes(&text), vec!["E_ARG_TYPE"]);
}

#[test]
fn missing_schema_is_reported() {
    let errors = validate(&Value::Null, &json!({})).expect_err("无 schema");
    assert_eq!(errors[0].message, "工具缺少 inputSchema");
}

#[test]
fn multiple_errors_are_collected_in_order() {
    let errors = validate(&schema(), &json!({"limit": "3", "mode": "zzz", "nope": 1}))
        .expect_err("多条错误");
    assert_eq!(
        codes(&errors),
        vec![
            "E_ARG_MISSING",
            "E_ARG_UNEXPECTED",
            "E_ARG_TYPE",
            "E_ARG_ENUM"
        ]
    );
    let text = format_errors(&errors);
    assert_eq!(text.lines().count(), 4);
    assert!(text.contains("E_ARG_MISSING session: 缺少必填参数"));
}

#[test]
fn integer_valued_float_is_accepted_for_integer_schema() {
    // 与 JS `Number.isInteger(1.0) === true` 一致。
    assert!(validate(&schema(), &json!({"session": "s1", "limit": 2.0})).is_ok());
}

#[test]
fn frozen_tool_schema_is_enforced() {
    let contract = crate::tools::contract();
    let tool = contract.tool("browser_rule_add").expect("browser_rule_add");
    let errors = validate(&tool.input_schema, &json!({})).expect_err("rule 必填");
    assert_eq!(codes(&errors), vec!["E_ARG_MISSING"]);
    assert_eq!(errors[0].path, "rule");
    assert!(validate(&tool.input_schema, &json!({"rule": {"match": "*"}})).is_ok());
    let unexpected = validate(
        &tool.input_schema,
        &json!({"rule": {}, "definitely_not_declared": 1}),
    )
    .expect_err("未知键");
    assert_eq!(codes(&unexpected), vec!["E_ARG_UNEXPECTED"]);
}

#[test]
fn describe_truncates_long_strings() {
    let long = "x".repeat(60);
    let errors = validate(
        &schema(),
        &json!({"session": "s1", "limit": 1, "mode": long}),
    )
    .expect_err("枚举");
    assert!(errors[0].message.contains('…'), "{}", errors[0].message);
}
