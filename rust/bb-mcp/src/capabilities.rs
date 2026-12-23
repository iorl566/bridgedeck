//! `initialize` 应答：能力面来自冻结资产 `assets/initialize.json`（由
//! `tools/capture-surface.mjs` 从JS 服务端采集），运行时只回填随状态/环境变化的字段。
//!
//! 回填项：协议版本与 wire 协商结果、快照目录/恢复计数/上限、审批环境开关、
//! 审批账本开关与规模、进度上限、订阅上限、补全目录规模、模板数量。

use std::sync::LazyLock;

use serde_json::{json, Value};

use crate::approval::ApprovalSettings;
use crate::config::Runtime;
use crate::resources::ResourceRegistry;
use crate::rpc::{self, Negotiated};

const INITIALIZE_JSON: &str = include_str!("../assets/initialize.json");

static INITIALIZE_ASSET: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(INITIALIZE_JSON).expect("initialize.json 资产损坏"));

/// 运行时环境里的轻量状态（不依赖资源注册表的部分）。
pub struct InitializeInputs<'a> {
    /// 运行时配置。
    pub runtime: &'a Runtime,
    /// 审批设置。
    pub approval: &'a ApprovalSettings,
    /// 协议协商结果。
    pub negotiated: &'a Negotiated,
    /// 技能参考数量。
    pub skill_references: usize,
    /// 已知会话数量。
    pub sessions: usize,
    /// 快照恢复计数（`Restored::to_json`）。
    pub restored: Value,
}

/// 构造 `initialize` 的 result。
pub fn initialize(inputs: &InitializeInputs<'_>) -> Value {
    let mut result = INITIALIZE_ASSET.clone();
    result["protocolVersion"] = json!(inputs.negotiated.version);
    let Some(capabilities) = result
        .get_mut("capabilities")
        .and_then(Value::as_object_mut)
    else {
        return result;
    };
    let Some(experimental) = capabilities
        .get_mut("experimental")
        .and_then(Value::as_object_mut)
    else {
        return result;
    };
    experimental.insert(
        "browser-bridge/wire".to_string(),
        rpc::wire_snapshot(inputs.negotiated),
    );
    let runtime = inputs.runtime;
    if let Some(snapshots) = experimental
        .get_mut("browser-bridge/snapshots")
        .and_then(Value::as_object_mut)
    {
        snapshots.insert(
            "dir".to_string(),
            json!(runtime.snapshot_dir.to_string_lossy()),
        );
        snapshots.insert("restored".to_string(), inputs.restored.clone());
        snapshots.insert("ttlMs".to_string(), json!(runtime.snapshot_limits.ttl_ms));
        snapshots.insert(
            "maxTotalBytes".to_string(),
            json!(runtime.snapshot_limits.max_total_bytes),
        );
        snapshots.insert(
            "maxEntryBytes".to_string(),
            json!(runtime.snapshot_limits.max_entry_bytes),
        );
    }
    if let Some(approval) = experimental
        .get_mut("browser-bridge/approval")
        .and_then(Value::as_object_mut)
    {
        approval.insert("envEnforced".to_string(), json!(inputs.approval.enforced));
        approval.insert(
            "envDisabled".to_string(),
            json!(crate::approval::is_disabled(
                runtime.approval_value.as_deref()
            )),
        );
    }
    if let Some(audit) = experimental
        .get_mut("browser-bridge/approval-audit")
        .and_then(Value::as_object_mut)
    {
        audit.insert("enabled".to_string(), json!(runtime.approval_audit_enabled));
        if let Some(ledger) = audit.get_mut("ledger").and_then(Value::as_object_mut) {
            ledger.insert("enabled".to_string(), json!(runtime.approval_audit_enabled));
            ledger.insert("size".to_string(), json!(0));
            ledger.insert("headHash".to_string(), Value::Null);
        }
    }
    if let Some(progress) = experimental
        .get_mut("browser-bridge/progress")
        .and_then(Value::as_object_mut)
    {
        progress.insert(
            "maxNotifications".to_string(),
            json!(runtime.progress_max_notifications),
        );
    }
    if let Some(subscriptions) = experimental
        .get_mut("browser-bridge/resource-subscriptions")
        .and_then(Value::as_object_mut)
    {
        subscriptions.insert(
            "supported".to_string(),
            json!(runtime.subscription_limits.enabled),
        );
        subscriptions.insert(
            "maxSubscriptions".to_string(),
            json!(runtime.subscription_limits.max_subscriptions),
        );
        subscriptions.insert(
            "maxNotificationsPerUpdate".to_string(),
            json!(runtime.subscription_limits.max_notifications_per_update),
        );
    }
    if let Some(completions) = experimental
        .get_mut("browser-bridge/completions")
        .and_then(Value::as_object_mut)
    {
        if let Some(catalog) = completions
            .get_mut("catalog")
            .and_then(Value::as_object_mut)
        {
            catalog.insert(
                "skillReferences".to_string(),
                json!(inputs.skill_references),
            );
            catalog.insert("sessions".to_string(), json!(inputs.sessions));
        }
    }
    let templates = ResourceRegistry::templates();
    if let Some(index) = experimental
        .get_mut("browser-bridge/resource-index")
        .and_then(Value::as_object_mut)
    {
        index.insert("templates".to_string(), json!(templates.len()));
    }
    if let Some(graph) = experimental
        .get_mut("browser-bridge/resource-graph")
        .and_then(Value::as_object_mut)
    {
        let template_uris: Vec<Value> = templates
            .iter()
            .filter_map(|row| row.get("uriTemplate").cloned())
            .collect();
        graph.insert("templates".to_string(), Value::Array(template_uris));
    }
    result
}

/// 从资源注册表派生 `InitializeInputs` 并构造应答。
pub fn initialize_with_registry(
    runtime: &Runtime,
    approval: &ApprovalSettings,
    negotiated: &Negotiated,
    registry: &ResourceRegistry,
) -> Value {
    let inputs = InitializeInputs {
        runtime,
        approval,
        negotiated,
        skill_references: registry.skill_references().len(),
        sessions: registry.known_session_ids().len(),
        restored: registry.restored.to_json(),
    };
    initialize(&inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rpc::negotiate;

    fn inputs(runtime: &Runtime) -> Value {
        let negotiated = negotiate(Some("2024-11-05"));
        let approval = ApprovalSettings::from_value(Some("off"));
        let inputs = InitializeInputs {
            runtime,
            approval: &approval,
            negotiated: &negotiated,
            skill_references: 14,
            sessions: 0,
            restored: json!({"observation": 0, "evidence": 0, "journal": 0, "skipped": 0, "corrupt": 0}),
        };
        initialize(&inputs)
    }

    #[test]
    fn asset_capabilities_are_preserved_and_patched() {
        let runtime = Runtime::for_home("target-test-home");
        let result = inputs(&runtime);
        assert_eq!(result["protocolVersion"], "2024-11-05");
        assert_eq!(result["serverInfo"]["name"], "browser-bridge");
        assert!(result["instructions"]
            .as_str()
            .unwrap_or("")
            .contains("resources/subscribe"));
        let caps = &result["capabilities"];
        assert!(caps.get("completions").is_some());
        assert!(caps.get("prompts").is_some());
        assert!(caps.get("resources").is_some());
        let experimental = &caps["experimental"];
        for key in [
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
            assert!(experimental.get(key).is_some(), "缺 {key}");
        }
        assert_eq!(
            experimental["browser-bridge/wire"]["methods"]
                .as_array()
                .unwrap()
                .len(),
            17
        );
        assert_eq!(
            experimental["browser-bridge/approval"]["envDisabled"],
            false
        );
        assert_eq!(
            experimental["browser-bridge/approval"]["envEnforced"],
            false
        );
        assert_eq!(
            experimental["browser-bridge/snapshots"]["restored"]["observation"],
            0
        );
        assert!(experimental["browser-bridge/snapshots"]["dir"]
            .as_str()
            .unwrap()
            .ends_with("mcp-snapshots"));
        assert_eq!(
            experimental["browser-bridge/resource-index"]["templates"],
            4
        );
        assert_eq!(
            experimental["browser-bridge/resource-graph"]["templates"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            experimental["browser-bridge/completions"]["catalog"]["skillReferences"],
            14
        );
    }

    #[test]
    fn wire_negotiation_is_reflected() {
        let runtime = Runtime::for_home("target-test-home");
        let negotiated = negotiate(Some("2025-06-18"));
        let approval = ApprovalSettings::from_value(None);
        let inputs = InitializeInputs {
            runtime: &runtime,
            approval: &approval,
            negotiated: &negotiated,
            skill_references: 14,
            sessions: 0,
            restored: json!({"observation": 0, "evidence": 0, "journal": 0, "skipped": 0, "corrupt": 0}),
        };
        let result = initialize(&inputs);
        assert_eq!(result["protocolVersion"], "2025-06-18");
        let negotiated_value =
            &result["capabilities"]["experimental"]["browser-bridge/wire"]["negotiated"];
        assert_eq!(negotiated_value["version"], "2025-06-18");
        assert_eq!(negotiated_value["supported"], true);
    }
}
