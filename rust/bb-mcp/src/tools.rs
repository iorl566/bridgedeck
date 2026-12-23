//! MCP 工具契约：从冻结 JSON（`protocol/mcp-tools.json`）读取 95 个工具。
//!
//! ## 单一契约源（不手写工具表）
//! - [`MCP_TOOLS_JSON`]：`tools/mcp-freeze.mjs` 生成的冻结契约（顺序/名称/描述/`inputSchema`/
//!    协议方法/审批分级），编译期嵌入并原样保留 `inputSchema`（不重新构造 schema）；
//! - [`METHODS_JSON`]：`protocol/methods.json` 的 `effectTable`，用于按 Node `deriveTier` 的
//!    同一口径派生 tier（read / mutate）。
//!
//! 派生规则与 `mcp/tool-policy.mjs` 一致：
//! 1. 冻结的 `policy.tier` 优先（Node 的 `TIER_OVERRIDES` / `LOCAL_TOOL_TIERS`）；
//! 2. 否则按方法的 `effectTable` 派生：全部 `passive_read|read` → read，
//!    任一 `transient_input|browser_mutation|control_plane` → mutate；
//! 3. 都没有 → `None`（不猜）。
//!
//! ## 超时
//! Node 的 `policyFor` 是 `TOOL_TIMEOUTS[name] || TIER_TIMEOUTS[tier]`；单工具超时取
//! `tools/list` 冻结条目里的 `policy.timeoutMs`（不手写工具名表），缺失时回落到 tier 分档。

use std::sync::LazyLock;

use serde_json::{Map, Value};

/// 冻结的工具契约（`tools/mcp-freeze.mjs`，只读）。
pub const MCP_TOOLS_JSON: &str = include_str!("../../../protocol/mcp-tools.json");

/// 协议方法目录（只读；只取其中的 `effectTable`）。
pub const METHODS_JSON: &str = include_str!("../../../protocol/methods.json");

/// 工具风险分级（与 `mcp/tool-policy.mjs` 的 `TIERS` 同值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tier {
    /// 只读：不改变页面/会话。
    Read,
    /// 变更：改页面/会话，可恢复。
    Mutate,
    /// 不可逆：可能关窗口、执行任意 JS、改全局设置、装程序。
    Destructive,
}

impl Tier {
    /// 契约里的字符串形式（`read` / `mutate` / `destructive`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Mutate => "mutate",
            Self::Destructive => "destructive",
        }
    }

    /// 解析冻结契约里的 tier 字符串（未知值返回 `None`，不猜）。
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "read" => Some(Self::Read),
            "mutate" => Some(Self::Mutate),
            "destructive" => Some(Self::Destructive),
            _ => None,
        }
    }

    /// 分档超时（毫秒，与 `TIER_TIMEOUTS` 一致）。
    pub fn timeout_ms(self) -> u64 {
        match self {
            Self::Read => 60_000,
            Self::Mutate => 120_000,
            Self::Destructive => 300_000,
        }
    }

    /// 是否 destructive（决定是否默认需要审批）。
    pub fn is_destructive(self) -> bool {
        self == Self::Destructive
    }
}

/// 一个 MCP 工具的冻结定义。
#[derive(Debug, Clone)]
pub struct Tool {
    /// 冻结顺序（0..95，`tools/list` 必须按它输出）。
    pub index: usize,
    /// 工具名（对外契约）。
    pub name: String,
    /// 映射的协议方法（可能为空 = 本地工具；顺序照抄冻结契约）。
    pub methods: Vec<String>,
    /// 工具描述（对外契约，逐字保留）。
    pub description: String,
    /// 入参 JSON Schema（对外契约，原样回填）。
    pub input_schema: Value,
    /// 冻结契约里的 `policy.tier`（没有则为 None）。
    pub policy_tier: Option<Tier>,
    /// 是否 `approvalAlways`（与 Node `APPROVAL_ALWAYS` 一致，当前只有 browser_update）。
    pub approval_always: bool,
    /// 由 `effectTable` 派生的 tier（与 Node `policyFor` 同口径）。
    pub tier: Option<Tier>,
    /// 单工具超时（毫秒）：优先取 `tools/list` 条目里冻结的 `policy.timeoutMs`
    /// （Node `TOOL_TIMEOUTS` 派生结果），缺失时回落到 tier 分档。
    pub per_tool_timeout_ms: u64,
}

impl Tool {
    /// `_meta["browser-bridge/tier"]` 的取值（tier 未知时回 `null`）。
    pub fn tier_json(&self) -> Value {
        self.tier
            .map_or(Value::Null, |tier| Value::from(tier.as_str()))
    }

    /// 工具超时（毫秒）：冻结的单工具值优先，tier 未知且无单工具值时回 read 档。
    pub fn timeout_ms(&self) -> u64 {
        if self.per_tool_timeout_ms > 0 {
            self.per_tool_timeout_ms
        } else {
            self.tier.map_or(60_000, Tier::timeout_ms)
        }
    }

    /// 是否需要人工审批（与 Node `policy.approvalRequired` 一致）。
    pub fn approval_required(&self) -> bool {
        self.approval_always || self.tier.map(Tier::is_destructive).unwrap_or(false)
    }

    /// 第一个协议方法（阶段 2 的透传入口）；本地工具为 `None`。
    pub fn primary_method(&self) -> Option<&str> {
        self.methods.first().map(String::as_str)
    }
}

/// 冻结契约 + 方法效果表。
#[derive(Debug)]
pub struct Contract {
    /// 契约 schema 名（`bridge.mcp-tools/1`）。
    pub schema: String,
    /// 冻结时的 schemaHash（对 name/description/inputSchema 的 sha256）。
    pub schema_hash: String,
    /// 工具（按冻结顺序）。
    pub tools: Vec<Tool>,
    /// `tools/list` 的**真实条目**（原样来自 Node 实测输出，含 title/annotations/_meta.policy）。
    ///
    /// 为什么不自己拼装：这些附加字段由 `mcp/server.mjs` 现场派生，重新拼装等于把 Node 的逻辑
    /// 再实现一遍，Node 一改就会静默漂移。冻结真实输出才是单一源。
    pub list_entries: Vec<Value>,
    /// `tools/list` 列表级 `_meta`（Node 有时才给）。
    pub list_meta: Option<Value>,
    effects: Map<String, Value>,
}

impl Contract {
    /// 解析冻结 JSON（独立出来便于单测与漂移诊断，不触碰文件系统）。
    pub fn parse(tools_json: &str, methods_json: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(tools_json).map_err(|err| format!("mcp-tools.json: {err}"))?;
        let methods: Value =
            serde_json::from_str(methods_json).map_err(|err| format!("methods.json: {err}"))?;
        let schema = root
            .get("schema")
            .and_then(Value::as_str)
            .ok_or("mcp-tools.json 缺少 schema 字段")?
            .to_string();
        let schema_hash = root
            .get("schemaHash")
            .and_then(Value::as_str)
            .ok_or("mcp-tools.json 缺少 schemaHash 字段")?
            .to_string();
        let effects = methods
            .get("effectTable")
            .and_then(Value::as_object)
            .ok_or("methods.json 缺少 effectTable 对象")?
            .clone();
        let rows = root
            .get("tools")
            .and_then(Value::as_array)
            .ok_or("mcp-tools.json 缺少 tools 数组")?;
        let mut tools = Vec::with_capacity(rows.len());
        for row in rows {
            tools.push(parse_tool(row, &effects)?);
        }
        let list_entries = root
            .get("listEntries")
            .and_then(Value::as_array)
            .ok_or(
                "mcp-tools.json 缺少 listEntries 数组（需要重新运行 node tools/mcp-freeze.mjs）",
            )?
            .clone();
        let list_meta = root
            .get("listMeta")
            .cloned()
            .filter(|value| !value.is_null());
        // 单工具超时以 `tools/list` 冻结条目里的 `policy.timeoutMs` 为准（Node 同一来源）。
        for tool in &mut tools {
            if let Some(entry) = list_entries
                .iter()
                .find(|entry| entry.get("name").and_then(Value::as_str) == Some(tool.name.as_str()))
            {
                if let Some(timeout) = entry
                    .get("_meta")
                    .and_then(|meta| meta.get("browser-bridge/policy"))
                    .and_then(|policy| policy.get("timeoutMs"))
                    .and_then(Value::as_u64)
                {
                    tool.per_tool_timeout_ms = timeout;
                }
            }
        }
        Ok(Self {
            schema,
            schema_hash,
            tools,
            list_entries,
            list_meta,
            effects,
        })
    }

    /// 按名称查工具（95 条线性查找足够快，且不需要额外索引）。
    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    /// 按名称查 `tools/list` 冻结条目（含 `_meta["browser-bridge/policy"]`）。
    pub fn list_entry(&self, name: &str) -> Option<&Value> {
        self.list_entries
            .iter()
            .find(|entry| entry.get("name").and_then(Value::as_str) == Some(name))
    }

    /// 方法 → 协议效果（`passive_read` 等；未登记为 `None`）。
    pub fn effect_of(&self, method: &str) -> Option<&str> {
        self.effects.get(method).and_then(Value::as_str)
    }
}

fn parse_tool(row: &Value, effects: &Map<String, Value>) -> Result<Tool, String> {
    let name = row
        .get("name")
        .and_then(Value::as_str)
        .ok_or("tools[] 里有一项缺少字符串 name")?
        .to_string();
    let index = row
        .get("index")
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("工具 {name} 缺少整数 index"))? as usize;
    let methods = match row.get("method") {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| {
                item.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("工具 {name} 的 method 数组里有非字符串"))
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(Value::Null) | None => Vec::new(),
        Some(_) => return Err(format!("工具 {name} 的 method 既不是数组也不是 null")),
    };
    let description = row
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let input_schema = row
        .get("inputSchema")
        .cloned()
        .ok_or_else(|| format!("工具 {name} 缺少 inputSchema"))?;
    let policy_tier = row
        .get("policy")
        .and_then(|policy| policy.get("tier"))
        .and_then(Value::as_str)
        .and_then(Tier::parse);
    let approval_always = row
        .get("approvalAlways")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let tier = derive_tier(&methods, effects, policy_tier);
    Ok(Tool {
        index,
        name,
        methods,
        description,
        input_schema,
        policy_tier,
        approval_always,
        tier,
        per_tool_timeout_ms: 0,
    })
}

/// tier 派生：冻结 `policy.tier` 优先，否则按方法效果（与 Node `deriveTier` 同口径）。
fn derive_tier(
    methods: &[String],
    effects: &Map<String, Value>,
    policy_tier: Option<Tier>,
) -> Option<Tier> {
    if let Some(tier) = policy_tier {
        return Some(tier);
    }
    if methods.is_empty() {
        return None;
    }
    let mut saw_effect = false;
    let mut all_read = true;
    let mut any_mutate = false;
    for method in methods {
        let Some(effect) = effects.get(method).and_then(Value::as_str) else {
            continue;
        };
        saw_effect = true;
        match effect {
            "passive_read" | "read" => {}
            "transient_input" | "browser_mutation" | "control_plane" => {
                all_read = false;
                any_mutate = true;
            }
            _ => all_read = false,
        }
    }
    if saw_effect && all_read {
        Some(Tier::Read)
    } else if any_mutate {
        Some(Tier::Mutate)
    } else {
        None
    }
}

/// 进程级单例：嵌入契约只在第一次使用时解析一次。
pub fn contract() -> &'static Contract {
    static CONTRACT: LazyLock<Contract> = LazyLock::new(|| {
        Contract::parse(MCP_TOOLS_JSON, METHODS_JSON)
            .unwrap_or_else(|err| panic!("冻结的 MCP 契约损坏：{err}"))
    });
    &CONTRACT
}

#[cfg(test)]
#[path = "tools_tests.rs"]
mod tests;
