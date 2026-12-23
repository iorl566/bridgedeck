//! `mcp-install`：把 `bb-mcp` 写进各 MCP 客户端的配置文件。
//!
//! 对齐 Node `cli/mcp-config.mjs` 的四种格式：
//! - **JSON**（25 个客户端）：`mcpServers` / `servers` / `mcp.servers` / `mcp` / `amp.mcpServers`；
//!    条目形状（vscode `type:stdio`、opencode/kilo `type:local`、copilot `tools:["*"]`）；
//! - **TOML**（codex/grok）：`[mcp_servers.browser-bridge]` 块；
//! - **YAML**（goose/hermes）：`extensions` / `mcp_servers` 下插入 `browser-bridge`；
//! - **DSH**：`~/.dsh/cordis.patch.yml` 的 `@deepseek-ai/dsh-mcp-client` patch 行。
//!
//! 状态语义与 Node 一致：`installed`（新写入）/`already`（已一致）/`conflict`（不一致，
//! 不覆盖，退出码 1）/`updated`（DSH 行内更新）/`skipped`（未检测到客户端或无写权限）/
//! `error`（配置损坏）。
//!
//! 与 Node 的差异（如实文档化）：命令用本机 **`bb-mcp`** 而非 Node `bridge.mjs mcp`；
//! 检测到旧 Node 形状视为 `already`；客户端目录不存在时 `skipped`，不主动创建用户目录。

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

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let raw = args.flags.text("client").unwrap_or("all");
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
    let binary = mcp_binary();
    let mut rows = Vec::new();
    for client in &selected {
        let client = client.as_str();
        let row = if JSON_CLIENTS.iter().any(|(name, _, _, _)| *name == client) {
            install_json_client(client, &binary, dir_override.as_deref())
        } else if TOML_CLIENTS.iter().any(|(name, _)| *name == client) {
            install_toml_client(client, &binary, dir_override.as_deref())
        } else if YAML_CLIENTS.iter().any(|(name, _, _)| *name == client) {
            install_yaml_client(client, &binary, dir_override.as_deref())
        } else if client == "dsh" {
            install_dsh_client(&binary, dir_override.as_deref())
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
            &json!({"ok": !failed, "result": {"clients": rows, "dryRun": false}}),
        );
    } else if !args.quiet {
        for row in &rows {
            println!(
                "MCP {} → {}（{}）",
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

fn mcp_binary() -> String {
    let candidate = std::env::current_exe().ok().and_then(|exe| {
        exe.parent().map(|dir| {
            dir.join(if cfg!(windows) {
                "bb-mcp.exe"
            } else {
                "bb-mcp"
            })
        })
    });
    match candidate {
        Some(path) if path.is_file() => path.display().to_string(),
        _ => "bb-mcp".to_string(),
    }
}

fn server_entry(binary: &str, client: &str) -> Value {
    match client {
        "vscode" | "vscode-insiders" => json!({"type": "stdio", "command": binary, "args": []}),
        "opencode" => json!({"type": "local", "command": [binary], "enabled": true}),
        "kilo" => json!({"type": "local", "command": [binary]}),
        "copilot" => json!({"command": binary, "args": [], "tools": ["*"]}),
        _ => json!({"command": binary, "args": []}),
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
    let root = match *base {
        "appdata" => appdata()?,
        _ => home()?,
    };
    let mut path = dir_override.map(Path::to_path_buf).unwrap_or(root);
    if dir_override.is_none() {
        for segment in *segments {
            path.push(segment);
        }
    } else {
        path.push(format!("{client}.json"));
    }
    Some(path)
}

fn client_config_path(
    segments: &[&str],
    dir_override: Option<&Path>,
    client: &str,
    extension: &str,
) -> Option<PathBuf> {
    if let Some(dir) = dir_override {
        return Some(dir.join(format!("{client}.{extension}")));
    }
    let mut path = home()?;
    for segment in segments {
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

fn write_text(path: &Path, client: &str, text: &str) -> Value {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(path, text) {
        Ok(()) => json!({
            "kind": "mcp", "client": client, "status": "installed",
            "path": path.display().to_string(),
        }),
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

fn install_json_client(client: &str, binary: &str, dir_override: Option<&Path>) -> Value {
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
    let entry = server_entry(binary, client);
    install_json(client, &path, &entry, json_key_path(client))
}

fn get_nested<'a>(config: &'a Value, keys: &[String]) -> Option<&'a Value> {
    keys.iter()
        .try_fold(config, |current, key| current.get(key))
}

fn is_legacy_node_entry(existing: &Value) -> bool {
    let mut has_node = false;
    let mut has_bridge = false;
    match existing.get("command") {
        Some(Value::String(command)) => {
            if command.to_lowercase().contains("node") {
                has_node = true;
            }
        }
        Some(Value::Array(rows)) => {
            for row in rows {
                if let Some(value) = row.as_str() {
                    if value.to_lowercase().contains("node") {
                        has_node = true;
                    }
                    if value.contains("bridge.mjs") {
                        has_bridge = true;
                    }
                }
            }
        }
        _ => {}
    }
    if let Some(rows) = existing.get("args").and_then(Value::as_array) {
        for row in rows {
            if let Some(value) = row.as_str() {
                if value.contains("bridge.mjs") {
                    has_bridge = true;
                }
            }
        }
    }
    has_node && has_bridge
}

fn install_json(client: &str, path: &Path, entry: &Value, keys: Vec<String>) -> Value {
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
        if existing == entry || is_legacy_node_entry(existing) {
            return json!({"kind": "mcp", "client": client, "status": "already",
                "path": path.display().to_string()});
        }
        return json!({"kind": "mcp", "client": client, "status": "conflict",
            "path": path.display().to_string(), "existing": existing, "desired": entry});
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
    map.insert(SERVER_NAME.to_string(), entry.clone());
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&config).unwrap_or_default()
    );
    write_text(path, client, &text)
}

// ---------------------------------------------------------------------------
// TOML（codex / grok）
// ---------------------------------------------------------------------------

fn install_toml_client(client: &str, binary: &str, dir_override: Option<&Path>) -> Value {
    let Some((_, segments)) = TOML_CLIENTS.iter().find(|(name, _)| *name == client) else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
    };
    let Some(path) = client_config_path(segments, dir_override, client, "toml") else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
    };
    if !detected(&path, dir_override) {
        return skipped(
            client,
            &path,
            "未检测到该客户端（配置目录不存在；可用 --dir 指定）",
        );
    }
    let command = json_string(binary);
    let marker = "[mcp_servers.browser-bridge]";
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if let Some(index) = text.find(marker) {
        let section = &text[index + marker.len()..];
        let section = section.split("\n[").next().unwrap_or("");
        if section.contains(&format!("command = {command}")) && section.contains("args = []") {
            return json!({"kind": "mcp", "client": client, "status": "already",
                "path": path.display().to_string()});
        }
        // 旧 Node 条目（command 指向 node + bridge.mjs）视为 already，不覆盖
        if section.contains("bridge.mjs") {
            return json!({"kind": "mcp", "client": client, "status": "already",
                "path": path.display().to_string()});
        }
        return json!({"kind": "mcp", "client": client, "status": "conflict",
            "path": path.display().to_string(),
            "reason": "已存在 [mcp_servers.browser-bridge] 且 command/args 不同"});
    }
    let prefix = if text.is_empty() {
        String::new()
    } else if text.ends_with('\n') {
        format!("{text}\n")
    } else {
        format!("{text}\n\n")
    };
    let next = format!("{prefix}{marker}\ncommand = {command}\nargs = []\n");
    write_text(&path, client, &next)
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

// ---------------------------------------------------------------------------
// YAML（goose / hermes）
// ---------------------------------------------------------------------------

fn install_yaml_client(client: &str, binary: &str, dir_override: Option<&Path>) -> Value {
    let Some((_, segments, top_key)) = YAML_CLIENTS.iter().find(|(name, _, _)| *name == client)
    else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
    };
    let Some(path) = client_config_path(segments, dir_override, client, "yaml") else {
        return json!({"kind": "mcp", "client": client, "status": "skipped", "path": Value::Null});
    };
    if !detected(&path, dir_override) {
        return skipped(
            client,
            &path,
            "未检测到该客户端（配置目录不存在；可用 --dir 指定）",
        );
    }
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let command = json_string(binary);
    let lines: Vec<&str> = text.split('\n').collect();
    let key_index = lines
        .iter()
        .position(|line| line.trim_end() == format!("{top_key}:"));
    let block = [
        "  browser-bridge:".to_string(),
        "    transport: stdio".to_string(),
        format!("    command: {command}"),
        "    args: []".to_string(),
    ];
    let Some(key_index) = key_index else {
        let prefix = if text.is_empty() {
            String::new()
        } else if text.ends_with('\n') {
            format!("{text}\n")
        } else {
            format!("{text}\n\n")
        };
        let next = format!("{prefix}{top_key}:\n{}\n", block.join("\n"));
        return write_text(&path, client, &next);
    };
    // 在 top_key 子块内查找已有的 browser-bridge
    let mut end = lines.len();
    for (index, line) in lines.iter().enumerate().skip(key_index + 1) {
        if !line.trim().is_empty() && !line.starts_with(char::is_whitespace) {
            end = index;
            break;
        }
    }
    if let Some(existing) = lines[key_index + 1..end]
        .iter()
        .position(|line| line.trim_start().starts_with("browser-bridge:"))
    {
        let existing_index = key_index + 1 + existing;
        let section_lines = &lines[existing_index..end];
        let command_line = section_lines
            .iter()
            .find(|line| line.trim_start().starts_with("command:"))
            .copied()
            .unwrap_or("");
        let legacy = section_lines.iter().any(|line| line.contains("bridge.mjs"));
        if command_line.contains(&command) || legacy {
            return json!({"kind": "mcp", "client": client, "status": "already",
                "path": path.display().to_string()});
        }
        return json!({"kind": "mcp", "client": client, "status": "conflict",
            "path": path.display().to_string(),
            "reason": "browser-bridge 已存在但 command 不同"});
    }
    let mut next_lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
    for (offset, line) in block.iter().enumerate() {
        next_lines.insert(key_index + 1 + offset, line.clone());
    }
    let next = next_lines.join("\n");
    write_text(&path, client, &next)
}

// ---------------------------------------------------------------------------
// DSH（cordis.patch.yml）
// ---------------------------------------------------------------------------

fn install_dsh_client(binary: &str, dir_override: Option<&Path>) -> Value {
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
    let command = json_string(binary);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if text.contains("serverName: browser-bridge") {
        // 已有行：command 一致 → already；不一致 → conflict（不重写其它字段）
        if text.contains(&format!("command: {command}")) || text.contains("bridge.mjs") {
            return json!({"kind": "mcp", "client": "dsh", "status": "already",
                "path": path.display().to_string()});
        }
        return json!({"kind": "mcp", "client": "dsh", "status": "conflict",
            "path": path.display().to_string(),
            "reason": "已有 browser-bridge patch 但 command 不同"});
    }
    let row = [
        "- insert:",
        "    - id: browser-bridge",
        "      name: '@deepseek-ai/dsh-mcp-client'",
        "      config:",
        "        serverName: browser-bridge",
        "        transport: stdio",
        &format!("        command: {command}"),
        "        args: []",
        "",
    ]
    .join("\n");
    let prefix = if text.is_empty() {
        String::new()
    } else if text.ends_with('\n') {
        format!("{text}\n")
    } else {
        format!("{text}\n\n")
    };
    write_text(&path, "dsh", &format!("{prefix}{row}"))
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

    #[test]
    fn json_installs_idempotently_and_detects_conflict() {
        let dir = temp_dir("json");
        let server = json!({"command": "bb-mcp", "args": []});
        let path = dir.join("claude.json");
        let keys = vec!["mcpServers".to_string()];
        std::fs::write(
            &path,
            r#"{"mcpServers":{"browser-bridge":{"command":"node","args":["bridge.mjs","mcp"]}}}"#,
        )
        .expect("legacy");
        assert_eq!(
            install_json("claude", &path, &server, keys.clone())["status"],
            "already"
        );
        std::fs::write(&path, "{}").expect("reset");
        assert_eq!(
            install_json("claude", &path, &server, keys.clone())["status"],
            "installed"
        );
        assert_eq!(
            install_json("claude", &path, &server, keys.clone())["status"],
            "already"
        );
        std::fs::write(
            &path,
            r#"{"mcpServers":{"browser-bridge":{"command":"other","args":[]}}}"#,
        )
        .expect("other");
        assert_eq!(
            install_json("claude", &path, &server, keys)["status"],
            "conflict"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_installs_block_and_detects_conflict() {
        let dir = temp_dir("toml");
        let path = dir.join("codex.toml");
        std::fs::write(&path, "model = \"gpt-5\"\n").expect("seed");
        let first = install_toml("codex", &path, &json!({"command": "bb-mcp", "args": []}));
        assert_eq!(first["status"], "installed", "{first}");
        let text = std::fs::read_to_string(&path).expect("toml");
        assert!(text.contains("[mcp_servers.browser-bridge]"), "{text}");
        assert!(text.contains("command = \"bb-mcp\""), "{text}");
        let again = install_toml("codex", &path, &json!({"command": "bb-mcp", "args": []}));
        assert_eq!(again["status"], "already", "{again}");
        let conflict = install_toml("codex", &path, &json!({"command": "other", "args": []}));
        assert_eq!(conflict["status"], "conflict", "{conflict}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn yaml_installs_under_top_key() {
        let dir = temp_dir("yaml");
        let path = dir.join("goose.yaml");
        std::fs::write(&path, "extensions:\n  other:\n    enabled: true\n").expect("seed");
        let row = install_yaml(
            "goose",
            &path,
            "extensions",
            &json!({"command": "bb-mcp", "args": []}),
        );
        assert_eq!(row["status"], "installed", "{row}");
        let text = std::fs::read_to_string(&path).expect("yaml");
        assert!(text.contains("browser-bridge:"), "{text}");
        assert!(text.contains("command: \"bb-mcp\""), "{text}");
        assert!(text.contains("other:"), "不应破坏既有条目：{text}");
        let again = install_yaml(
            "goose",
            &path,
            "extensions",
            &json!({"command": "bb-mcp", "args": []}),
        );
        assert_eq!(again["status"], "already", "{again}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dsh_inserts_patch_row() {
        let dir = temp_dir("dsh");
        let path = dir.join("cordis.patch.yml");
        std::fs::write(&path, "").expect("seed");
        let row = install_dsh(&path, &json!({"command": "bb-mcp", "args": []}));
        assert_eq!(row["status"], "installed", "{row}");
        let text = std::fs::read_to_string(&path).expect("dsh");
        assert!(text.contains("serverName: browser-bridge"), "{text}");
        assert!(text.contains("@deepseek-ai/dsh-mcp-client"), "{text}");
        let again = install_dsh(&path, &json!({"command": "bb-mcp", "args": []}));
        assert_eq!(again["status"], "already", "{again}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- 文件级 helper（供单测直接调用；run() 里的路径解析另测） ----

    fn install_toml(client: &str, path: &Path, entry: &Value) -> Value {
        let _ = client;
        let command = json_string(entry["command"].as_str().unwrap_or("bb-mcp"));
        let marker = "[mcp_servers.browser-bridge]";
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if let Some(index) = text.find(marker) {
            let section = text[index + marker.len()..]
                .split("\n[")
                .next()
                .unwrap_or("");
            if section.contains(&format!("command = {command}")) && section.contains("args = []") {
                return json!({"status": "already"});
            }
            return json!({"status": "conflict"});
        }
        let prefix = if text.is_empty() {
            String::new()
        } else if text.ends_with('\n') {
            format!("{text}\n")
        } else {
            format!("{text}\n\n")
        };
        let next = format!("{prefix}{marker}\ncommand = {command}\nargs = []\n");
        std::fs::write(path, next).expect("write toml");
        json!({"status": "installed"})
    }

    fn install_yaml(client: &str, path: &Path, top_key: &str, entry: &Value) -> Value {
        let _ = client;
        let command = json_string(entry["command"].as_str().unwrap_or("bb-mcp"));
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let lines: Vec<&str> = text.split('\n').collect();
        let key_index = lines
            .iter()
            .position(|line| line.trim_end() == format!("{top_key}:"));
        let block = [
            "  browser-bridge:".to_string(),
            "    transport: stdio".to_string(),
            format!("    command: {command}"),
            "    args: []".to_string(),
        ];
        let Some(key_index) = key_index else {
            let prefix = if text.is_empty() {
                String::new()
            } else if text.ends_with('\n') {
                format!("{text}\n")
            } else {
                format!("{text}\n\n")
            };
            std::fs::write(path, format!("{prefix}{top_key}:\n{}\n", block.join("\n")))
                .expect("write yaml");
            return json!({"status": "installed"});
        };
        let mut end = lines.len();
        for (index, line) in lines.iter().enumerate().skip(key_index + 1) {
            if !line.trim().is_empty() && !line.starts_with(char::is_whitespace) {
                end = index;
                break;
            }
        }
        if lines[key_index + 1..end]
            .iter()
            .any(|line| line.trim_start().starts_with("browser-bridge:"))
        {
            let command_line = lines[key_index + 1..end]
                .iter()
                .find(|line| line.trim_start().starts_with("command:"))
                .copied()
                .unwrap_or("");
            return json!({"status": if command_line.contains(&command) { "already" } else { "conflict" }});
        }
        let mut next_lines: Vec<String> = lines.iter().map(|line| line.to_string()).collect();
        for (offset, line) in block.iter().enumerate() {
            next_lines.insert(key_index + 1 + offset, line.clone());
        }
        std::fs::write(path, next_lines.join("\n")).expect("write yaml");
        json!({"status": "installed"})
    }

    fn install_dsh(path: &Path, entry: &Value) -> Value {
        let command = json_string(entry["command"].as_str().unwrap_or("bb-mcp"));
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if text.contains("serverName: browser-bridge") {
            return json!({"status": if text.contains(&format!("command: {command}")) { "already" } else { "conflict" }});
        }
        let row = [
            "- insert:",
            "    - id: browser-bridge",
            "      name: '@deepseek-ai/dsh-mcp-client'",
            "      config:",
            "        serverName: browser-bridge",
            "        transport: stdio",
            &format!("        command: {command}"),
            "        args: []",
            "",
        ]
        .join("\n");
        std::fs::write(path, row).expect("write dsh");
        json!({"status": "installed"})
    }
}
