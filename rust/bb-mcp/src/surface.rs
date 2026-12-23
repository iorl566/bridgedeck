//! MCP 方法面实现（除 tools/call 外的请求）：initialize / tools/list / resources /
//! prompts / completion，以及错误码映射。

use serde_json::{json, Map, Value};

use crate::capabilities;
use crate::completion::{self, Catalog, CompletionFailure};
use crate::cursor;
use crate::freshness::{self, FreshnessEntry};
use crate::graph;
use crate::index;
use crate::prompts;
use crate::resources::{resource_uri_for_opt, ResourceRegistry};
use crate::time::now_ms;
use crate::uri::parse_resource_uri;
use crate::Outcome;
use crate::Server;

use crate::rpc;

/// JSON-RPC 错误结果（server 内共用）。
fn fail(id: &Value, code: i64, message: &str) -> Outcome {
    Outcome::reply(rpc::error_message(id, code, message))
}

impl Server<'_> {
    /// `initialize`：能力面与现有实现一致，运行时字段回填（含审批账本当前状态）。
    pub(crate) fn initialize(&self, params: &Value) -> Value {
        let requested = params.get("protocolVersion").and_then(Value::as_str);
        let negotiated = rpc::negotiate(requested);
        let mut result = {
            let state = self.state();
            capabilities::initialize_with_registry(
                &self.runtime,
                &self.approval,
                &negotiated,
                &state.resources,
            )
        };
        let ledger = self.ledger_lock();
        if let Some(audit) = result
            .pointer_mut("/capabilities/experimental/browser-bridge/approval-audit")
            .and_then(Value::as_object_mut)
        {
            audit.insert("enabled".to_string(), json!(ledger.enabled()));
            audit.insert("ledger".to_string(), ledger.meta());
        }
        result
    }

    /// `tools/list`：条目来自冻结契约；列表级账本/审批/进度状态按当前进程回填。
    pub(crate) fn tools_list(&self) -> Value {
        let mut result = crate::server::tool_list_result(self.contract);
        let ledger_meta = self.ledger_lock().meta();
        if let Some(meta) = result.get_mut("_meta").and_then(Value::as_object_mut) {
            if let Some(audit) = meta
                .get_mut("browser-bridge/approval-audit")
                .and_then(Value::as_object_mut)
            {
                audit.insert("ledger".to_string(), ledger_meta);
            }
            if let Some(approval) = meta
                .get_mut("browser-bridge/approval")
                .and_then(Value::as_object_mut)
            {
                approval.insert("envEnforced".to_string(), json!(self.approval.enforced));
                approval.insert(
                    "envDisabled".to_string(),
                    json!(crate::approval::is_disabled(
                        self.runtime.approval_value.as_deref()
                    )),
                );
            }
            if let Some(progress) = meta
                .get_mut("browser-bridge/progress")
                .and_then(Value::as_object_mut)
            {
                progress.insert(
                    "enabled".to_string(),
                    json!(self.runtime.progress_enabled),
                );
                progress.insert(
                    "maxNotifications".to_string(),
                    json!(self.runtime.progress_max_notifications),
                );
            }
        }
        result
    }

    /// `resources/list`：过滤/排序/分页 + 索引/新鲜度/关系图/订阅覆盖。
    pub(crate) fn resources_list(&self, id: &Value, params: &Value) -> Outcome {
        let mut state = self.state();
        let now = now_ms();
        let rows = state.resources.list();
        let graph_value = graph::build(&rows);
        let graph_diff = graph::diff(state.last_resource_graph.as_ref(), &graph_value);
        let graph_summary = graph::summarize(&graph_value);
        state.last_resource_graph = Some(graph_value.clone());

        let cursor_value = params.get("cursor");
        let limit_value = params.get("limit");
        let query = text_param(params, "query");
        let kind = filter_param(params, "kind");
        let mime = filter_param(params, "mimeType");
        let sort = match params.get("sort") {
            None | Some(Value::Null) => "catalog".to_string(),
            Some(Value::String(text)) if text.is_empty() => "catalog".to_string(),
            Some(value) => crate::resources::js_string_of(value),
        };
        if !index::SORT_MODES.contains(&sort.as_str()) {
            return fail(
                id,
                rpc::code::INTERNAL_ERROR,
                &format!(
                    "resources 排序方式必须是 catalog|kind|uri|priority，实际 {}",
                    serde_json::to_string(&sort).unwrap_or_else(|_| "\"\"".to_string())
                ),
            );
        }
        let listed = match index::query_resources(
            &rows,
            cursor_value,
            limit_value,
            query.as_deref(),
            kind.as_deref(),
            mime.as_deref(),
            &sort,
            "resources",
        ) {
            Ok(listed) => listed,
            Err(error) => {
                return fail(
                    id,
                    rpc::code::INVALID_PARAMS,
                    &format!("{}: {}", error.code, error.message),
                )
            }
        };
        let subscriptions = state.subscriptions.list();
        let subscription_info = state.subscriptions.info();
        let counters = state
            .subscriptions
            .stats()
            .get("counters")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let persistence = state.resources.persistence_stats();
        let updates = state.resources.update_stats();
        let restored = state.resources.restored.to_json();
        let freshness = freshness_report(&state.resources, now);
        let coverage = crate::subdiff::coverage_report(
            &subscriptions,
            &rows,
            Some(graph_summary["fingerprint"].as_str().unwrap_or("")),
        );
        let health = crate::subdiff::subscription_health(&subscriptions, now);
        let churn = crate::subdiff::churn_report(&counters);

        let mut result = Map::new();
        result.insert("resources".to_string(), Value::Array(listed.page));
        if let Some(next) = listed.paged.get("nextCursor").and_then(Value::as_str) {
            result.insert("nextCursor".to_string(), json!(next));
        }
        result.insert(
            "_meta".to_string(),
            json!({
                "browser-bridge/resources": {
                    "subscribe": true,
                    "listChanged": false,
                    "subscription": subscription_info,
                    "pagination": {
                        "cursorParam": "cursor",
                        "limitParam": "limit",
                        "offsetParam": "offset",
                        "defaultLimit": 32768,
                        "maxLimit": 65536,
                        "unit": "char"
                    },
                    "templates": ResourceRegistry::templates().len(),
                    "restored": restored,
                    "updates": updates,
                    "persistence": persistence,
                    "listPagination": listed.paged,
                    "index": listed.summary,
                    "freshness": freshness,
                    "graph": graph_summary,
                    "graphDiff": graph_diff,
                    "subscriptionCoverage": coverage,
                    "subscriptionHealth": health,
                    "subscriptionChurn": churn
                }
            }),
        );
        Outcome::reply(rpc::result_message(id, Value::Object(result)))
    }

    /// `resources/templates/list`。
    pub(crate) fn resources_templates_list(&self, id: &Value, params: &Value) -> Outcome {
        let templates = ResourceRegistry::templates();
        let page = match cursor::paginate(
            &templates,
            params.get("cursor"),
            params.get("limit"),
            "templates",
            cursor::DEFAULT_LIMIT,
            cursor::MAX_LIMIT,
        ) {
            Ok(page) => page,
            Err(error) => {
                return fail(
                    id,
                    rpc::code::INVALID_PARAMS,
                    &format!("{}: {}", error.code, error.message),
                )
            }
        };
        let mut result = Map::new();
        result.insert(
            "resourceTemplates".to_string(),
            Value::Array(page.page.clone()),
        );
        if let Some(next) = &page.next_cursor {
            result.insert("nextCursor".to_string(), json!(next));
        }
        result.insert(
            "_meta".to_string(),
            json!({
                "browser-bridge/pagination": {
                    "total": page.total,
                    "returned": page.returned,
                    "offset": page.offset,
                    "limit": page.limit,
                    "hasMore": page.has_more,
                    "nextCursor": page.next_cursor
                }
            }),
        );
        Outcome::reply(rpc::result_message(id, Value::Object(result)))
    }

    /// `resources/read`。
    pub(crate) fn resources_read(&self, id: &Value, params: &Value) -> Outcome {
        let now = now_ms();
        let state = self.state();
        match state
            .resources
            .read(params.get("uri").unwrap_or(&Value::Null), now)
        {
            Ok(result) => Outcome::reply(rpc::result_message(id, result)),
            Err(error) => fail(
                id,
                crate::resource_read::json_rpc_code_for(error.code),
                &error.message,
            ),
        }
    }

    /// `resources/subscribe` / `resources/unsubscribe`。
    pub(crate) fn resources_subscription(
        &self,
        id: &Value,
        params: &Value,
        subscribe: bool,
    ) -> Outcome {
        let method = if subscribe {
            "resources/subscribe"
        } else {
            "resources/unsubscribe"
        };
        let uri_value = params.get("uri");
        let Some(uri) = uri_value
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
        else {
            return fail(
                id,
                rpc::code::INVALID_PARAMS,
                &format!("{method} 需要字符串 params.uri"),
            );
        };
        let parsed = match parse_resource_uri(uri) {
            Ok(parsed) => parsed,
            Err(error) => {
                let code = if error.code == "E_BAD_ARG" {
                    rpc::code::INVALID_PARAMS
                } else {
                    rpc::code::RESOURCE_NOT_FOUND
                };
                return fail(id, code, &error.message);
            }
        };
        let base_uri = parsed.base_uri.clone();
        let mut state = self.state();
        let now = now_ms();
        let report = if subscribe {
            state.subscriptions.subscribe(&base_uri)
        } else {
            state.subscriptions.unsubscribe(&base_uri)
        };
        let report = match report {
            Ok(report) => report,
            Err(error) => return fail(id, rpc::code::INVALID_PARAMS, &error.message),
        };
        let current = state.subscriptions.list();
        let subscription_diff =
            crate::subdiff::diff_subscriptions(&state.last_subscriptions, &current);
        state.last_subscriptions = current.clone();
        let health = crate::subdiff::subscription_health(&current, now);
        let mut related: Vec<Value> = Vec::new();
        if subscribe {
            let graph_value = match &state.last_resource_graph {
                Some(graph) => Some(graph.clone()),
                None => {
                    let rows = state.resources.list();
                    Some(graph::build(&rows))
                }
            };
            if let Some(graph_value) = graph_value {
                related = graph::related_uris(&graph_value, &base_uri, 1, None)
                    .into_iter()
                    .take(8)
                    .map(|(uri, _, _, _)| Value::String(uri))
                    .collect();
            }
        }
        let mut meta = match report {
            Value::Object(map) => map,
            _ => Map::new(),
        };
        meta.insert("uri".to_string(), json!(base_uri));
        meta.insert("requestedUri".to_string(), json!(uri));
        let max = meta.get("max").cloned().unwrap_or(Value::Null);
        meta.insert("max".to_string(), max.clone());
        meta.insert("maxSubscriptions".to_string(), max);
        meta.insert("active".to_string(), json!(state.subscriptions.size()));
        meta.insert(
            "notification".to_string(),
            json!(crate::subscriptions::RESOURCE_UPDATED_NOTIFICATION),
        );
        meta.insert("diff".to_string(), subscription_diff);
        meta.insert("health".to_string(), health);
        if !related.is_empty() {
            meta.insert("related".to_string(), Value::Array(related));
        }
        let evicted = meta.get("evicted").cloned().unwrap_or(Value::Null);
        if crate::resources::truthy(Some(&evicted)) {
            meta.insert("evictedUri".to_string(), evicted);
        }
        Outcome::reply(rpc::result_message(
            id,
            json!({"_meta": {"browser-bridge/subscription": Value::Object(meta)}}),
        ))
    }

    /// `prompts/list`。
    pub(crate) fn prompts_list(&self, id: &Value, params: &Value) -> Outcome {
        match prompts::list(params.get("cursor"), params.get("limit")) {
            Ok(result) => Outcome::reply(rpc::result_message(id, result)),
            Err(error) => fail(
                id,
                rpc::code::INVALID_PARAMS,
                &format!("{}: {}", error.code, error.message),
            ),
        }
    }

    /// `prompts/get`。
    pub(crate) fn prompts_get(&self, id: &Value, params: &Value) -> Outcome {
        match prompts::get(params) {
            Ok(result) => Outcome::reply(rpc::result_message(id, result)),
            Err(error) => {
                let code = if error.code == "E_INTERNAL" {
                    rpc::code::INTERNAL_ERROR
                } else {
                    rpc::code::INVALID_PARAMS
                };
                fail(id, code, &error.message)
            }
        }
    }

    /// `completion/complete`。
    pub(crate) fn completion_complete(&self, id: &Value, params: &Value) -> Outcome {
        let state = self.state();
        let catalog = Catalog {
            skill_references: state.resources.skill_references(),
            sessions: state.resources.known_session_ids(),
            har_files: Vec::new(),
        };
        match completion::complete(params, &catalog) {
            Ok(result) => Outcome::reply(rpc::result_message(id, result)),
            Err(CompletionFailure::Completion(error)) => fail(
                id,
                rpc::code::INVALID_PARAMS,
                &format!("{}: {}", error.code, error.message),
            ),
            Err(CompletionFailure::Cursor(error)) => {
                fail(id, rpc::code::INTERNAL_ERROR, &error.message)
            }
        }
    }
}

/// `params.query`：`String(query == null ? '' : query)`（空串 → None）。
fn text_param(params: &Value, name: &str) -> Option<String> {
    match params.get(name) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => {
            if text.trim().is_empty() {
                None
            } else {
                Some(text.trim().to_string())
            }
        }
        Some(value) => {
            let text = crate::resources::js_string_of(value);
            if text.trim().is_empty() {
                None
            } else {
                Some(text)
            }
        }
    }
}

/// `params.kind` / `params.mimeType`：null/空串 → None，其余 `String(value)`。
fn filter_param(params: &Value, name: &str) -> Option<String> {
    match params.get(name) {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.is_empty() => None,
        Some(value) => Some(crate::resources::js_string_of(value)),
    }
}

/// 从三个快照存储派生新鲜度条目（`buildFreshnessEntries`）。
pub(crate) fn freshness_entries(registry: &ResourceRegistry, now: u64) -> Vec<FreshnessEntry> {
    let mut entries = Vec::new();
    for (store, kind) in [
        (&registry.observations, "observation"),
        (&registry.evidence, "evidence"),
        (&registry.journals, "journal"),
    ] {
        for key in store.keys() {
            let Some(entry) = store.get(&key) else {
                continue;
            };
            let uri = resource_uri_for_opt(kind, &key).unwrap_or_default();
            entries.push(freshness::entry_for(
                &uri,
                kind,
                Some(entry.at.as_str()),
                entry.persisted(),
                Some(entry.etag()),
                now,
            ));
        }
    }
    entries
}

fn freshness_report(registry: &ResourceRegistry, now: u64) -> Value {
    let entries = freshness_entries(registry, now);
    freshness::summarize(&entries, now)
}
