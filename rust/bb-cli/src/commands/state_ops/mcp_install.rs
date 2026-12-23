//! `mcp-install`：把 BridgeDeck MCP server 写进各 MCP 客户端的配置文件。
//!
//! 单文件发布时 MCP server 是 `bridge.exe mcp`；旧多文件布局仍写成同目录 `bb-mcp(.exe)`。
//! 写进配置的命令由当前可执行文件决定（[`McpCommand`]），因此迁移后再次运行 `mcp-install`
//! 会把指向旧 `bb-mcp` / `node cli/bridge.mjs` 的条目改写为 `bridge.exe mcp`（状态 `updated`）。
//!
//! 客户端格式（与产品既有配置形状一致）：
//! - **JSON**：`mcpServers` / `servers` / `mcp.servers` / `mcp` / `amp.mcpServers`；
//!   条目形状（vscode `type:stdio`、opencode/kilo `type:local`、copilot `tools:["*"]`）；
//! - **TOML**（codex/grok）：`[mcp_servers.browser-bridge]` 块；
//! - **YAML**（goose/hermes）：`extensions` / `mcp_servers` 下插入 `browser-bridge`；
//! - **DSH**：`~/.dsh/cordis.patch.yml` 的 `@deepseek-ai/dsh-mcp-client` patch 行。
//!
//! 状态语义：`installed`（新写入）/`already`（已一致）/`updated`（旧多文件条目已改写）/
//! `conflict`（不一致，不覆盖，退出码 1）/`skipped`（未检测到客户端或无写权限）/`error`（配置损坏）。
//! `--dry-run` 只报告将要发生的状态变化，不写文件；`installed`/`updated` 行带 `preview`。

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::args::{ArgError, Args};
use crate::output;

const SERVER_NAME: &str = "browser-bridge";

/// JSON 客户端：(名字, 路径段, 根, 键路径)。
const JSON_CLIENTS: &[(&str, &[&str], &str, &str)] = &[
    ("claude", &[".claude.json"], "home", "mcpServers"),
    (
        "claude-desktop",
        &["Claude", "claude_desktop_config.json"],
        "appdata",
        "mcpServers",
    ),
    ("cursor", &[".cursor", "mcp.json"], "home", "mcpServers"),
    (
        "opencode",
        &[".config", "opencode", "opencode.json"],
        "home",
        "mcp.servers",
    ),
    (
        "vscode",
        &["Code", "User", "mcp.json"],
        "appdata",
        "servers",
    ),
    (
        "windsurf",
        &[".codeium", "windsurf", "mcp_config.json"],
        "home",
        "mcpServers",
    ),
    ("kilo", &[".config", "kilo", "kilo.json"], "home", "mcp"),
    (
        "amp",
        &[".config", "amp", "settings.json"],
        "home",
        "amp.mcpServers",
    ),
    (
        "copilot",
        &[".copilot", "mcp-config.json"],
        "home",
        "mcpServers",
    ),
    (
        "kiro",
        &[".kiro", "settings", "mcp.json"],
        "home",
        "mcpServers",
    ),
    ("qwen", &[".qwen", "settings.json"], "home", "mcpServers"),
    (
        "codebuddy",
        &[".codebuddy", ".mcp.json"],
        "home",
        "mcpServers",
    ),
    (
        "cortex",
        &[".snowflake", "cortex", "mcp.json"],
        "home",
        "mcpServers",
    ),
    ("pi", &[".pi", "agent", "mcp.json"], "home", "mcpServers"),
    ("qoder", &[".qoder", "settings.json"], "home", "mcpServers"),
    ("warp", &[".warp", ".mcp.json"], "home", "mcpServers"),
    (
        "junie",
        &[".junie", "mcp", "mcp.json"],
        "home",
        "mcpServers",
    ),
    ("kimi", &[".kimi", "mcp.json"], "home", "mcpServers"),
    (
        "lm-studio",
        &[".lmstudio", "mcp.json"],
        "home",
        "mcpServers",
    ),
    (
        "trae",
        &["Trae", "User", "mcp.json"],
        "appdata",
        "mcpServers",
    ),
    (
        "trae-cn",
        &["Trae CN", "User", "mcp.json"],
        "appdata",
        "mcpServers",
    ),
    (
        "vscode-insiders",
        &["Code - Insiders", "User", "mcp.json"],
        "appdata",
        "servers",
    ),
    (
        "cline",
        &[
            "Code",
            "User",
            "globalStorage",
            "saoudrizwan.claude-dev",
            "settings",
            "cline_mcp_settings.json",
        ],
        "appdata",
        "mcpServers",
    ),
    (
        "roo-cline",
        &[
            "Code",
            "User",
            "globalStorage",
            "rooveterinaryinc.roo-cline",
            "settings",
            "mcp_settings.json",
        ],
        "appdata",
        "mcpServers",
    ),
    (
        "augment",
        &[".augment", "settings.json"],
        "home",
        "mcpServers",
    ),
];

const TOML_CLIENTS: &[(&str, &[&str])] = &[
    ("codex", &[".codex", "config.toml"]),
    ("grok", &[".grok", "config.toml"]),
];

const YAML_CLIENTS: &[(&str, &[&str], &str)] = &[
    (
        "goose",
        &["Block", "goose", "config", "config.yaml"],
        "extensions",
    ),
    ("hermes", &[".hermes", "config.yaml"], "mcp_servers"),
];

// ---------------------------------------------------------------------------
// 写入命令：单文件 `bridge.exe mcp`，旧布局同目录 `bb-mcp`
// ---------------------------------------------------------------------------

/// 写进 MCP 配置的命令与参数。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct McpCommand {
    pub command: String,
    pub args: Vec<String>,
}

impl McpCommand {
    fn for_exe(exe: &Path) -> McpCommand {
        let stem = exe
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if stem == "bridge" || stem == "bb" || stem.starts_with("bridge") {
            return McpCommand {
                command: exe.display().to_string(),
                args: vec!["mcp".to_string()],
            };
        }
        if let Some(dir) = exe.parent() {
            let name = if cfg!(windows) {
                "bb-mcp.exe"
            } else {
                "bb-mcp"
            };
            let sibling = dir.join(name);
            if sibling.is_file() {
                return McpCommand {
                    command: sibling.display().to_string(),
                    args: Vec::new(),
                };
            }
        }
        McpCommand {
            command: "bb-mcp".to_string(),
            args: Vec::new(),
        }
    }

    fn current() -> McpCommand {
        match std::env::current_exe() {
            Ok(exe) => McpCommand::for_exe(&exe),
            Err(_) => McpCommand {
                command: "bb-mcp".to_string(),
                args: Vec::new(),
            },
        }
    }

    fn binary(&self) -> &str {
        &self.command
    }
}

fn is_node_command(command: &str) -> bool {
    let base = Path::new(command)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(command)
        .to_ascii_lowercase();
    matches!(base.as_str(), "node" | "node.exe" | "nodejs" | "nodejs.exe")
}

/// 旧多文件/旧 Node 形态：`bb-mcp(.exe)`、`node .../bridge.mjs mcp`、`node .../mcp/server.mjs`。
fn is_legacy_product_command(command: &str, args: &[String]) -> bool {
    let base = Path::new(command)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(command)
        .to_ascii_lowercase();
    if matches!(base.as_str(), "bb-mcp" | "bb-mcp.exe") {
        return true;
    }
    if is_node_command(command) {
        let joined = args.join(" ");
        if joined.contains("bridge.mjs") || joined.contains("mcp/server.mjs") {
            return true;
        }
    }
    false
}

/// 是否指向本产品（单文件 bridge / 旧 bb-mcp / 旧 node 形态）。用于决定"改写"还是"冲突"。
fn is_product_command(command: &str, args: &[String]) -> bool {
    let base = Path::new(command)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(command)
        .to_ascii_lowercase();
    if matches!(base.as_str(), "bridge" | "bridge.exe" | "bb" | "bb.exe") {
        return true;
    }
    is_legacy_product_command(command, args)
}

/// 从 JSON 条目里取出 (command, args)；兼容 `command` 为字符串或数组两种形状。
fn command_parts(entry: &Value) -> (String, Vec<String>) {
    match entry.get("command") {
        Some(Value::String(command)) => {
            let args = entry
                .get("args")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            (command.clone(), args)
        }
        Some(Value::Array(rows)) => {
            let parts: Vec<String> = rows
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            match parts.split_first() {
                Some((first, rest)) => (first.clone(), rest.to_vec()),
                None => (String::new(), Vec::new()),
            }
        }
        _ => (String::new(), Vec::new()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryState {
    Same,
    Legacy,
    Conflict,
}

/// 现有条目与目标命令的关系：完全一致 / 旧多文件形态（可改写）/ 冲突。
fn classify_entry(existing: &Value, desired: &McpCommand, entry: &Value) -> EntryState {
    if existing == entry {
        return EntryState::Same;
    }
    let (command, args) = command_parts(existing);
    if command == desired.command && args == desired.args {
        // 命令一致，只差客户端特有的形状字段（type/tools 等）：可视为一致，不重写用户额外字段。
        let shape_ok = match entry.get("type") {
            Some(expected) => existing.get("type") == Some(expected),
            None => true,
        } && match entry.get("tools") {
            Some(_) => existing
                .get("tools")
                .and_then(Value::as_array)
                .is_some_and(|tools| tools.iter().any(|tool| tool.as_str() == Some("*"))),
            None => true,
        };
        return if shape_ok {
            EntryState::Same
        } else {
            EntryState::Legacy
        };
    }
    if is_product_command(&command, &args) {
        EntryState::Legacy
    } else {
        EntryState::Conflict
    }
}

// ---------------------------------------------------------------------------
// 入口
// ---------------------------------------------------------------------------

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let raw = args.flags.text("client").unwrap_or("all");
    let dry_run = args.flags.enabled("dry-run");
    let selected: Vec<String> = if raw == "all" {
        known_clients()
    } else {
        raw.split(',')
            .map(|item| item.trim().to_string())
            .filter(|item| !item.is_empty())
            .collect()
    };
    let known = known_clients();
    for client in &selected {
        if !known.iter().any(|name| name == client) {
            return Err(ArgError::new(format!(
                "--client 只能取已知客户端名或 all；不认识 '{client}'"
            )));
        }
    }
    let dir_override = args.flags.text("dir").map(PathBuf::from);
    let command = McpCommand::current();
    let mut rows = Vec::new();
    for client in &selected {
        let client = client.as_str();
        let row = if JSON_CLIENTS.iter().any(|(name, _, _, _)| *name == client) {
            install_json_client(client, &command, dir_override.as_deref(), dry_run)
        } else if TOML_CLIENTS.iter().any(|(name, _)| *name == client) {
            install_toml_client(client, &command, dir_override.as_deref(), dry_run)
        } else if YAML_CLIENTS.iter().any(|(name, _, _)| *name == client) {
            install_yaml_client(client, &command, dir_override.as_deref(), dry_run)
        } else if client == "dsh" {
            install_dsh_client(&command, dir_override.as_deref(), dry_run)
        } else {
            json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null})
        };
        rows.push(row);
    }
    let failed = rows
        .iter()
        .any(|row| matches!(row["status"].as_str(), Some("conflict") | Some("error")));
    if args.json {
        output::emit_page_success(
            "mcp-install",
            &json!({"ok": !failed, "result": {"clients": rows, "dryRun": dry_run}}),
        );
    } else if !args.quiet {
        for row in &rows {
            let suffix = if dry_run
                && matches!(row["status"].as_str(), Some("installed") | Some("updated"))
            {
                "（dry-run，未写入）"
            } else {
                ""
            };
            println!(
                "MCP {} → {}（{}）{suffix}",
                row["client"].as_str().unwrap_or("?"),
                row["path"].as_str().unwrap_or("-"),
                row["status"].as_str().unwrap_or("?")
            );
            if let Some(reason) = row["reason"].as_str() {
                println!("  {reason}");
            }
            if let Some(error) = row["error"].as_str() {
                println!("  {error}");
            }
        }
    }
    Ok(if failed { 1 } else { 0 })
}

/// `install-skill --mcp <harness>`：给该 harness 写 MCP 配置（codex/cursor/claude/claude-code）；
/// 其余 harness 如实返回 `unsupported`。
pub(super) fn configure_for_skill(harness: &str) -> Value {
    let command = McpCommand::current();
    let desired = server_entry(harness, &command);
    match harness {
        "codex" => match config_path_for(TOML_CLIENTS, "codex", None, "toml") {
            Some(path) => {
                let mut row = install_toml("codex", &path, &command, false);
                row["harness"] = json!(harness);
                row
            }
            None => {
                json!({"kind": "mcp", "harness": harness, "status": "unsupported", "path": Value::Null})
            }
        },
        "cursor" | "claude" | "claude-code" => {
            let client = if harness == "claude-code" {
                "claude"
            } else {
                harness
            };
            match json_config_path(client, None) {
                Some(path) => {
                    let keys = json_key_path(client);
                    let mut row = install_json(client, &path, &desired, keys, false);
                    row["harness"] = json!(harness);
                    row
                }
                None => {
                    json!({"kind": "mcp", "harness": harness, "status": "unsupported", "path": Value::Null})
                }
            }
        }
        _ => {
            json!({"kind": "mcp", "harness": harness, "status": "unsupported", "path": Value::Null})
        }
    }
}

fn known_clients() -> Vec<String> {
    JSON_CLIENTS
        .iter()
        .map(|(name, _, _, _)| name.to_string())
        .chain(TOML_CLIENTS.iter().map(|(name, _)| name.to_string()))
        .chain(YAML_CLIENTS.iter().map(|(name, _, _)| name.to_string()))
        .chain(std::iter::once("dsh".to_string()))
        .collect()
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn appdata() -> Option<PathBuf> {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| home().map(|home| home.join("AppData").join("Roaming")))
}

fn server_entry(client: &str, command: &McpCommand) -> Value {
    match client {
        "vscode" | "vscode-insiders" => json!({
            "type": "stdio",
            "command": command.binary(),
            "args": command.args,
        }),
        "opencode" => {
            let mut parts = vec![command.binary().to_string()];
            parts.extend(command.args.iter().cloned());
            json!({"type": "local", "command": parts, "enabled": true})
        }
        "kilo" => {
            let mut parts = vec![command.binary().to_string()];
            parts.extend(command.args.iter().cloned());
            json!({"type": "local", "command": parts})
        }
        "copilot" => json!({
            "command": command.binary(),
            "args": command.args,
            "tools": ["*"],
        }),
        _ => json!({"command": command.binary(), "args": command.args}),
    }
}

fn json_key_path(client: &str) -> Vec<String> {
    JSON_CLIENTS
        .iter()
        .find(|(name, _, _, _)| *name == client)
        .map(|(_, _, _, key)| key.split('.').map(str::to_string).collect())
        .unwrap_or_else(|| vec!["mcpServers".to_string()])
}

fn json_config_path(client: &str, dir_override: Option<&Path>) -> Option<PathBuf> {
    let (_, segments, base, _) = JSON_CLIENTS
        .iter()
        .find(|(name, _, _, _)| *name == client)?;
    if let Some(dir) = dir_override {
        return Some(dir.join(format!("{client}.json")));
    }
    let root = match *base {
        "appdata" => appdata()?,
        _ => home()?,
    };
    let mut path = root;
    for segment in *segments {
        path.push(segment);
    }
    Some(path)
}

fn config_path_for(
    table: &[(&str, &[&str])],
    client: &str,
    dir_override: Option<&Path>,
    extension: &str,
) -> Option<PathBuf> {
    if let Some(dir) = dir_override {
        return Some(dir.join(format!("{client}.{extension}")));
    }
    let (_, segments) = table.iter().find(|(name, _)| *name == client)?;
    let mut path = home()?;
    for segment in *segments {
        path.push(segment);
    }
    Some(path)
}

/// 未检测到客户端（父目录不存在）时跳过；`--dir` 覆盖时总是写入。
fn detected(path: &Path, dir_override: Option<&Path>) -> bool {
    dir_override.is_some() || path.parent().map(|parent| parent.exists()).unwrap_or(false)
}

fn skipped(client: &str, path: &Path, reason: &str) -> Value {
    json!({
        "kind": "mcp", "client": client, "status": "skipped",
        "path": path.display().to_string(), "reason": reason,
    })
}

fn write_text(path: &Path, client: &str, text: &str, status: &str, dry_run: bool) -> Value {
    let mut row = json!({
        "kind": "mcp", "client": client, "status": status,
        "path": path.display().to_string(),
    });
    if dry_run {
        row["preview"] = json!(text);
        return row;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(path, text) {
        Ok(()) => row,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => json!({
            "kind": "mcp", "client": client, "status": "skipped",
            "path": path.display().to_string(),
            "reason": format!("没有写权限（可能是系统策略/沙箱阻止）：{error}"),
        }),
        Err(error) => json!({
            "kind": "mcp", "client": client, "status": "error",
            "path": path.display().to_string(),
            "error": format!("写配置失败：{error}"),
        }),
    }
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

fn install_json_client(
    client: &str,
    command: &McpCommand,
    dir_override: Option<&Path>,
    dry_run: bool,
) -> Value {
    let Some(path) = json_config_path(client, dir_override) else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null,
            "reason": "无法确定配置路径（缺 HOME/APPDATA）"});
    };
    if !detected(&path, dir_override) {
        return skipped(
            client,
            &path,
            "未检测到该客户端（配置目录不存在；可用 --dir 指定）",
        );
    }
    let entry = server_entry(client, command);
    install_json(client, &path, &entry, json_key_path(client), dry_run)
}

fn get_nested<'a>(config: &'a Value, keys: &[String]) -> Option<&'a Value> {
    keys.iter()
        .try_fold(config, |current, key| current.get(key))
}

fn install_json(
    client: &str,
    path: &Path,
    entry: &Value,
    keys: Vec<String>,
    dry_run: bool,
) -> Value {
    let desired = command_from_entry(entry);
    let mut config = match std::fs::read_to_string(path) {
        Ok(text) if text.trim().is_empty() => Value::Object(Map::new()),
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(value @ Value::Object(_)) => value,
            Ok(_) => {
                return json!({"kind": "mcp", "client": client, "status": "error",
                    "path": path.display().to_string(),
                    "error": "现有配置文件不是 JSON 对象，未改动"})
            }
            Err(error) => {
                return json!({"kind": "mcp", "client": client, "status": "error",
                    "path": path.display().to_string(),
                    "error": format!("现有配置 JSON 解析失败：{error}")})
            }
        },
        Err(_) => Value::Object(Map::new()),
    };
    if let Some(existing) = get_nested(&config, &keys).and_then(|servers| servers.get(SERVER_NAME))
    {
        match classify_entry(existing, &desired, entry) {
            EntryState::Same => {
                return json!({"kind": "mcp", "client": client, "status": "already",
                    "path": path.display().to_string()})
            }
            EntryState::Conflict => {
                return json!({"kind": "mcp", "client": client, "status": "conflict",
                    "path": path.display().to_string(), "existing": existing, "desired": entry})
            }
            EntryState::Legacy => {
                // 旧形态：继续走下面的写入路径，覆盖为单文件命令。
            }
        }
    }
    let mut current = &mut config;
    for key in &keys {
        let Some(map) = current.as_object_mut() else {
            return json!({"kind": "mcp", "client": client, "status": "error",
                "path": path.display().to_string(), "error": "配置的键路径不是对象，未改动"});
        };
        current = map
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    let Some(map) = current.as_object_mut() else {
        return json!({"kind": "mcp", "client": client, "status": "error",
            "path": path.display().to_string(), "error": "配置的键路径不是对象，未改动"});
    };
    let existed = map.contains_key(SERVER_NAME);
    map.insert(SERVER_NAME.to_string(), entry.clone());
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&config).unwrap_or_default()
    );
    write_text(
        path,
        client,
        &text,
        if existed { "updated" } else { "installed" },
        dry_run,
    )
}

fn command_from_entry(entry: &Value) -> McpCommand {
    let (command, args) = command_parts(entry);
    McpCommand { command, args }
}

// ---------------------------------------------------------------------------
// TOML（codex / grok）
// ---------------------------------------------------------------------------

fn install_toml_client(
    client: &str,
    command: &McpCommand,
    dir_override: Option<&Path>,
    dry_run: bool,
) -> Value {
    let Some(path) = config_path_for(TOML_CLIENTS, client, dir_override, "toml") else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
    };
    if !detected(&path, dir_override) {
        return skipped(
            client,
            &path,
            "未检测到该客户端（配置目录不存在；可用 --dir 指定）",
        );
    }
    install_toml(client, &path, command, dry_run)
}

fn install_toml(client: &str, path: &Path, command: &McpCommand, dry_run: bool) -> Value {
    let marker = "[mcp_servers.browser-bridge]";
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let desired_cmd = json_string(command.binary());
    let desired_args = format!(
        "[{}]",
        command
            .args
            .iter()
            .map(|arg| json_string(arg))
            .collect::<Vec<_>>()
            .join(", ")
    );
    if let Some(index) = text.find(marker) {
        let after = &text[index + marker.len()..];
        let end = after
            .find("\n[")
            .map(|offset| index + marker.len() + offset)
            .unwrap_or(text.len());
        let section = &text[index..end];
        let command_line = section
            .lines()
            .find(|line| line.trim_start().starts_with("command"))
            .unwrap_or("");
        let existing_command = toml_value(command_line, "command");
        let existing_args = toml_array(
            section
                .lines()
                .find(|line| line.trim_start().starts_with("args"))
                .unwrap_or(""),
        );
        let same = existing_command.as_deref() == Some(command.binary())
            && existing_args.as_deref() == Some(command.args.as_slice());
        if same {
            return json!({"kind": "mcp", "client": client, "status": "already",
                "path": path.display().to_string()});
        }
        let product = existing_command.as_deref().is_some_and(|existing| {
            is_product_command(existing, existing_args.as_deref().unwrap_or(&[]))
        });
        if !product {
            return json!({"kind": "mcp", "client": client, "status": "conflict",
                "path": path.display().to_string(),
                "reason": "已存在 [mcp_servers.browser-bridge] 且 command/args 不同"});
        }
        let block = format!("{marker}\ncommand = {desired_cmd}\nargs = {desired_args}\n");
        let mut next = String::new();
        next.push_str(&text[..index]);
        next.push_str(&block);
        // 保留 section 之后的下一个表（`\n[` 起）。
        if end < text.len() {
            next.push_str(&text[end + 1..]);
        }
        return write_text(path, client, &next, "updated", dry_run);
    }
    // 没有该表：追加到文件末尾。
    let prefix = if text.is_empty() {
        String::new()
    } else if text.ends_with('\n') {
        format!("{text}\n")
    } else {
        format!("{text}\n\n")
    };
    let next = format!("{prefix}{marker}\ncommand = {desired_cmd}\nargs = {desired_args}\n");
    write_text(path, client, &next, "installed", dry_run)
}

/// 从 `command = "..."` 行取 JSON 字符串值。
fn toml_value(line: &str, key: &str) -> Option<String> {
    let rest = line.trim_start().strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    serde_json::from_str::<String>(rest).ok()
}

/// 从 `args = ["a", "b"]` 行取数组；兼容单行 JSON 数组。
fn toml_array(line: &str) -> Option<Vec<String>> {
    let rest = line.trim_start().strip_prefix("args")?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    if rest.is_empty() {
        return None;
    }
    serde_json::from_str::<Vec<String>>(rest).ok()
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

// ---------------------------------------------------------------------------
// YAML（goose / hermes）
// ---------------------------------------------------------------------------

fn install_yaml_client(
    client: &str,
    command: &McpCommand,
    dir_override: Option<&Path>,
    dry_run: bool,
) -> Value {
    let Some((_, segments, top_key)) = YAML_CLIENTS.iter().find(|(name, _, _)| *name == client)
    else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
    };
    let path = if let Some(dir) = dir_override {
        dir.join(format!("{client}.yaml"))
    } else {
        let Some(home) = home() else {
            return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
        };
        let mut path = home;
        for segment in *segments {
            path.push(segment);
        }
        path
    };
    if !detected(&path, dir_override) {
        return skipped(
            client,
            &path,
            "未检测到该客户端（配置目录不存在；可用 --dir 指定）",
        );
    }
    install_yaml(client, &path, top_key, command, dry_run)
}

fn yaml_quote(value: &str) -> String {
    json_string(value)
}

fn yaml_block(indent: &str, command: &McpCommand) -> Vec<String> {
    let mut lines = vec![
        format!("{indent}browser-bridge:"),
        format!("{indent}  transport: stdio"),
        format!("{indent}  command: {}", yaml_quote(command.binary())),
        format!(
            "{indent}  args: [{}]",
            command
                .args
                .iter()
                .map(|arg| yaml_quote(arg))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ];
    lines.push(String::new());
    lines
}

/// 解析 YAML 段落里的 command/args（args 支持行内数组与列表两种写法）。
fn yaml_parts(block: &[String]) -> (Option<String>, Option<Vec<String>>) {
    let command = block
        .iter()
        .find(|line| line.trim_start().starts_with("command:"))
        .and_then(|line| {
            let value = line.trim_start().strip_prefix("command:")?.trim();
            serde_json::from_str::<String>(value)
                .ok()
                .or_else(|| Some(value.trim_matches('"').trim_matches('\'').to_string()))
        });
    let args_index = block
        .iter()
        .position(|line| line.trim_start().starts_with("args:"));
    let args = args_index.map(|index| {
        let inline = block[index]
            .trim_start()
            .strip_prefix("args:")
            .unwrap_or("")
            .trim();
        if !inline.is_empty() {
            return serde_json::from_str::<Vec<String>>(inline).unwrap_or_default();
        }
        let base_indent = block[index].len() - block[index].trim_start().len();
        let mut values = Vec::new();
        for line in &block[index + 1..] {
            let trimmed = line.trim_start();
            if trimmed.is_empty() {
                continue;
            }
            let indent = line.len() - trimmed.len();
            if indent <= base_indent || !trimmed.starts_with('-') {
                break;
            }
            let value = trimmed
                .trim_start_matches('-')
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            values.push(value);
        }
        values
    });
    (command, args)
}

fn install_yaml(
    client: &str,
    path: &Path,
    top_key: &str,
    command: &McpCommand,
    dry_run: bool,
) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.split('\n').collect();
    let key_index = lines
        .iter()
        .position(|line| line.trim_end() == format!("{top_key}:"));
    let Some(key_index) = key_index else {
        let prefix = if text.is_empty() {
            String::new()
        } else if text.ends_with('\n') {
            format!("{text}\n")
        } else {
            format!("{text}\n\n")
        };
        let next = format!(
            "{prefix}{top_key}:\n{}",
            yaml_block("  ", command).join("\n")
        );
        return write_text(path, client, &next, "installed", dry_run);
    };
    // 找到 top_key 子块范围。
    let mut end = lines.len();
    for (index, line) in lines.iter().enumerate().skip(key_index + 1) {
        if !line.trim().is_empty() && !line.starts_with(char::is_whitespace) {
            end = index;
            break;
        }
    }
    let existing = lines[key_index + 1..end]
        .iter()
        .position(|line| line.trim_start().starts_with("browser-bridge:"));
    if let Some(relative) = existing {
        let start = key_index + 1 + relative;
        let indent = &lines[start][..lines[start].len() - lines[start].trim_start().len()];
        // 旧 browser-bridge 子块范围：直到下一个同级（缩进 <= browser-bridge 缩进）的非空行。
        let base_indent = indent.len();
        let mut block_end = end;
        for (index, line) in lines.iter().enumerate().skip(start + 1) {
            if line.trim().is_empty() {
                continue;
            }
            let line_indent = line.len() - line.trim_start().len();
            if line_indent <= base_indent {
                block_end = index;
                break;
            }
        }
        let block: Vec<String> = lines[start..block_end]
            .iter()
            .map(|line| line.to_string())
            .collect();
        let (existing_command, existing_args) = yaml_parts(&block);
        let same = existing_command.as_deref() == Some(command.binary())
            && existing_args.as_deref() == Some(command.args.as_slice());
        if same {
            return json!({"kind": "mcp", "client": client, "status": "already",
                "path": path.display().to_string()});
        }
        let product = existing_command.as_deref().is_some_and(|existing| {
            is_product_command(existing, existing_args.as_deref().unwrap_or(&[]))
        });
        if !product {
            return json!({"kind": "mcp", "client": client, "status": "conflict",
                "path": path.display().to_string(),
                "reason": "browser-bridge 已存在但 command 不同"});
        }
        let mut next_lines: Vec<String> =
            lines[..start].iter().map(|line| line.to_string()).collect();
        next_lines.extend(yaml_block(indent, command));
        next_lines.extend(lines[block_end..].iter().map(|line| line.to_string()));
        let next = next_lines.join("\n");
        return write_text(path, client, &next, "updated", dry_run);
    }
    let mut next_lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    let insert_at = key_index + 1;
    let block = yaml_block("  ", command);
    for (offset, line) in block.iter().enumerate() {
        next_lines.insert(insert_at + offset, line.clone());
    }
    let next = next_lines.join("\n");
    write_text(path, client, &next, "installed", dry_run)
}

// ---------------------------------------------------------------------------
// DSH（cordis.patch.yml）
// ---------------------------------------------------------------------------

fn install_dsh_client(command: &McpCommand, dir_override: Option<&Path>, dry_run: bool) -> Value {
    let Some(home) = home() else {
        return json!({"kind": "mcp", "client": "dsh", "status": "skipped", "path": Value::Null});
    };
    let path = match dir_override {
        Some(dir) => dir.join("dsh.cordis.patch.yml"),
        None => std::env::var_os("DSH_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".dsh"))
            .join("cordis.patch.yml"),
    };
    if !detected(&path, dir_override) {
        return skipped(
            "dsh",
            &path,
            "未检测到 DSH 配置目录（可用 --dir 或 DSH_HOME 指定）",
        );
    }
    install_dsh(&path, command, dry_run)
}

fn dsh_row(command: &McpCommand) -> String {
    let args = command
        .args
        .iter()
        .map(|arg| yaml_quote(arg))
        .collect::<Vec<_>>()
        .join(", ");
    [
        "- insert:".to_string(),
        "    - id: browser-bridge".to_string(),
        "      name: '@deepseek-ai/dsh-mcp-client'".to_string(),
        "      config:".to_string(),
        "        serverName: browser-bridge".to_string(),
        "        transport: stdio".to_string(),
        format!("        command: {}", yaml_quote(command.binary())),
        format!("        args: [{args}]"),
        String::new(),
    ]
    .join("\n")
}

fn install_dsh(path: &Path, command: &McpCommand, dry_run: bool) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.split('\n').collect();
    let at = lines
        .iter()
        .position(|line| line.contains("serverName: browser-bridge"));
    if let Some(at) = at {
        let mut end = lines.len();
        for (index, line) in lines.iter().enumerate().skip(at + 1) {
            if line.trim_start().starts_with("- ") && !line.starts_with("  ") {
                end = index;
                break;
            }
        }
        let block: Vec<String> = lines[at + 1..end]
            .iter()
            .map(|line| line.to_string())
            .collect();
        let (existing_command, existing_args) = yaml_parts(&block);
        let Some(command_index) =
            (at + 1..end).find(|index| lines[*index].trim_start().starts_with("command:"))
        else {
            return json!({"kind": "mcp", "client": "dsh", "status": "conflict",
                "path": path.display().to_string(), "reason": "browser-bridge row has no command"});
        };
        let Some(args_index) =
            (at + 1..end).find(|index| lines[*index].trim_start().starts_with("args:"))
        else {
            return json!({"kind": "mcp", "client": "dsh", "status": "conflict",
                "path": path.display().to_string(), "reason": "browser-bridge row has no args"});
        };
        let same = existing_command.as_deref() == Some(command.binary())
            && existing_args.as_deref() == Some(command.args.as_slice());
        if same {
            return json!({"kind": "mcp", "client": "dsh", "status": "already",
                "path": path.display().to_string()});
        }
        let product = existing_command.as_deref().is_some_and(|existing| {
            is_product_command(existing, existing_args.as_deref().unwrap_or(&[]))
        });
        if !product {
            return json!({"kind": "mcp", "client": "dsh", "status": "conflict",
                "path": path.display().to_string(),
                "reason": "已有 browser-bridge patch 但 command 不同"});
        }
        // 改写 command/args；args 的旧列表行一并移除。
        let command_indent = &lines[command_index]
            [..lines[command_index].len() - lines[command_index].trim_start().len()]
            .to_string();
        let args_indent = &lines[args_index]
            [..lines[args_index].len() - lines[args_index].trim_start().len()]
            .to_string();
        let mut next_lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        next_lines[command_index] =
            format!("{command_indent}command: {}", yaml_quote(command.binary()));
        let args_value = command
            .args
            .iter()
            .map(|arg| yaml_quote(arg))
            .collect::<Vec<_>>()
            .join(", ");
        next_lines[args_index] = format!("{args_indent}args: [{args_value}]");
        // 删除 args 行之后、更深缩进的旧列表项。
        let base_indent = args_indent.len();
        let remove_at = args_index + 1;
        while remove_at < next_lines.len() {
            let line = &next_lines[remove_at];
            if line.trim().is_empty() {
                break;
            }
            let indent = line.len() - line.trim_start().len();
            if indent > base_indent && line.trim_start().starts_with('-') {
                next_lines.remove(remove_at);
            } else {
                break;
            }
        }
        let next = next_lines.join("\n");
        return write_text(path, "dsh", &next, "updated", dry_run);
    }
    let row = dsh_row(command);
    let prefix = if text.is_empty() {
        String::new()
    } else if text.ends_with('\n') {
        format!("{text}\n")
    } else {
        format!("{text}\n\n")
    };
    write_text(path, "dsh", &format!("{prefix}{row}"), "installed", dry_run)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random_suffix() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bb-mcp-install-{tag}-{}-{}",
            std::process::id(),
            random_suffix()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    fn bridge_command() -> McpCommand {
        McpCommand {
            command: "C:/BridgeDeck/bridge.exe".to_string(),
            args: vec!["mcp".to_string()],
        }
    }

    #[test]
    fn command_for_exe_prefers_single_exe_then_sibling() {
        let bridge = McpCommand::for_exe(Path::new("C:/BridgeDeck/bridge.exe"));
        assert_eq!(bridge.command, "C:/BridgeDeck/bridge.exe");
        assert_eq!(bridge.args, vec!["mcp".to_string()]);

        let dir = temp_dir("cmd");
        let name = if cfg!(windows) {
            "bb-mcp.exe"
        } else {
            "bb-mcp"
        };
        std::fs::write(dir.join(name), b"stub").expect("sibling");
        let old = McpCommand::for_exe(&dir.join(if cfg!(windows) {
            "bb-cli.exe"
        } else {
            "bb-cli"
        }));
        assert_eq!(old.command, dir.join(name).display().to_string());
        assert!(old.args.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_installs_updates_legacy_and_detects_conflict() {
        let dir = temp_dir("json");
        let command = bridge_command();
        let entry = server_entry("claude", &command);
        let path = dir.join("claude.json");
        let keys = vec!["mcpServers".to_string()];
        // 旧 Node 形态：node + cli/bridge.mjs mcp → updated。
        std::fs::write(
            &path,
            r#"{"mcpServers":{"browser-bridge":{"command":"node","args":["bridge.mjs","mcp"]}}}"#,
        )
        .expect("legacy");
        let row = install_json("claude", &path, &entry, keys.clone(), false);
        assert_eq!(row["status"], "updated", "{row}");
        let text = std::fs::read_to_string(&path).expect("json");
        assert!(text.contains("C:/BridgeDeck/bridge.exe"), "{text}");
        assert!(text.contains("\"mcp\""), "{text}");
        // 再次安装：already。
        assert_eq!(
            install_json("claude", &path, &entry, keys.clone(), false)["status"],
            "already"
        );
        // 旧 bb-mcp 条目同样改写为单文件命令。
        std::fs::write(
            &path,
            r#"{"mcpServers":{"browser-bridge":{"command":"C:/old/bb-mcp.exe","args":[]}}}"#,
        )
        .expect("legacy-helper");
        assert_eq!(
            install_json("claude", &path, &entry, keys.clone(), false)["status"],
            "updated"
        );
        // 空配置：installed；重复：already。
        std::fs::write(&path, "{}").expect("reset");
        assert_eq!(
            install_json("claude", &path, &entry, keys.clone(), false)["status"],
            "installed"
        );
        assert_eq!(
            install_json("claude", &path, &entry, keys.clone(), false)["status"],
            "already"
        );
        // 别的命令：conflict，不改写。
        std::fs::write(
            &path,
            r#"{"mcpServers":{"browser-bridge":{"command":"other","args":[]}}}"#,
        )
        .expect("other");
        let before = std::fs::read_to_string(&path).expect("before");
        let row = install_json("claude", &path, &entry, keys, false);
        assert_eq!(row["status"], "conflict", "{row}");
        assert_eq!(std::fs::read_to_string(&path).expect("after"), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_client_shapes_use_bridge_mcp() {
        let command = bridge_command();
        let vscode = server_entry("vscode", &command);
        assert_eq!(vscode["type"], "stdio");
        assert_eq!(vscode["command"], "C:/BridgeDeck/bridge.exe");
        assert_eq!(vscode["args"], json!(["mcp"]));
        let opencode = server_entry("opencode", &command);
        assert_eq!(opencode["type"], "local");
        assert_eq!(
            opencode["command"],
            json!(["C:/BridgeDeck/bridge.exe", "mcp"])
        );
        let copilot = server_entry("copilot", &command);
        assert_eq!(copilot["args"], json!(["mcp"]));
        assert_eq!(copilot["tools"], json!(["*"]));
    }

    #[test]
    fn dry_run_reports_without_writing() {
        let dir = temp_dir("dry");
        let path = dir.join("claude.json");
        let command = bridge_command();
        let entry = server_entry("claude", &command);
        let row = install_json(
            "claude",
            &path,
            &entry,
            vec!["mcpServers".to_string()],
            true,
        );
        assert_eq!(row["status"], "installed", "{row}");
        assert!(row["preview"]
            .as_str()
            .is_some_and(|text| text.contains("bridge.exe")));
        assert!(!path.exists(), "dry-run 不应写文件");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_installs_updates_and_detects_conflict() {
        let dir = temp_dir("toml");
        let path = dir.join("codex.toml");
        std::fs::write(&path, "model = \"gpt-5\"\n").expect("seed");
        let command = bridge_command();
        let first = install_toml("codex", &path, &command, false);
        assert_eq!(first["status"], "installed", "{first}");
        let text = std::fs::read_to_string(&path).expect("toml");
        assert!(text.contains("[mcp_servers.browser-bridge]"), "{text}");
        assert!(
            text.contains("command = \"C:/BridgeDeck/bridge.exe\""),
            "{text}"
        );
        assert!(text.contains("args = [\"mcp\"]"), "{text}");
        let again = install_toml("codex", &path, &command, false);
        assert_eq!(again["status"], "already", "{again}");
        // 旧 Node 块：updated，且其余内容保留。
        std::fs::write(
            &path,
            "model = \"gpt-5\"\n\n[mcp_servers.browser-bridge]\ncommand = \"node\"\nargs = [\"/old/cli/bridge.mjs\", \"mcp\"]\n\n[other]\nx = 1\n",
        )
        .expect("legacy");
        let updated = install_toml("codex", &path, &command, false);
        assert_eq!(updated["status"], "updated", "{updated}");
        let text = std::fs::read_to_string(&path).expect("toml");
        assert!(text.contains("C:/BridgeDeck/bridge.exe"), "{text}");
        assert!(text.contains("[other]"), "下一个表应保留：{text}");
        // 别的命令：conflict。
        std::fs::write(
            &path,
            "[mcp_servers.browser-bridge]\ncommand = \"other\"\nargs = []\n",
        )
        .expect("other");
        let conflict = install_toml("codex", &path, &command, false);
        assert_eq!(conflict["status"], "conflict", "{conflict}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn yaml_installs_updates_and_detects_conflict() {
        let dir = temp_dir("yaml");
        let path = dir.join("goose.yaml");
        std::fs::write(&path, "extensions:\n  other:\n    enabled: true\n").expect("seed");
        let command = bridge_command();
        let row = install_yaml("goose", &path, "extensions", &command, false);
        assert_eq!(row["status"], "installed", "{row}");
        let text = std::fs::read_to_string(&path).expect("yaml");
        assert!(text.contains("browser-bridge:"), "{text}");
        assert!(text.contains("C:/BridgeDeck/bridge.exe"), "{text}");
        assert!(text.contains("other:"), "不应破坏既有条目：{text}");
        let again = install_yaml("goose", &path, "extensions", &command, false);
        assert_eq!(again["status"], "already", "{again}");
        // 旧 Node 列表写法：updated。
        std::fs::write(
            &path,
            "extensions:\n  browser-bridge:\n    transport: stdio\n    command: \"node\"\n    args:\n      - \"/old/cli/bridge.mjs\"\n      - \"mcp\"\n  other:\n    enabled: true\n",
        )
        .expect("legacy");
        let updated = install_yaml("goose", &path, "extensions", &command, false);
        assert_eq!(updated["status"], "updated", "{updated}");
        let text = std::fs::read_to_string(&path).expect("yaml");
        assert!(text.contains("C:/BridgeDeck/bridge.exe"), "{text}");
        assert!(text.contains("other:"), "同级条目应保留：{text}");
        // 别的命令：conflict。
        std::fs::write(
            &path,
            "extensions:\n  browser-bridge:\n    transport: stdio\n    command: \"other\"\n    args: []\n",
        )
        .expect("other");
        let conflict = install_yaml("goose", &path, "extensions", &command, false);
        assert_eq!(conflict["status"], "conflict", "{conflict}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_inserts_updates_and_detects_conflict() {
        let dir = temp_dir("dsh");
        let path = dir.join("cordis.patch.yml");
        let command = bridge_command();
        std::fs::write(&path, "").expect("seed");
        let row = install_dsh(&path, &command, false);
        assert_eq!(row["status"], "installed", "{row}");
        let text = std::fs::read_to_string(&path).expect("dsh");
        assert!(text.contains("serverName: browser-bridge"), "{text}");
        assert!(text.contains("@deepseek-ai/dsh-mcp-client"), "{text}");
        assert!(text.contains("C:/BridgeDeck/bridge.exe"), "{text}");
        let again = install_dsh(&path, &command, false);
        assert_eq!(again["status"], "already", "{again}");
        // 旧 Node 行：updated。
        std::fs::write(
            &path,
            "- insert:\n    - id: browser-bridge\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: browser-bridge\n        transport: stdio\n        command: \"node\"\n        args:\n          - \"/old/cli/bridge.mjs\"\n          - \"mcp\"\n",
        )
        .expect("legacy");
        let updated = install_dsh(&path, &command, false);
        assert_eq!(updated["status"], "updated", "{updated}");
        let text = std::fs::read_to_string(&path).expect("dsh");
        assert!(text.contains("C:/BridgeDeck/bridge.exe"), "{text}");
        // 别的命令：conflict。
        std::fs::write(
            &path,
            "- insert:\n    - id: browser-bridge\n      config:\n        serverName: browser-bridge\n        command: \"other\"\n        args: []\n",
        )
        .expect("other");
        let conflict = install_dsh(&path, &command, false);
        assert_eq!(conflict["status"], "conflict", "{conflict}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
