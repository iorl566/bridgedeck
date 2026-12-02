//! 目标解析：位置参数 / `--ref` / `--selector` / `--text` / `--stable-ref`。
//!
//! 逐字对齐 Node `cli/main.mjs` 的 `resolveTarget` / `targetOf`：
//! - 四个显式目标选项**只能给一个**，否则报同一条中文错误；
//! - 优先级（Node 的判定顺序）：`--stable-ref` → `--text` → `--ref` → `--selector`；
//! - 位置参数以 `@` 开头视为 ref，否则视为 selector；
//! - `required=true` 时缺目标报「缺少参数 <ref|selector> 或 --text」。

use serde_json::{Map, Value};

use crate::args::{ArgError, FlagMap};

/// 一个页面目标（映射到 RPC 参数里的 ref/selector/text/stableRef）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `--ref @e1` 或位置参数 `@e1`。
    Ref(String),
    /// `--selector "#id"` 或位置参数 `#id`。
    Selector(String),
    /// `--text "登录"`（按可见文本定位）。
    Text(String),
    /// `--stable-ref <id>`（稳定引用）。
    StableRef(String),
}

impl Target {
    /// RPC 参数键名（与 Node `{ ref }` / `{ selector }` / `{ text }` / `{ stableRef }` 一致）。
    pub fn key(&self) -> &'static str {
        match self {
            Self::Ref(_) => "ref",
            Self::Selector(_) => "selector",
            Self::Text(_) => "text",
            Self::StableRef(_) => "stableRef",
        }
    }

    /// 目标文本。
    pub fn value(&self) -> &str {
        match self {
            Self::Ref(text) | Self::Selector(text) | Self::Text(text) | Self::StableRef(text) => {
                text
            }
        }
    }

    /// 把目标写进 RPC 参数。
    pub fn insert_into(&self, params: &mut Map<String, Value>) {
        params.insert(
            self.key().to_string(),
            Value::String(self.value().to_string()),
        );
    }
}

/// 位置参数/裸值 → 目标（`@` 开头是 ref，否则 selector，与 Node `targetOf` 一致）。
pub fn target_of(value: &str) -> Target {
    if value.starts_with('@') {
        Target::Ref(value.to_string())
    } else {
        Target::Selector(value.to_string())
    }
}

/// 解析目标；`required=false` 且没给目标时返回 `Ok(None)`。
///
/// `positionals` 是**子命令之后**的位置参数（因此 index 0 就是 `<ref|selector>`）。
pub fn resolve_target(
    flags: &FlagMap,
    positionals: &[String],
    index: usize,
    required: bool,
) -> Result<Option<Target>, ArgError> {
    let has_ref = flags.is_set("ref");
    let has_selector = flags.is_set("selector");
    let has_text = flags.is_set("text");
    let has_stable_ref = flags.is_set("stable-ref");
    let count = [has_ref, has_selector, has_text, has_stable_ref]
        .iter()
        .filter(|present| **present)
        .count();
    if count > 1 {
        return Err(ArgError::new(
            "--ref、--selector、--text、--stable-ref 只能给一个",
        ));
    }
    if has_stable_ref {
        return Ok(Some(Target::StableRef(
            flags.text("stable-ref").unwrap_or_default().to_string(),
        )));
    }
    if has_text {
        return Ok(Some(Target::Text(
            flags.text("text").unwrap_or_default().to_string(),
        )));
    }
    if has_ref {
        return Ok(Some(Target::Ref(
            flags.text("ref").unwrap_or_default().to_string(),
        )));
    }
    if has_selector {
        return Ok(Some(Target::Selector(
            flags.text("selector").unwrap_or_default().to_string(),
        )));
    }
    match positionals.get(index) {
        None => {
            if required {
                Err(ArgError::new("缺少参数 <ref|selector> 或 --text"))
            } else {
                Ok(None)
            }
        }
        Some(value) if value.is_empty() => {
            if required {
                Err(ArgError::new("缺少参数 <ref|selector> 或 --text"))
            } else {
                Ok(None)
            }
        }
        Some(value) => Ok(Some(target_of(value))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args::parse;

    fn parse_argv(items: &[&str]) -> crate::args::Args {
        parse(
            &items
                .iter()
                .map(|item| (*item).to_string())
                .collect::<Vec<_>>(),
        )
        .expect("测试参数应能解析")
    }

    #[test]
    fn positional_at_ref_and_bare_selector() {
        let args = parse_argv(&["read", "@e12"]);
        let target = resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("合法")
            .expect("有目标");
        assert_eq!(target, Target::Ref("@e12".to_string()));
        assert_eq!(target.key(), "ref");

        let args = parse_argv(&["read", "#login"]);
        let target = resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("合法")
            .expect("有目标");
        assert_eq!(target, Target::Selector("#login".to_string()));
        assert_eq!(target.key(), "selector");
    }

    #[test]
    fn explicit_flags_follow_node_priority() {
        let args = parse_argv(&["read", "--stable-ref", "sr-1"]);
        let target = resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("合法")
            .expect("有目标");
        assert_eq!(target, Target::StableRef("sr-1".to_string()));

        let args = parse_argv(&["read", "--text", "登录"]);
        let target = resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("合法")
            .expect("有目标");
        assert_eq!(target, Target::Text("登录".to_string()));

        let args = parse_argv(&["read", "--ref", "@e1"]);
        let target = resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("合法")
            .expect("有目标");
        assert_eq!(target, Target::Ref("@e1".to_string()));
    }

    #[test]
    fn mutual_exclusion_is_usage_error() {
        let args = parse_argv(&["read", "--ref", "@e1", "--selector", "#a"]);
        let error =
            resolve_target(&args.flags, args.command_args(), 0, true).expect_err("互斥应报错");
        assert_eq!(error.code, crate::args::E_ARG_USAGE);
        assert_eq!(
            error.message,
            "--ref、--selector、--text、--stable-ref 只能给一个"
        );
    }

    #[test]
    fn required_missing_target_is_usage_error() {
        let args = parse_argv(&["read"]);
        let error =
            resolve_target(&args.flags, args.command_args(), 0, true).expect_err("缺目标应报错");
        assert_eq!(error.message, "缺少参数 <ref|selector> 或 --text");
        assert!(resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("非必填")
            .is_none());
    }

    #[test]
    fn empty_positional_counts_as_missing() {
        let args = parse_argv(&["read", ""]);
        assert!(resolve_target(&args.flags, args.command_args(), 0, false)
            .expect("非必填")
            .is_none());
    }

    #[test]
    fn target_of_only_treats_at_prefix_as_ref() {
        assert_eq!(target_of("@e1"), Target::Ref("@e1".to_string()));
        assert_eq!(target_of("e1"), Target::Selector("e1".to_string()));
    }
}
