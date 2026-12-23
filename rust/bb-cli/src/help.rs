//! 帮助文本：`help-data.json` 由 `rust/tools/gen-help-data.mjs` 从当前 CLI 捕获（主帮助 + 各主题），
//! 保证 `bridge --help` / `bridge <cmd> --help` / `bridge help <topic>` 与产品输出逐字节一致。

use std::collections::HashMap;
use std::sync::LazyLock;

const HELP_JSON: &str = include_str!("help-data.json");

struct HelpData {
    main: usize,
    texts: Vec<String>,
    commands: HashMap<String, usize>,
    topics: HashMap<String, usize>,
    methods: HashMap<String, usize>,
}

static DATA: LazyLock<HelpData> = LazyLock::new(|| {
    let root: serde_json::Value = serde_json::from_str(HELP_JSON)
        .unwrap_or_else(|error| panic!("help-data.json 损坏：{error}"));
    let texts = root
        .get("texts")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let read_map = |key: &str| -> HashMap<String, usize> {
        root.get(key)
            .and_then(serde_json::Value::as_object)
            .map(|object| {
                object
                    .iter()
                    .filter_map(|(name, index)| {
                        index.as_u64().map(|value| (name.clone(), value as usize))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    HelpData {
        main: root
            .get("main")
            .and_then(serde_json::Value::as_u64)
            .map_or(0, |value| value as usize),
        texts,
        commands: read_map("commands"),
        topics: read_map("topics"),
        methods: read_map("methods"),
    }
});

fn text_at(index: usize) -> &'static str {
    DATA.texts
        .get(index)
        .map(String::as_str)
        .unwrap_or_else(|| DATA.texts.first().map(String::as_str).unwrap_or(""))
}

/// 主帮助（`bridge --help` / 无参数）。
pub fn main() -> &'static str {
    text_at(DATA.main)
}

/// 是否存在对应帮助（命令/主题/方法）；供 `help <unknown>` 返回退出码 2。
pub fn knows_tokens(tokens: &[String]) -> bool {
    if tokens.len() == 1 && DATA.methods.contains_key(&tokens[0]) {
        return true;
    }
    for end in (1..=tokens.len()).rev() {
        let key = tokens[..end].join(" ");
        if DATA.commands.contains_key(&key) || DATA.topics.contains_key(&key) {
            return true;
        }
    }
    false
}

/// `bridge help <method>`：按协议方法名查参数帮助；其余 token 走命令/主题帮助。
pub fn for_help_tokens(tokens: &[String]) -> &'static str {
    if tokens.len() == 1 {
        if let Some(index) = DATA.methods.get(&tokens[0]) {
            return text_at(*index);
        }
    }
    for_command_tokens(tokens)
}

/// 按命令/主题 token 查帮助：先按最长命令前缀匹配，再按主题匹配，最后回落到主帮助。
pub fn for_command_tokens(tokens: &[String]) -> &'static str {
    if tokens.is_empty() {
        return main();
    }
    for end in (1..=tokens.len()).rev() {
        let key = tokens[..end].join(" ");
        if let Some(index) = DATA.commands.get(&key) {
            return text_at(*index);
        }
        if let Some(index) = DATA.topics.get(&key) {
            return text_at(*index);
        }
    }
    main()
}
