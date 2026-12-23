//! 错误分类规则（与 `mcp/error-map.mjs` 的 `CATEGORY_RULES` 一一对应，顺序敏感）。
//!
//! Node 用正则表达"错误族"；这里用显式的三种匹配方式表达同一语义：
//! `Prefix`（`^前缀`）、`Exact`（`^精确$`）、`Contains`（裸 token，任意位置命中）。
//! 规则表的顺序即优先级：**第一条命中即用**。
//!
//! 文件内同时定义错误大类常量（与 `ERROR_CATEGORIES` 同值）；`error` 模块把它们
//! 以 `category::*` 的名字对外导出。

/// 参数/用法类。
pub const VALIDATION: &str = "validation";
/// 会话/队列/租约类。
pub const SESSION: &str = "session";
/// 连接/daemon 类。
pub const TRANSPORT: &str = "transport";
/// 取消类。
pub const CANCELLATION: &str = "cancellation";
/// 超时类。
pub const TIMEOUT: &str = "timeout";
/// 资源存在性/新鲜度类。
pub const RESOURCE: &str = "resource";
/// 审批闸门类。
pub const APPROVAL: &str = "approval";
/// 协议/能力类。
pub const PROTOCOL: &str = "protocol";
/// 意图账本类。
pub const LEDGER: &str = "ledger";
/// 内部错误。
pub const INTERNAL: &str = "internal";
/// 未知（未登记的错误码）。
pub const UNKNOWN: &str = "unknown";

/// 分类规则条数（`CATEGORY_RULES.length`，initialize 的 error-map 快照用）。
pub const CATEGORY_RULES_COUNT: usize = 10;

/// 一条分类规则里的匹配方式。
enum Pattern {
    /// `^前缀`。
    Prefix(&'static str),
    /// `^精确$`。
    Exact(&'static str),
    /// 裸 token（如 `/TIMEOUT/`，出现在任意位置即命中）。
    Contains(&'static str),
}

/// 10 条分类规则（**顺序敏感**：第一条命中即用）。
const CATEGORY_RULES: [(&[Pattern], &str); 10] = [
    (
        &[
            Pattern::Prefix("E_ARG"),
            Pattern::Prefix("E_TOKEN"),
            Pattern::Prefix("E_EVAL_DOM_ARGS"),
            Pattern::Prefix("E_UNKNOWN_FLAG"),
            Pattern::Prefix("E_BAD_SUBCOMMAND"),
        ],
        VALIDATION,
    ),
    (&[Pattern::Exact("E_HUMAN_GATE")], APPROVAL),
    (
        &[
            Pattern::Prefix("E_CANCEL"),
            Pattern::Exact("E_REQUEST_CANCELLED"),
            Pattern::Exact("E_INPUT_BUSY"),
        ],
        CANCELLATION,
    ),
    (
        &[
            Pattern::Contains("TIMEOUT"),
            Pattern::Prefix("E_DEADLINE"),
            Pattern::Exact("E_START_PENDING"),
            Pattern::Exact("E_START_NOT_READY"),
        ],
        TIMEOUT,
    ),
    (
        &[
            Pattern::Prefix("E_DAEMON"),
            Pattern::Prefix("E_CONNECT"),
            Pattern::Prefix("E_DISCONNECTED"),
            Pattern::Prefix("E_WS_"),
            Pattern::Exact("E_RPC"),
            Pattern::Exact("E_ENV"),
        ],
        TRANSPORT,
    ),
    (
        &[
            Pattern::Prefix("E_SESSION"),
            Pattern::Prefix("E_NO_SESSION"),
            Pattern::Prefix("E_QUEUE_FULL"),
            Pattern::Prefix("E_RATE_LIMITED"),
            Pattern::Prefix("E_TAB_LEASE"),
            Pattern::Exact("E_NO_TAB"),
            Pattern::Exact("E_NO_BROWSER"),
            Pattern::Exact("E_BROWSER_AMBIGUOUS"),
        ],
        SESSION,
    ),
    (&[Pattern::Prefix("E_LEDGER")], LEDGER),
    (
        &[
            Pattern::Prefix("E_NOT_FOUND"),
            Pattern::Prefix("E_STALE_REF"),
            Pattern::Prefix("E_CURSOR_STALE"),
            Pattern::Prefix("E_OBSERVATION_STALE"),
            Pattern::Prefix("E_OBSERVATION_CHANGED"),
            Pattern::Prefix("E_TARGET_DETACHED"),
            Pattern::Prefix("E_SNAPSHOT_CORRUPT"),
            Pattern::Prefix("E_SNAPSHOT_DISABLED"),
            Pattern::Prefix("E_SNAPSHOT_WRITE"),
            Pattern::Prefix("E_CAPTURE_"),
        ],
        RESOURCE,
    ),
    (
        &[
            Pattern::Prefix("E_PROTOCOL"),
            Pattern::Prefix("E_UNSUPPORTED"),
            Pattern::Prefix("E_UNKNOWN_METHOD"),
            Pattern::Prefix("E_DEPENDS_FAILED"),
            Pattern::Prefix("E_EXPECT_FAILED"),
            Pattern::Prefix("E_CONTEXT_"),
            Pattern::Prefix("E_COOPERATION_"),
            Pattern::Prefix("E_OPTION_"),
        ],
        PROTOCOL,
    ),
    (
        &[
            Pattern::Prefix("E_INTERNAL"),
            Pattern::Prefix("E_UNEXPECTED"),
            Pattern::Prefix("E_CONFIG"),
            Pattern::Prefix("E_STATE"),
        ],
        INTERNAL,
    ),
];

/// 按 `CATEGORY_RULES` 顺序匹配错误大类（都不命中 → `None`）。
pub(crate) fn category_of(code: &str) -> Option<&'static str> {
    for (patterns, category) in CATEGORY_RULES {
        for pattern in patterns {
            let hit = match pattern {
                Pattern::Prefix(prefix) => code.starts_with(prefix),
                Pattern::Exact(exact) => code == *exact,
                Pattern::Contains(token) => code.contains(token),
            };
            if hit {
                return Some(category);
            }
        }
    }
    None
}
