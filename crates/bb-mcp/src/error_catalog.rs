//! 错误目录：冻结的 `protocol/errors.json`（错误码清单 / 别名 / 恢复建议）。
//!
//! 对齐 `lib/error-codes.mjs` 的 `resolveErrorCode()` + `recoveryHint()`：
//! - 已知码原样返回；外线别名（如 `user_aborted`）解析成 canonical 码；
//! - 恢复建议查表，未登记 → `retry=no`、无 hint（不猜）。
//!
//! 数据来自冻结的协议文件（编译期嵌入），因此 Rust 侧不手写错误码表。

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use serde_json::Value;

/// 冻结的错误目录（`protocol/errors.json`，只读）。
pub const ERRORS_JSON: &str = include_str!("../../../protocol/errors.json");

/// 恢复建议（与 `recoveryHint()` 的返回同义）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recovery {
    /// `no` / `transient` / `after-action` / `after-fix`。
    pub retry: String,
    /// 下一步提示（可能为空）。
    pub hint: String,
}

impl Default for Recovery {
    fn default() -> Self {
        Self {
            retry: "no".to_string(),
            hint: String::new(),
        }
    }
}

struct Catalog {
    codes: HashSet<String>,
    aliases: HashMap<String, String>,
    recovery: HashMap<String, Recovery>,
}

impl Catalog {
    fn parse(text: &str) -> Result<Self, String> {
        let root: Value =
            serde_json::from_str(text).map_err(|err| format!("errors.json: {err}"))?;
        let codes = root
            .get("codes")
            .and_then(Value::as_array)
            .ok_or("errors.json 缺少 codes 数组")?
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let aliases = root
            .get("aliases")
            .and_then(Value::as_object)
            .ok_or("errors.json 缺少 aliases 对象")?
            .iter()
            .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
            .collect();
        let recovery = root
            .get("recovery")
            .and_then(Value::as_object)
            .ok_or("errors.json 缺少 recovery 对象")?
            .iter()
            .map(|(code, entry)| {
                let value = Recovery {
                    retry: entry
                        .get("retry")
                        .and_then(Value::as_str)
                        .unwrap_or("no")
                        .to_string(),
                    hint: entry
                        .get("hint")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                };
                (code.clone(), value)
            })
            .collect();
        Ok(Self {
            codes,
            aliases,
            recovery,
        })
    }

    /// 解析错误码别名（与 `resolveErrorCode` 一致）。
    fn resolve<'a>(&'a self, code: &'a str) -> Option<&'a str> {
        if self.codes.contains(code) {
            return Some(code);
        }
        self.aliases
            .get(code)
            .filter(|alias| self.codes.contains(alias.as_str()))
            .map(String::as_str)
    }

    fn hint(&self, code: &str) -> Recovery {
        self.resolve(code)
            .and_then(|resolved| self.recovery.get(resolved))
            .cloned()
            .unwrap_or_default()
    }
}

fn catalog() -> &'static Catalog {
    static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
        Catalog::parse(ERRORS_JSON).unwrap_or_else(|err| panic!("冻结的错误目录损坏：{err}"))
    });
    &CATALOG
}

/// 按错误码取恢复建议（未登记 → `retry=no`、无 hint，与 Node 一致）。
pub fn recovery_hint(code: &str) -> Recovery {
    catalog().hint(code.trim())
}
