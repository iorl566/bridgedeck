//! 协议方法目录：区分「未知方法」与「已知但本切片未实现」。
//!
//! ## 为什么要区分
//! Node daemon 的路由策略是：
//! - 目录里**没有**的方法 → HTTP 404 `E_UNKNOWN_METHOD`（调用方写错了）；
//! - 目录里有、但当前构建/扩展不支持 → HTTP 200 业务错误（`E_NO_BROWSER` / `E_UNSUPPORTED_CAPABILITY`）。
//!
//! Rust 影子 daemon 第一版把所有非实现方法都报成 `E_UNSUPPORTED_CAPABILITY`，看起来"更诚实"，
//! 实际是**语义错误**：客户端无法区分"我拼错了方法名"和"这个构建还没做完"，
//! 重试/告警策略会跟着做错。这里直接读 `protocol/methods.json` 的方法清单来判定，
//! 不手写方法表（与 bb-mcp / bb-cli 同一纪律）。
//!
//! 注意：目录来自 阶段 0 冻结的契约，因此新增协议方法后这里自动跟上，不需要改 Rust 代码。

use std::collections::HashSet;
use std::sync::LazyLock;

/// 方法参数 schema（`tools/schema-freeze.mjs` 生成，只读）：用于转发前的必填校验。
pub const SCHEMAS_JSON: &str = include_str!("../../../protocol/schemas.json");

/// 方法的必填参数（来自冻结的 `protocol/schemas.json`；无 schema 的方法返回空）。
pub fn required(method: &str) -> &'static [String] {
    static TABLE: LazyLock<std::collections::HashMap<String, Vec<String>>> = LazyLock::new(|| {
        let root: serde_json::Value = serde_json::from_str(SCHEMAS_JSON)
            .unwrap_or_else(|err| panic!("冻结的方法 schema 损坏：{err}"));
        let mut map = std::collections::HashMap::new();
        if let Some(methods) = root.get("methods").and_then(serde_json::Value::as_object) {
            for (name, entry) in methods {
                let required = entry
                    .get("required")
                    .and_then(serde_json::Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                map.insert(name.clone(), required);
            }
        }
        map
    });
    TABLE.get(method).map(Vec::as_slice).unwrap_or(&[])
}

/// 协议方法目录（`tools/protocol-freeze.mjs` 生成，只读）。
pub const METHODS_JSON: &str = include_str!("../../../protocol/methods.json");

fn names() -> &'static HashSet<String> {
    static NAMES: LazyLock<HashSet<String>> = LazyLock::new(|| {
        let root: serde_json::Value = serde_json::from_str(METHODS_JSON)
            .unwrap_or_else(|err| panic!("冻结的协议方法目录损坏：{err}"));
        root.get("methodNames")
            .and_then(serde_json::Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    });
    &NAMES
}

/// 方法是否存在于协议目录中。
pub fn contains(method: &str) -> bool {
    names().contains(method)
}

/// 方法的归属与必填参数（来自冻结的 `protocol/methods.json`）。
#[derive(Debug, Clone)]
pub struct MethodMeta {
    /// `local` / `session` / `instance`（Node `methods[].owner`）。
    pub owner: String,
    /// 副作用分级（`passive_read` / `browser_mutation` / `transient_input` / `control_plane`）。
    pub effect: String,
    /// `schema.required`（缺省为空）。
    pub required: Vec<String>,
}

/// 方法的副作用分级（来自冻结目录；未知方法返回空串）。
pub fn effect(method: &str) -> &'static str {
    meta(method).map(|meta| meta.effect.as_str()).unwrap_or("")
}

/// 查一个方法的元数据；不存在返回 `None`。
pub fn meta(method: &str) -> Option<&'static MethodMeta> {
    static META: LazyLock<std::collections::HashMap<String, MethodMeta>> = LazyLock::new(|| {
        let root: serde_json::Value = serde_json::from_str(METHODS_JSON)
            .unwrap_or_else(|err| panic!("冻结的协议方法目录损坏：{err}"));
        let mut map = std::collections::HashMap::new();
        if let Some(items) = root.get("methods").and_then(serde_json::Value::as_array) {
            for item in items {
                let Some(name) = item.get("name").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                let owner = item
                    .get("owner")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("session")
                    .to_string();
                let effect = item
                    .get("effect")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let required = item
                    .get("schema")
                    .and_then(|schema| schema.get("required"))
                    .and_then(serde_json::Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                map.insert(
                    name.to_string(),
                    MethodMeta {
                        owner,
                        effect,
                        required,
                    },
                );
            }
        }
        map
    });
    META.get(method)
}

/// 目录里的方法数量（自检用；应等于冻结的 `protocol/methods.json` 的 `methodNames` 数量）。
pub fn len() -> usize {
    names().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_matches_frozen_contract_size() {
        let root: serde_json::Value =
            serde_json::from_str(METHODS_JSON).expect("冻结的协议方法目录损坏");
        let expected = root
            .get("methodNames")
            .and_then(serde_json::Value::as_array)
            .map_or(0, Vec::len);
        assert_eq!(
            len(),
            expected,
            "协议目录应包含 {expected} 个方法（与 protocol/methods.json 一致）"
        );
    }

    #[test]
    fn known_methods_are_recognised() {
        for method in ["status", "session.list", "navigate", "click", "observe"] {
            assert!(contains(method), "{method} 应在协议目录中");
        }
    }

    #[test]
    fn made_up_methods_are_rejected() {
        assert!(!contains("no.such.method"));
        assert!(!contains(""));
        assert!(!contains("STATUS"));
    }
}
