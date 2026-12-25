//! `install-skill`：把内嵌的 browser-bridge 技能包装进本地 Agent harness。
//!
//! 行为：
//! - `--list` 列出 harness 目标、是否检测到、是否已安装；
//! - 默认装到 dsh，`--harness a,b` / `--all` / `--dir <path>` 选择目标；
//! - 原子安装（临时目录 → 备份旧目录 → rename），`--force` 才覆盖；
//! - 技能内容编译期内嵌（build.rs 生成 `skill_embed.rs`），不依赖仓库目录；
//! - `--source <dir|SKILL.md>` 从文件系统安装。
//!
//! 明确未实现（如实报错，不假装成功）：`--mcp`（MCP 客户端配置）与 `--commands`（斜杠命令包装）。

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

include!(concat!(env!("OUT_DIR"), "/skill_embed.rs"));

/// 技能包版本：与 CLI 版本一致（Node 侧 SKILL_VERSION 来自嵌入产物）。
const SKILL_VERSION: &str = PRODUCT_VERSION;

/// 内嵌技能文件（相对路径 → 内容）。
pub(super) fn embedded_files() -> Vec<(String, String)> {
    SKILL_FILES
        .iter()
        .map(|(rel, content)| ((*rel).to_string(), (*content).to_string()))
        .collect()
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn dsh_skills_root() -> PathBuf {
    std::env::var_os("DSH_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".dsh"))
        .join("skills")
}

/// 与 Node `SKILL_TARGETS` 一致的 harness 目标（Windows 路径）。
pub(super) fn targets() -> Vec<(&'static str, PathBuf)> {
    let home = home_dir();
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    vec![
        ("dsh", dsh_skills_root().join("browser-bridge")),
        (
            "claude-code",
            home.join(".claude").join("skills").join("browser-bridge"),
        ),
        (
            "claude",
            home.join(".claude").join("skills").join("browser-bridge"),
        ),
        (
            "claude-code-internal",
            home.join(".claude-internal")
                .join("skills")
                .join("browser-bridge"),
        ),
        (
            "codex",
            home.join(".agents").join("skills").join("browser-bridge"),
        ),
        (
            "codex-internal",
            home.join(".codex-internal")
                .join("skills")
                .join("browser-bridge"),
        ),
        (
            "cursor",
            home.join(".cursor").join("skills").join("browser-bridge"),
        ),
        (
            "codebuddy",
            home.join(".codebuddy")
                .join("skills")
                .join("browser-bridge"),
        ),
        (
            "workbuddy",
            home.join(".workbuddy")
                .join("skills")
                .join("browser-bridge"),
        ),
        (
            "openclaw",
            home.join(".openclaw").join("skills").join("browser-bridge"),
        ),
        (
            "openclaw-internal",
            home.join(".openclaw-internal")
                .join("skills")
                .join("browser-bridge"),
        ),
        (
            "qoder",
            home.join(".qoder").join("skills").join("browser-bridge"),
        ),
        (
            "qoder-cn",
            home.join(".qoder-cn").join("skills").join("browser-bridge"),
        ),
        (
            "pi",
            home.join(".pi")
                .join("agent")
                .join("skills")
                .join("browser-bridge"),
        ),
        (
            "hermes",
            local.join("hermes").join("skills").join("browser-bridge"),
        ),
        (
            "kimi-code",
            home.join(".kimi-code")
                .join("skills")
                .join("browser-bridge"),
        ),
    ]
}

fn target_dir(name: &str) -> Option<PathBuf> {
    targets()
        .into_iter()
        .find(|(id, _)| *id == name)
        .map(|(_, path)| path)
}

fn detected(path: &Path) -> bool {
    // harness 根目录存在：<root>/<...>/<harness>/skills/browser-bridge → root = path 的上两级
    path.parent()
        .and_then(Path::parent)
        .map(|root| root.exists())
        .unwrap_or(false)
}

fn installed(path: &Path) -> bool {
    path.join("SKILL.md").exists()
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, value) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = String::with_capacity(64);
    for word in state {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

/// 原子安装一组文件到 `target`；已存在且 `force=false` 时返回 `Ok(None)`。
pub(super) fn install_files(
    target: &Path,
    files: &BTreeMap<String, String>,
    force: bool,
) -> Result<Option<Value>, ArgError> {
    let parent = target
        .parent()
        .ok_or_else(|| ArgError::new(format!("目标路径不合法：{}", target.display())))?;
    fs::create_dir_all(parent)
        .map_err(|error| ArgError::new(format!("创建 {} 失败：{error}", parent.display())))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".bb-skill-{}-{stamp}", std::process::id()));
    let result = (|| -> Result<Option<Value>, ArgError> {
        fs::create_dir_all(&temp)
            .map_err(|error| ArgError::new(format!("创建临时目录失败：{error}")))?;
        let mut hashes = serde_json::Map::new();
        for (rel, content) in files {
            let to = temp.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            if let Some(dir) = to.parent() {
                fs::create_dir_all(dir).map_err(|error| {
                    ArgError::new(format!("创建 {} 失败：{error}", dir.display()))
                })?;
            }
            let mut file = fs::File::create(&to)
                .map_err(|error| ArgError::new(format!("写入 {} 失败：{error}", to.display())))?;
            file.write_all(content.as_bytes())
                .map_err(|error| ArgError::new(format!("写入 {} 失败：{error}", to.display())))?;
            hashes.insert(rel.clone(), Value::String(sha256_hex(content.as_bytes())));
        }
        let manifest = json!({
            "name": "BridgeDeck skill",
            "version": SKILL_VERSION,
            "source": "embedded",
            "installedAt": now_iso8601(),
            "files": hashes,
        });
        fs::write(
            temp.join(".bridge-skill.json"),
            serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
        )
        .map_err(|error| ArgError::new(format!("写 manifest 失败：{error}")))?;
        if target.exists() {
            if !force {
                return Ok(None);
            }
            let backup = parent.join(format!(
                "{}.bak-{stamp}",
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| "skill".to_string())
            ));
            fs::rename(target, &backup).map_err(|error| {
                ArgError::new(format!("备份 {} 失败：{error}", target.display()))
            })?;
            match fs::rename(&temp, target) {
                Ok(()) => {
                    let _ = fs::remove_dir_all(&backup);
                }
                Err(error) => {
                    let _ = fs::rename(&backup, target);
                    return Err(ArgError::new(format!(
                        "安装到 {} 失败：{error}",
                        target.display()
                    )));
                }
            }
        } else {
            fs::rename(&temp, target).map_err(|error| {
                ArgError::new(format!("安装到 {} 失败：{error}", target.display()))
            })?;
        }
        Ok(Some(manifest))
    })();
    if temp.exists() {
        let _ = fs::remove_dir_all(&temp);
    }
    result
}

fn now_iso8601() -> String {
    // 不引入时间库：用 SystemTime 换算 ISO-8601 UTC（毫秒精度足够）。
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let millis = now.subsec_millis();
    let days = secs / 86_400;
    let mut remaining = secs % 86_400;
    let hour = remaining / 3_600;
    remaining %= 3_600;
    let minute = remaining / 60;
    let second = remaining % 60;
    // civil_from_days（Howard Hinnant 算法）
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn read_source(path: &Path) -> Result<BTreeMap<String, String>, ArgError> {
    let mut files = BTreeMap::new();
    if path.is_file() {
        let text = fs::read_to_string(path)
            .map_err(|error| ArgError::new(format!("读取 {} 失败：{error}", path.display())))?;
        files.insert("SKILL.md".to_string(), text);
        return Ok(files);
    }
    if !path.is_dir() {
        return Err(ArgError::new(format!(
            "--source 不存在：{}",
            path.display()
        )));
    }
    fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<String, String>) -> Result<(), ArgError> {
        let entries = fs::read_dir(dir)
            .map_err(|error| ArgError::new(format!("读取 {} 失败：{error}", dir.display())))?;
        for entry in entries.flatten() {
            let entry_path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" {
                continue;
            }
            if entry_path.is_dir() {
                walk(&entry_path, base, out)?;
                continue;
            }
            let text = fs::read_to_string(&entry_path).map_err(|error| {
                ArgError::new(format!("读取 {} 失败：{error}", entry_path.display()))
            })?;
            let rel = entry_path
                .strip_prefix(base)
                .unwrap_or(&entry_path)
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, text);
        }
        Ok(())
    }
    walk(path, path, &mut files)?;
    Ok(files)
}

pub fn run(args: &Args) -> Result<i32, ArgError> {
    if args.flags.enabled("commands") {
        return Err(ArgError::unsupported(
            "install-skill --commands（斜杠命令包装）尚未实现；请手动创建命令包装",
        ));
    }
    if args.flags.enabled("list") {
        let rows: Vec<Value> = targets()
            .into_iter()
            .map(|(name, path)| {
                json!({
                    "harness": name,
                    "path": path.display().to_string(),
                    "detected": detected(&path),
                    "installed": installed(&path),
                })
            })
            .collect();
        if args.json {
            output::emit_page_success(
                "install-skill",
                &json!({"ok": true, "result": {"harnesses": rows, "skillVersion": SKILL_VERSION, "embedded": true}}),
            );
        } else if !args.quiet {
            for row in &rows {
                let name = row["harness"].as_str().unwrap_or("");
                let path = row["path"].as_str().unwrap_or("");
                let detected_text = if row["detected"].as_bool().unwrap_or(false) {
                    "已检测"
                } else {
                    "未检测"
                };
                let installed_text = if row["installed"].as_bool().unwrap_or(false) {
                    " · 已安装"
                } else {
                    ""
                };
                println!("{name}  {detected_text}{installed_text}  →  {path}");
            }
        }
        return Ok(0);
    }
    if args.positionals.len() > 1 {
        return Err(ArgError::new(
            "install-skill 用法：install-skill [--list] [--harness a,b] [--all] [--dir <path>] [--source <path>] [--force] [--json]",
        ));
    }

    let files = match args.flags.text("source") {
        Some(source) => read_source(Path::new(source))?,
        None => {
            let mut map = BTreeMap::new();
            for (rel, content) in embedded_files() {
                map.insert(rel, content);
            }
            map
        }
    };
    let embedded = args.flags.text("source").is_none();
    let force = args.flags.enabled("force");

    let selected: Vec<(&'static str, PathBuf)> = if let Some(dir) = args.flags.text("dir") {
        vec![("dir", PathBuf::from(dir))]
    } else if args.flags.enabled("all") {
        targets()
            .into_iter()
            .filter(|(_, path)| detected(path))
            .collect()
    } else if let Some(harness) = args.flags.text("harness") {
        let requested: Vec<&str> = harness
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .collect();
        let mut selected = Vec::new();
        for name in requested {
            let path = target_dir(name).ok_or_else(|| {
                ArgError::new(format!(
                    "--harness 只能是 {}",
                    targets()
                        .iter()
                        .map(|(id, _)| *id)
                        .collect::<Vec<_>>()
                        .join("|")
                ))
            })?;
            let id = targets()
                .into_iter()
                .find(|(_, candidate)| *candidate == path)
                .map(|(id, _)| id)
                .unwrap_or("dir");
            selected.push((id, path));
        }
        selected
    } else {
        let path = target_dir("dsh").expect("dsh 目标必须存在");
        vec![("dsh", path)]
    };

    let mut results = Vec::new();
    for (name, target) in selected {
        // 与 Node 一致：目标已安装且未 --force 时直接跳过，不创建临时目录
        // （目标父目录可能不可写，先探测再写才不会把 skipped 变成 E_ARG_USAGE）。
        if !force && installed(&target) {
            if !args.json && !args.quiet {
                println!("已存在，跳过（--force 覆盖）：{}", target.display());
            }
            results.push(json!({
                "kind": "skill",
                "harness": name,
                "path": target.display().to_string(),
                "status": "skipped",
            }));
            continue;
        }
        match install_files(&target, &files, force)? {
            Some(manifest) => {
                let count = manifest["files"]
                    .as_object()
                    .map(|map| map.len())
                    .unwrap_or(0);
                if !args.json && !args.quiet {
                    println!("已安装 skill → {}（{count} 个文件）", target.display());
                }
                results.push(json!({
                    "kind": "skill",
                    "harness": name,
                    "path": target.display().to_string(),
                    "status": "installed",
                    "files": count,
                    "manifest": manifest["version"],
                }));
            }
            None => {
                if !args.json && !args.quiet {
                    println!("已存在，跳过（--force 覆盖）：{}", target.display());
                }
                results.push(json!({
                    "kind": "skill",
                    "harness": name,
                    "path": target.display().to_string(),
                    "status": "skipped",
                }));
            }
        }
        // `--mcp`：同时给该 harness 写 MCP 配置（单文件命令 `bridge.exe mcp`；旧布局写 `bb-mcp`）。
        if args.flags.enabled("mcp") {
            let row = super::mcp_install::configure_for_skill(name);
            if !args.json && !args.quiet {
                println!(
                    "MCP {} → {}（{}）",
                    row["harness"].as_str().unwrap_or(name),
                    row["path"].as_str().unwrap_or("-"),
                    row["status"].as_str().unwrap_or("?")
                );
            }
            results.push(row);
        }
    }
    let failed = results
        .iter()
        .any(|row| matches!(row["status"].as_str(), Some("conflict") | Some("error")));
    if args.json {
        output::emit_page_success(
            "install-skill",
            &json!({"ok": !failed, "result": {"results": results, "skillVersion": SKILL_VERSION, "embedded": embedded}}),
        );
    }
    Ok(if failed { 1 } else { 0 })
}
