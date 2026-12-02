//! daemon `status` 三块（`auth` / `recovery` / `compatibility`）的冻结模板接入（Phase 3 / P3.2）。
//!
//! ## 为什么是模板而不是现场派生
//! Node `buildStatus()`（`daemon/health.js`）的这三块来自 `authGuard.snapshot()`、
//! `sessionRecovery.snapshot()` 与 `featureMatrix()`；本切片没有扩展连接、配对/设备存储、
//! 持久化会话与租约，现场派生只会得到"看起来像真的"的假值。因此按仓库既有纪律
//! （`protocol/mcp-tools.json`、`protocol/recovery-playbook.json` 同款）：
//! 由 [`STATUS_TEMPLATE_JSON`]（`tools/status-freeze.mjs` 从**真实 Node daemon** 抓取）
//! 编译期嵌入，Rust 只做**模板回填**。
//!
//! ## 三块的语义边界
//! - `auth`：空闲 daemon 恒为 `{"tracked":0,"blocked":[]}`（`lib/auth-guard.mjs` 的
//!    `snapshot()`）；本进程没有 WS 连接/配对存储，这个值与"没有 tracked/blocked"等价。
//! - `compatibility`：静态特性矩阵（协议元数据派生，与运行时无关）。`browsers` 必须反映
//!    **当前真实扩展连接**，所以由调用方传入；本切片不接扩展 => `[]`。
//! - `recovery`：结构固定、空闲态数值近零的启动恢复快照。模板里的 7 个动态占位符由
//!    [`recovery_block`] 用**本进程真实值**替换：
//!    `<at>` 当前 ms、`<startedAt>` 启动 ms、`<uptimeMs>` 差值、
//!    `<ledger.at>` / `<report.generatedAt>` 启动时刻 ISO 8601（UTC）、
//!    `<leaseReconcile.at>` / `<report.at>` 启动 ms。
//!
//! 漂移门禁：Node 侧三块一改，`node tools/status-freeze.mjs --check` 立刻红；
//! 模板本身损坏时这里 `panic!`（与 `bb-mcp` 的冻结表同策略：宁可启动即失败，也不静默输出假值）。

use std::sync::LazyLock;

use serde_json::{json, Map, Value};

/// 冻结的 status 模板（`tools/status-freeze.mjs` 生成，只读）。
pub const STATUS_TEMPLATE_JSON: &str = include_str!("../../../protocol/status-template.json");
/// 模板文件路径（用于文档与错误信息）。
pub const STATUS_TEMPLATE_NAME: &str = "protocol/status-template.json";
/// `compatibility.daemon.features` 的 feature 数量（与 `protocol/manifest.json` 的 features 一致）。
pub const EXPECTED_FEATURE_COUNT: usize = 15;
/// `recoveryTemplate` 里由运行时回填的动态占位符。
pub const PLACEHOLDERS: [&str; 7] = [
    "<at>",
    "<startedAt>",
    "<uptimeMs>",
    "<ledger.at>",
    "<leaseReconcile.at>",
    "<report.at>",
    "<report.generatedAt>",
];

/// 模板中本模块用到的三块（其余字段是生成物元数据，不进入响应）。
struct Template {
    auth: Value,
    compatibility: Value,
    recovery_template: Value,
}

fn template() -> &'static Template {
    static TEMPLATE: LazyLock<Template> = LazyLock::new(|| {
        let root: Value = serde_json::from_str(STATUS_TEMPLATE_JSON)
            .unwrap_or_else(|err| panic!("冻结的 {STATUS_TEMPLATE_NAME} 损坏：{err}"));
        let field = |name: &str| {
            root.get(name)
                .cloned()
                .unwrap_or_else(|| panic!("冻结的 {STATUS_TEMPLATE_NAME} 缺少 {name}"))
        };
        let template = Template {
            auth: field("auth"),
            compatibility: field("compatibility"),
            recovery_template: field("recoveryTemplate"),
        };
        let rendered = template.recovery_template.to_string();
        for placeholder in PLACEHOLDERS {
            assert!(
                rendered.contains(placeholder),
                "冻结的 {STATUS_TEMPLATE_NAME} 缺少占位符 {placeholder}（运行时无法回填）"
            );
        }
        template
    });
    &TEMPLATE
}

/// `auth` 块：本进程没有 tracked/blocked 的 WS 连接，冻结模板即准确描述。
/// `auth` 的预序列化 JSON（静态：当前实现没有设备/配对存储，恒为 `{tracked:0,blocked:[]}`）。
pub fn auth_json_static() -> &'static str {
    static CACHED: LazyLock<String> = LazyLock::new(|| {
        serde_json::to_string(&auth_block()).unwrap_or_else(|err| panic!("auth 序列化失败：{err}"))
    });
    &CACHED
}

/// `compatibility` 的预序列化 JSON。
///
/// Rust daemon 不接扩展，`browsers` 恒为 `[]`，因此整块是静态的：
/// 启动时序列化一次，之后每请求只做字符串拼接（这是 status 延迟的主要来源）。
pub fn compatibility_json_static() -> &'static str {
    static CACHED: LazyLock<String> = LazyLock::new(|| {
        serde_json::to_string(&compatibility_block(serde_json::json!([])))
            .unwrap_or_else(|err| panic!("compatibility 序列化失败：{err}"))
    });
    &CACHED
}

pub fn auth_block() -> Value {
    template().auth.clone()
}

/// `compatibility` 块：模板里的静态特征矩阵 + 调用方给出的**真实**扩展列表。
///
/// `browsers` 不取模板值（模板抓取时恒为 `[]`），避免以后接上扩展却仍上报空列表。
pub fn compatibility_block(browsers: Value) -> Value {
    let mut block = template().compatibility.clone();
    if let Value::Object(map) = &mut block {
        map.insert("browsers".to_string(), browsers);
    }
    block
}

/// `recovery` 块：模板结构 + 本进程启动恢复证据。
///
/// `now_ms` / `started_at` 是 epoch 毫秒，`uptime_ms` 为两者差值；
/// `ledger.at` 与 `report.generatedAt` 取**启动时刻**的 ISO 8601（UTC），
/// `leaseReconcile.at` / `report.at` 取启动 epoch 毫秒（Node 在启动时产出这两份证据）。
pub fn recovery_block(now_ms: i64, started_at: i64, uptime_ms: u64) -> Value {
    let mut block = template().recovery_template.clone();
    let started_iso = iso8601_utc(started_at);
    let Value::Object(map) = &mut block else {
        return block;
    };
    map.insert("at".to_string(), json!(now_ms));
    map.insert("startedAt".to_string(), json!(started_at));
    map.insert("uptimeMs".to_string(), json!(uptime_ms));
    insert_nested(map, "ledger", "at", json!(started_iso));
    insert_nested(map, "leaseReconcile", "at", json!(started_at));
    insert_nested(map, "report", "at", json!(started_at));
    insert_nested(map, "report", "generatedAt", json!(started_iso));
    block
}

/// 在 `parent` 对象的 `key` 上写值；模板形状由 [`template`] 校验，缺失时保持原状（不 panic 请求路径）。
fn insert_nested(map: &mut Map<String, Value>, parent: &str, key: &str, value: Value) {
    if let Some(child) = map.get_mut(parent).and_then(Value::as_object_mut) {
        child.insert(key.to_string(), value);
    }
}

/// epoch 毫秒 -> Node `new Date(ms).toISOString()` 同形的 `YYYY-MM-DDTHH:MM:SS.mmmZ`（UTC）。
///
/// 日期换算复用 `bb_audit::utc_date`（同一份 `civil_from_days` 实现，不跨 crate 改它）；
/// 时/分/秒/毫秒由当天余数直接得出。
pub fn iso8601_utc(epoch_ms: i64) -> String {
    let millis = u64::try_from(epoch_ms).unwrap_or(0);
    let date = bb_audit::utc_date(millis);
    let in_day = millis % bb_audit::MILLIS_PER_DAY;
    let hours = in_day / 3_600_000;
    let minutes = (in_day % 3_600_000) / 60_000;
    let seconds = (in_day % 60_000) / 1_000;
    let millis_part = in_day % 1_000;
    format!("{date}T{hours:02}:{minutes:02}:{seconds:02}.{millis_part:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use crate::state::DaemonState;

    fn keys(value: &Value) -> BTreeSet<String> {
        value
            .as_object()
            .expect("应为 JSON 对象")
            .keys()
            .cloned()
            .collect()
    }

    fn key_set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    /// 递归比较"形状"：对象键集合与数组长度必须一致；叶子类型允许不同（占位符 string -> 真实值）。
    fn assert_same_shape(actual: &Value, templ: &Value, path: &str) {
        match (actual, templ) {
            (Value::Object(actual_map), Value::Object(template_map)) => {
                let actual_keys: BTreeSet<&String> = actual_map.keys().collect();
                let template_keys: BTreeSet<&String> = template_map.keys().collect();
                assert_eq!(actual_keys, template_keys, "{path} 键集合与模板不一致");
                for (key, template_value) in template_map {
                    assert_same_shape(
                        &actual_map[key.as_str()],
                        template_value,
                        &format!("{path}/{key}"),
                    );
                }
            }
            (Value::Array(actual_items), Value::Array(template_items)) => {
                assert_eq!(
                    actual_items.len(),
                    template_items.len(),
                    "{path} 数组长度与模板不一致"
                );
                for (index, template_item) in template_items.iter().enumerate() {
                    assert_same_shape(
                        &actual_items[index],
                        template_item,
                        &format!("{path}/{index}"),
                    );
                }
            }
            _ => {}
        }
    }

    fn state() -> DaemonState {
        DaemonState::with_token(
            45_678,
            PathBuf::from("C:/tmp/bb-status-template-tests"),
            "0123456789abcdef0123456789abcdef".into(),
        )
    }

    #[test]
    fn template_has_frozen_top_level_shape() {
        let root: Value = serde_json::from_str(STATUS_TEMPLATE_JSON).expect("模板 JSON");
        assert_eq!(
            keys(&root),
            key_set(&[
                "schema",
                "generator",
                "source",
                "note",
                "auth",
                "compatibility",
                "recoveryTemplate",
            ])
        );
        assert_eq!(root["schema"], "bridge.status-template/1");
        assert_eq!(root["generator"], "tools/status-freeze.mjs");
        assert!(root["note"].as_str().is_some_and(|note| !note.is_empty()));
    }

    #[test]
    fn frozen_template_contains_no_process_or_path_values() {
        // 生成物自检的 Rust 侧复查：模板里不得出现 pid/port/回环地址/Windows 路径分隔符。
        for needle in ["\"pid\"", "\"port\"", "127.0.0.1", "\\"] {
            assert!(
                !STATUS_TEMPLATE_JSON.contains(needle),
                "模板包含敏感/易变内容：{needle}"
            );
        }
    }

    #[test]
    fn auth_block_is_idle_auth_guard_snapshot() {
        assert_eq!(auth_block(), json!({"tracked": 0, "blocked": []}));
    }

    #[test]
    fn compatibility_block_is_static_matrix_and_uses_real_browsers() {
        let block = compatibility_block(json!([]));
        assert_eq!(keys(&block), key_set(&["browsers", "daemon"]));
        assert_eq!(keys(&block["daemon"]), key_set(&["features", "protocol"]));
        assert_eq!(block["daemon"]["protocol"], "2.0");
        let features = block["daemon"]["features"].as_object().expect("features");
        assert_eq!(features.len(), EXPECTED_FEATURE_COUNT);
        let feature_keys = key_set(&[
            "actual",
            "available",
            "blocking",
            "fallback",
            "label",
            "migration",
            "obligations",
            "required",
            "severity",
            "support",
        ]);
        for (name, feature) in features {
            assert_eq!(keys(feature), feature_keys, "feature {name} 键集合");
        }
        // browsers 是运行时实参：传入真实连接时必须原样出现，而不是被模板的 [] 吃掉。
        let with_browser = compatibility_block(json!([{"instanceId": "ext-1"}]));
        assert_eq!(
            with_browser["browsers"].as_array().expect("数组").len(),
            1,
            "compatibility.browsers 必须反映调用方传入的真实连接"
        );
    }

    #[test]
    fn recovery_template_keeps_placeholders_until_runtime() {
        let rendered = template().recovery_template.to_string();
        for placeholder in PLACEHOLDERS {
            assert!(rendered.contains(placeholder), "模板缺少 {placeholder}");
        }
    }

    #[test]
    fn recovery_block_replaces_every_placeholder() {
        const NOW: i64 = 1_796_104_611_184;
        const STARTED: i64 = 1_796_104_600_000;
        let block = recovery_block(NOW, STARTED, 11_184);
        let rendered = block.to_string();
        for placeholder in PLACEHOLDERS {
            assert!(!rendered.contains(placeholder), "响应里残留 {placeholder}");
        }
        assert_eq!(block["at"], json!(NOW));
        assert_eq!(block["startedAt"], json!(STARTED));
        assert_eq!(block["uptimeMs"], json!(11_184));
        assert_eq!(block["ledger"]["at"], json!("2026-12-01T05:56:40.000Z"));
        assert_eq!(block["leaseReconcile"]["at"], json!(STARTED));
        assert_eq!(block["report"]["at"], json!(STARTED));
        assert_eq!(
            block["report"]["generatedAt"],
            json!("2026-12-01T05:56:40.000Z")
        );
        // 占位符只替换叶子，不增删字段：结构必须与模板完全同形。
        assert_same_shape(&block, &template().recovery_template, "/recoveryTemplate");
    }

    #[test]
    fn iso8601_matches_node_to_iso_string() {
        // 与 Node `new Date(1796104611184).toISOString()` 完全一致（任务示例）。
        assert_eq!(iso8601_utc(1_796_104_611_184), "2026-12-01T05:56:51.184Z");
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso8601_utc(-1), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso8601_utc(946_684_800_001),
            "2000-01-01T00:00:00.001Z",
            "毫秒补零/跨日"
        );
    }

    #[test]
    fn status_payload_has_all_thirteen_node_keys_and_filled_blocks() {
        let status = state().status_payload();
        assert_eq!(
            keys(&status),
            key_set(&[
                "service",
                "version",
                "protocol",
                "pid",
                "port",
                "uptimeMs",
                "browsers",
                "sessions",
                "inflight",
                "queues",
                "auth",
                "recovery",
                "compatibility",
            ])
        );
        assert_eq!(status["auth"], json!({"tracked": 0, "blocked": []}));
        assert_eq!(
            status["compatibility"]["browsers"],
            json!([]),
            "本切片不接扩展：compatibility.browsers 恒为空数组"
        );
        assert_same_shape(
            &status["recovery"],
            &template().recovery_template,
            "/result/recovery",
        );
        let rendered = status.to_string();
        for placeholder in PLACEHOLDERS {
            assert!(
                !rendered.contains(placeholder),
                "status 里残留 {placeholder}"
            );
        }
        let ledger_at = status["recovery"]["ledger"]["at"]
            .as_str()
            .expect("ledger.at 应为 ISO 字符串");
        assert_eq!(ledger_at.len(), 24, "ISO 长度：{ledger_at}");
        assert_eq!(&ledger_at[10..11], "T", "ISO 日期/时间分隔：{ledger_at}");
        assert!(ledger_at.ends_with('Z'), "ISO 应为 UTC：{ledger_at}");
        // 显式 views 参数下的视图字段不得伪装成默认 status 字段。
        for omitted in ["ledger", "transfers", "views", "doctor", "leases"] {
            assert!(
                status.get(omitted).is_none(),
                "默认 status 不应包含视图 {omitted}"
            );
        }
    }
}
