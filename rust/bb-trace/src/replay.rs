//! Trace → plan steps for `bridge replay`.
//!
//! The conversion is a pure deterministic mapping: Trace v3 steps
//! (`{op, target, value/key}`) become plan steps (`{method, params}`), and
//! anything that cannot be replayed (redacted values, missing targets, tab
//! switching, unsupported operations) is skipped with an explicit reason.

use crate::js::{js_string, JsValue};

/// One replayable plan step: `{method, params}`.
#[derive(Clone, Debug)]
pub struct ReplayStep {
    /// Plan method name.
    pub method: String,
    /// Plan params (ordered object).
    pub params: JsValue,
}

/// One skipped trace step.
#[derive(Clone, Debug)]
pub struct SkippedStep {
    /// Index in the input steps list.
    pub index: usize,
    /// Why it was skipped.
    pub reason: String,
    /// Original step kind / op, when present.
    pub kind: Option<JsValue>,
}

/// The result of [`normalize_trace_steps`].
#[derive(Clone, Debug, Default)]
pub struct NormalizedReplay {
    /// Replayable steps in input order.
    pub steps: Vec<ReplayStep>,
    /// Skipped steps in input order.
    pub skipped: Vec<SkippedStep>,
}

impl NormalizedReplay {
    /// `{steps, skipped}`.
    pub fn to_js(&self) -> JsValue {
        JsValue::object([
            (
                "steps",
                JsValue::array(self.steps.iter().map(|step| {
                    JsValue::object([
                        ("method", JsValue::String(step.method.clone())),
                        ("params", step.params.clone()),
                    ])
                })),
            ),
            (
                "skipped",
                JsValue::array(self.skipped.iter().map(|item| {
                    JsValue::object([
                        ("index", JsValue::Number(item.index as f64)),
                        ("reason", JsValue::String(item.reason.clone())),
                        ("kind", item.kind.clone().unwrap_or(JsValue::Null)),
                    ])
                })),
            ),
        ])
    }
}

fn target_params(step: &JsValue, method: &str) -> Option<JsValue> {
    let target = step.get("target").filter(|value| value.truthy());
    let target = match target {
        Some(value) if value.is_object() || value.is_array() => value,
        _ => return None,
    };
    if let Some(JsValue::String(text)) = target.get("ref") {
        if !text.is_empty() {
            return Some(JsValue::object([("ref", JsValue::String(text.clone()))]));
        }
    }
    if let Some(JsValue::String(text)) = target.get("selector") {
        if !text.is_empty() {
            return Some(JsValue::object([(
                "selector",
                JsValue::String(text.clone()),
            )]));
        }
    }
    if method == "click" {
        if let Some(JsValue::String(text)) = target.get("name") {
            if !text.is_empty() {
                return Some(JsValue::object([("text", JsValue::String(text.clone()))]));
            }
        }
    }
    None
}

fn string_or_empty(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Undefined) | Some(JsValue::Null) => String::new(),
        Some(other) => js_string(other),
    }
}

/// Map one Trace v3 step to a plan step, or a skip reason.
fn trace_step_to_replay(step: &JsValue) -> Result<(String, JsValue), String> {
    let op = match step.get("op") {
        Some(value) if value.truthy() => js_string(value),
        _ => String::new(),
    };
    let method = match op.as_str() {
        "click" => "click",
        "hover" => "hover",
        "fill" => "fill",
        "press" => "press",
        "select" => "select",
        _ => {
            return Err(if op == "switch_tab" {
                "切换标签页步骤无法按 trace 回放（缺少 tab 标识）".to_string()
            } else {
                format!(
                    "不支持的 Trace 步骤：{}",
                    if op.is_empty() { "(空)" } else { &op }
                )
            })
        }
    };
    let Some(mut params) = target_params(step, method) else {
        return Err("缺少可回放目标（ref/selector）".to_string());
    };
    if method == "fill" {
        if step.get("redacted").and_then(JsValue::as_bool) == Some(true) {
            return Err("敏感字段已脱敏，回放前需要人工补值".to_string());
        }
        let value = match step.get("value") {
            None | Some(JsValue::Undefined) | Some(JsValue::Null) => String::new(),
            Some(value) => js_string(value),
        };
        params.insert("value", JsValue::String(value));
    } else if method == "press" {
        let key = string_or_empty(step.get("key"));
        if key.is_empty() {
            return Err("press 步骤缺少 key".to_string());
        }
        params.insert("key", JsValue::String(key));
        if let Some(modifiers) = step.get("modifiers").and_then(JsValue::as_array) {
            if !modifiers.is_empty() {
                let kept: Vec<JsValue> = modifiers
                    .iter()
                    .filter(|item| {
                        let text = js_string(item);
                        ["ctrl", "alt", "shift", "meta"].contains(&text.as_str())
                    })
                    .cloned()
                    .collect();
                if !kept.is_empty() {
                    params.insert("modifiers", JsValue::Array(kept));
                }
            }
        }
    } else if method == "select" {
        let selection_value = step
            .get("selection")
            .and_then(JsValue::as_array)
            .and_then(|items| items.first())
            .and_then(|item| {
                item.get("value")
                    .filter(|value| !matches!(value, JsValue::Undefined))
                    .cloned()
            });
        let value = selection_value
            .unwrap_or_else(|| step.get("value").cloned().unwrap_or(JsValue::Undefined));
        if matches!(value, JsValue::Undefined | JsValue::Null) {
            return Err("select 步骤缺少 value".to_string());
        }
        params.insert("value", JsValue::String(js_string(&value)));
    }
    Ok((method.to_string(), params))
}

/// Normalize a Trace v3 document, a step array or a record-step shaped input
/// into replayable plan steps plus skipped-step reasons.
pub fn normalize_trace_steps(input: &JsValue) -> Result<NormalizedReplay, String> {
    let source: &[JsValue] = if let Some(items) = input.as_array() {
        items
    } else if let Some(items) = input.get("steps").and_then(JsValue::as_array) {
        items
    } else {
        return Err("trace 缺少 steps 数组（期望 {version:3, steps:[...]}）".to_string());
    };
    let mut normalized = NormalizedReplay::default();
    for (index, step) in source.iter().enumerate() {
        if !(step.is_object() || step.is_array()) {
            normalized.skipped.push(SkippedStep {
                index,
                reason: "step 不是对象".to_string(),
                kind: None,
            });
            continue;
        }
        if let Some(JsValue::String(op)) = step.get("op") {
            if !op.is_empty() {
                match trace_step_to_replay(step) {
                    Ok((method, params)) => normalized.steps.push(ReplayStep { method, params }),
                    Err(reason) => normalized.skipped.push(SkippedStep {
                        index,
                        reason,
                        kind: Some(JsValue::String(op.clone())),
                    }),
                }
                continue;
            }
        }
        let method = match step.get("method") {
            Some(JsValue::String(text)) => text.clone(),
            _ => String::new(),
        };
        if method.is_empty() {
            let kind = step.get("kind").filter(|value| value.truthy()).cloned();
            normalized.skipped.push(SkippedStep {
                index,
                reason: "缺少 method".to_string(),
                kind,
            });
            continue;
        }
        let kind = match step.get("kind") {
            Some(JsValue::String(text)) => text.clone(),
            _ => "action".to_string(),
        };
        if !["action", "observe", "wait"].contains(&kind.as_str()) {
            normalized.skipped.push(SkippedStep {
                index,
                reason: format!("非可回放步骤（{kind}）"),
                kind: Some(JsValue::String(kind)),
            });
            continue;
        }
        let mut params = match step.get("params") {
            Some(value) if value.is_object() || value.is_array() => value.clone(),
            _ => JsValue::Object(Vec::new()),
        };
        if !params.is_object() {
            params = JsValue::Object(Vec::new());
        }
        if let Some(target) = step.get("target").filter(|value| value.truthy()) {
            if target.is_object() || target.is_array() {
                if params.get("ref").is_none() {
                    if let Some(JsValue::String(text)) = target.get("ref") {
                        if !text.is_empty() {
                            params.insert("ref", JsValue::String(text.clone()));
                        }
                    }
                }
                if params.get("selector").is_none() {
                    if let Some(JsValue::String(text)) = target.get("selector") {
                        if !text.is_empty() {
                            params.insert("selector", JsValue::String(text.clone()));
                        }
                    }
                }
                if params.get("url").is_none() {
                    if let Some(JsValue::String(text)) = target.get("url") {
                        if !text.is_empty() {
                            params.insert("url", JsValue::String(text.clone()));
                        }
                    }
                }
            }
        }
        normalized.steps.push(ReplayStep { method, params });
    }
    Ok(normalized)
}

/// Dry-run summary: source, step counts, method sequence and stale-ref
/// warnings for recorded `@ref` targets.
pub fn summarize_replay_plan(normalized: &NormalizedReplay, source: Option<&str>) -> JsValue {
    let mut refs: Vec<(usize, String, String)> = Vec::new();
    for (index, step) in normalized.steps.iter().enumerate() {
        if let Some(JsValue::String(text)) = step.params.get("ref") {
            if !text.is_empty() {
                refs.push((index, text.clone(), step.method.clone()));
            }
        }
    }
    let warnings: Vec<JsValue> = refs
        .iter()
        .take(10)
        .map(|(_, reference, method)| {
            JsValue::String(format!(
                "{method} 使用记录时的 @ref {reference}；回放前请确认目标仍在原位置"
            ))
        })
        .collect();
    JsValue::object([
        (
            "source",
            source
                .map(|text| JsValue::String(text.to_string()))
                .unwrap_or(JsValue::Null),
        ),
        ("totalSteps", JsValue::Number(normalized.steps.len() as f64)),
        ("skipped", JsValue::Number(normalized.skipped.len() as f64)),
        (
            "skippedReasons",
            JsValue::array(normalized.skipped.iter().take(20).map(|item| {
                JsValue::object([
                    ("index", JsValue::Number(item.index as f64)),
                    ("reason", JsValue::String(item.reason.clone())),
                    ("kind", item.kind.clone().unwrap_or(JsValue::Null)),
                ])
            })),
        ),
        (
            "methods",
            JsValue::array(
                normalized
                    .steps
                    .iter()
                    .map(|step| JsValue::String(step.method.clone())),
            ),
        ),
        ("staleRefWarning", JsValue::Array(warnings)),
    ])
}

/// `steps` array JSON for the plan request (`normalized.steps`).
pub fn steps_json(normalized: &NormalizedReplay) -> String {
    crate::js::to_compact(&steps_value(normalized))
}

/// `steps` as an ordered JSON array.
pub fn steps_value(normalized: &NormalizedReplay) -> JsValue {
    JsValue::array(normalized.steps.iter().map(|step| {
        JsValue::object([
            ("method", JsValue::String(step.method.clone())),
            ("params", step.params.clone()),
        ])
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_steps_map_and_skip() {
        let input = JsValue::from_json(&serde_json::json!({
            "version": 3,
            "steps": [
                {"op": "click", "target": {"ref": "@e3", "selector": "#a", "role": "button", "name": "Go"}},
                {"op": "click", "target": {"role": "button", "name": "Only Text"}},
                {"op": "fill", "target": {"selector": "#kw"}, "value": "hello"},
                {"op": "fill", "target": {"selector": "#pw"}, "value": "***", "redacted": true},
                {"op": "press", "target": {"selector": "#kw"}, "key": "Enter", "modifiers": ["shift", "ctrl", "bogus"]},
                {"op": "select", "target": {"selector": "#city"}, "selection": [{"value": "ny"}]},
                {"op": "switch_tab"}
            ]
        }));
        let normalized = normalize_trace_steps(&input).unwrap();
        let methods: Vec<&str> = normalized
            .steps
            .iter()
            .map(|step| step.method.as_str())
            .collect();
        assert_eq!(methods, vec!["click", "click", "fill", "press", "select"]);
        assert_eq!(normalized.skipped.len(), 2);
        assert_eq!(
            normalized.steps[0]
                .params
                .get("ref")
                .and_then(JsValue::as_str),
            Some("@e3")
        );
        assert_eq!(
            normalized.steps[1]
                .params
                .get("text")
                .and_then(JsValue::as_str),
            Some("Only Text")
        );
        assert_eq!(
            normalized.steps[3]
                .params
                .get("modifiers")
                .and_then(JsValue::as_array)
                .map(|items| items.len()),
            Some(2)
        );
    }

    #[test]
    fn missing_steps_is_an_error() {
        let error = normalize_trace_steps(&JsValue::from_json(&serde_json::json!({"version": 3})))
            .unwrap_err();
        assert!(error.contains("缺少 steps"));
    }

    #[test]
    fn summary_lists_stale_refs() {
        let input = JsValue::from_json(&serde_json::json!({
            "steps": [{"method": "click", "params": {"ref": "@e1"}}]
        }));
        let normalized = normalize_trace_steps(&input).unwrap();
        let summary = summarize_replay_plan(&normalized, Some("/tmp/trace.json"));
        assert_eq!(
            summary.get("totalSteps").and_then(JsValue::as_f64),
            Some(1.0)
        );
        let warnings = summary
            .get("staleRefWarning")
            .and_then(JsValue::as_array)
            .unwrap();
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].as_str().unwrap().contains("@e1"));
    }
}
