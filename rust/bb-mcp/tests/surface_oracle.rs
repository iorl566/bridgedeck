//! 记录式 oracle：用 `tools/capture-surface.mjs` 从JS 服务端采集的 95 个响应
//! 逐条对比本实现（`resources/*`、`prompts/*`、`completion/complete`、`initialize`）。
//!
//! 归一化：临时 BB_HOME 路径 → `<BB_HOME>`；订阅时间/年龄/空闲时长等易变字段置空。
//! 除这些字段外要求逐字段相等（含关系图指纹、索引、新鲜度、订阅覆盖、分页游标）。

mod common;

use common::{
    cleanup, error_of, initialize_request, normalize, request, result_of, run_batch, temp_home,
};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/oracle-surface.json")).expect("oracle fixture")
}

/// 去掉随临时目录长度变化的字符计数（只用于内嵌 home 路径的 update/state 文本）。
fn strip_counts(value: &mut Value) {
    if let Value::Object(map) = value {
        map.remove("totalChars");
        map.remove("returnedChars");
        for item in map.values_mut() {
            strip_counts(item);
        }
    } else if let Value::Array(items) = value {
        for item in items {
            strip_counts(item);
        }
    }
}

fn diff_json(expected: &Value, actual: &Value, path: &str, out: &mut Vec<String>) {
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let next = format!("{path}/{key}");
                match (a.get(key), b.get(key)) {
                    (Some(left), Some(right)) => diff_json(left, right, &next, out),
                    (Some(left), None) => out.push(format!("{next}: 仅现有实现有 = {left}")),
                    (None, Some(right)) => out.push(format!("{next}: 仅本实现有 = {right}")),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                out.push(format!("{path}: 数组长度 {} != {}", a.len(), b.len()));
            }
            for (index, (left, right)) in a.iter().zip(b.iter()).enumerate() {
                diff_json(left, right, &format!("{path}/{index}"), out);
            }
        }
        (left, right) if left == right => {}
        (left, right) => out.push(format!("{path}: 现有 {left} != 本实现 {right}")),
    }
}

#[test]
fn recorded_surface_responses_match_reference() {
    let fixture = fixture();
    let cases = fixture["cases"].as_array().expect("cases");
    let home = temp_home("bb-mcp-oracle");
    let mut requests = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        requests.push(request(
            index as i64 + 1,
            case["method"].as_str().expect("method"),
            case["params"].clone(),
        ));
    }
    let output = run_batch(&home, &requests);
    assert_eq!(
        output.code,
        Some(0),
        "bb-mcp 应正常退出；stderr={}",
        output.stderr
    );
    assert!(
        output
            .notifications("notifications/resources/updated")
            .is_empty(),
        "本组用例不应产生资源更新通知"
    );

    let mut failures: Vec<String> = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let label = case["label"].as_str().unwrap_or("?");
        let id = index as i64 + 1;
        let Some(actual) = output.response(id) else {
            failures.push(format!("[{label}] 缺少响应 id={id}"));
            continue;
        };
        let mut expected = normalize(&case["response"], &home);
        let mut actual = normalize(actual, &home);
        // 请求 id 由客户端选择：只比较 jsonrpc + result/error。
        expected["id"] = Value::Null;
        actual["id"] = Value::Null;
        // update/state 文本内嵌 home 路径，字符数随临时目录长度变化；只跳过这两个计数。
        if label == "read-update-state" {
            strip_counts(&mut expected);
            strip_counts(&mut actual);
        }
        let mut diffs = Vec::new();
        diff_json(&expected, &actual, "", &mut diffs);
        if !diffs.is_empty() {
            failures.push(format!(
                "[{label}] {} 处差异:\n  {}",
                diffs.len(),
                diffs.into_iter().take(12).collect::<Vec<_>>().join("\n  ")
            ));
        }
    }
    cleanup(&home);
    assert!(
        failures.is_empty(),
        "oracle 不匹配（{} 例）:\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

#[test]
fn initialize_negotiates_protocol_and_reports_runtime_state() {
    let home = temp_home("bb-mcp-init");
    let output = run_batch(
        &home,
        &[
            initialize_request(1, "2025-06-18"),
            initialize_request(2, "1999-01-01"),
            request(
                3,
                "initialize",
                serde_json::json!({"capabilities": {}, "clientInfo": {"name": "no-version"}}),
            ),
        ],
    );
    cleanup(&home);
    assert_eq!(output.code, Some(0), "stderr={}", output.stderr);

    let supported = result_of(output.response(1).expect("r1"), "supported");
    assert_eq!(supported["protocolVersion"], "2025-06-18");
    assert_eq!(
        supported["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"]["version"],
        "2025-06-18"
    );
    assert_eq!(
        supported["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"]["supported"],
        true
    );

    let fallback = result_of(output.response(2).expect("r2"), "fallback");
    assert_eq!(fallback["protocolVersion"], "2024-11-05");
    let negotiated = &fallback["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"];
    assert_eq!(negotiated["fallback"], true);
    assert_eq!(negotiated["reason"], "requested-version-unsupported");

    let omitted = result_of(output.response(3).expect("r3"), "omitted");
    assert_eq!(omitted["protocolVersion"], "2024-11-05");
    let negotiated = &omitted["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"];
    assert_eq!(negotiated["fallback"], false);
    assert_eq!(negotiated["reason"], "client-omitted-version");

    // 顶层能力面必须完整存在，且与现有实现的声明一致。
    for namespace in [
        "browser-bridge/wire",
        "browser-bridge/progress",
        "browser-bridge/cancellation",
        "browser-bridge/snapshots",
        "browser-bridge/resource-subscriptions",
        "browser-bridge/list-pagination",
        "browser-bridge/resource-index",
        "browser-bridge/approval",
        "browser-bridge/error-map",
        "browser-bridge/completions",
        "browser-bridge/resource-graph",
        "browser-bridge/subscription-diff",
        "browser-bridge/prompt-versions",
        "browser-bridge/prompt-completion",
        "browser-bridge/approval-audit",
        "browser-bridge/recovery-playbook",
    ] {
        assert!(
            supported["capabilities"]["experimental"]
                .get(namespace)
                .is_some(),
            "缺少 experimental 命名空间 {namespace}"
        );
    }
    assert!(supported["capabilities"].get("completions").is_some());
    assert!(supported["capabilities"].get("prompts").is_some());
    assert!(supported["capabilities"].get("resources").is_some());
    assert_eq!(
        supported["capabilities"]["experimental"]["browser-bridge/wire"]["methods"]
            .as_array()
            .unwrap()
            .len(),
        17
    );
}

#[test]
fn method_errors_keep_reference_codes() {
    let home = temp_home("bb-mcp-errors");
    let output = run_batch(
        &home,
        &[
            request(
                1,
                "resources/read",
                serde_json::json!({"uri": "bridge://nope"}),
            ),
            request(2, "resources/read", serde_json::json!({"uri": 42})),
            request(3, "resources/subscribe", serde_json::json!({})),
            request(
                4,
                "resources/subscribe",
                serde_json::json!({"uri": "bridge://nope"}),
            ),
            request(
                5,
                "resources/subscribe",
                serde_json::json!({"uri": "bridge://protocol/summary?limit=0"}),
            ),
            request(6, "prompts/get", serde_json::json!({"name": "nope"})),
            request(
                7,
                "completion/complete",
                serde_json::json!({"ref": {"type": "ref/prompt", "name": "nope"}, "argument": {"name": "x", "value": ""}}),
            ),
            request(
                8,
                "resources/list",
                serde_json::json!({"cursor": "garbage"}),
            ),
            request(
                9,
                "resources/templates/list",
                serde_json::json!({"limit": 0}),
            ),
            request(
                10,
                "prompts/list",
                serde_json::json!({"cursor": "bb1.resources.0"}),
            ),
        ],
    );
    cleanup(&home);
    assert_eq!(output.code, Some(0), "stderr={}", output.stderr);

    let checks: [(i64, i64, &str); 10] = [
        (1, -32002, "未知资源：bridge://nope"),
        (2, -32602, "只支持 bridge:// 资源：42"),
        (3, -32602, "resources/subscribe 需要字符串 params.uri"),
        (4, -32002, "未知资源：bridge://nope"),
        (5, -32602, "limit 必须在 1..65536 之间"),
        (6, -32602, "未知 prompt：nope"),
        (7, -32602, "E_NOT_FOUND: 未知 prompt：nope"),
        (8, -32602, "E_BAD_ARG: cursor"),
        (9, -32602, "E_BAD_ARG: 分页 limit 必须是 ≥1 的整数"),
        (
            10,
            -32602,
            "E_BAD_ARG: cursor 属于 resources 列表，不能用于 prompts",
        ),
    ];
    for (id, code, needle) in checks {
        let error = error_of(
            output.response(id).unwrap_or_else(|| panic!("id {id}")),
            "error",
        );
        assert_eq!(error["code"], code, "id {id}: {error}");
        let message = error["message"].as_str().unwrap_or("");
        assert!(
            message.contains(needle),
            "id {id}: 消息 {message:?} 未包含 {needle:?}"
        );
    }
}
