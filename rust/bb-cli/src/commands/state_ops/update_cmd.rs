//! `update`：发布清单校验 / 版本检查 / 暂存 / 升级状态 / 安装回滚。
//!
//! 子命令：
//! - 无子命令：读 `<home>/update-state.json` 的 auto 配置并输出；
//! - `state` / `auto`：读取或写入升级状态（`auto --enable/--disable`）；
//! - `latest`：读发布清单（默认 `--source` 远端地址，支持本地文件 / `file://` / http(s)），
//!   输出 `{current, latest, artifact, upToDate}`；
//! - `check`（`--check` 别名）：校验本地发布清单（默认仓库 `dist/release.json`）与签名；
//! - `verify`：校验 `--source` 指定的清单，缺省时同样校验本地清单；
//! - `stage`：带 `--dir` 时按清单落盘到 staging 目录并写 `staged.json`；否则沿用旧缓存暂存；
//! - `fetch` / `install` / `rollback` / `apply` / `migrate`：清单拉取、安装、回滚与布局迁移。

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

use super::update_state;

const DEFAULT_SOURCE: &str =
    "https://github.com/iorl566/bridgedeck/releases/latest/download/release.json";
const MISSING_MANIFEST_NOTE: &str = "未找到发布清单（先运行 node tools/release.mjs）";

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let sub = resolve_subcommand(args);
    match sub.as_str() {
        "" => print_auto(args),
        "state" => print_state(args),
        "auto" => auto(args),
        "latest" => latest(args),
        "check" => manifest_check(args, false),
        "verify" => manifest_check(args, true),
        "stage" => {
            if args.flags.text("dir").is_some() {
                stage_dir(args)
            } else {
                stage_legacy(args)
            }
        }
        "install" => super::update_install::install(args),
        "rollback" => {
            if args.flags.text("backup").is_some() {
                super::update_install::rollback_staging(args)
            } else {
                super::update_install::rollback(args)
            }
        }
        "apply" => {
            if args.flags.text("staging").is_some() {
                super::update_install::apply_staging(args)
            } else {
                super::update_install::apply(args)
            }
        }
        "migrate" => super::update_install::migrate(args),
        "fetch" => super::update_install::fetch(args),
        other => Err(ArgError::new(format!(
            "update 只支持 latest|check|state|auto|verify|stage|install|rollback|apply|migrate|fetch；不认识 '{other}'"
        ))),
    }
}

/// 子命令解析：`--check` 是 `check` 的别名；无子命令但带 `--source` 时保持旧的 `latest` 语义。
fn resolve_subcommand(args: &Args) -> String {
    if let Some(first) = args.command_args().first() {
        return first.clone();
    }
    if args.flags.enabled("check") {
        return "check".to_string();
    }
    if args.flags.text("source").is_some() {
        return "latest".to_string();
    }
    String::new()
}

fn print_auto(args: &Args) -> Result<i32, ArgError> {
    let state = read_state();
    let auto = state
        .get("auto")
        .cloned()
        .unwrap_or_else(|| json!({"enabled": false}));
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": {"auto": auto}}));
    } else if !args.quiet {
        println!(
            "{}",
            serde_json::to_string_pretty(&auto).unwrap_or_default()
        );
    }
    Ok(0)
}

fn print_state(args: &Args) -> Result<i32, ArgError> {
    let state = read_state();
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": {"state": state}}));
    } else if !args.quiet {
        println!(
            "{}",
            serde_json::to_string_pretty(&state).unwrap_or_default()
        );
    }
    Ok(0)
}

/// `update auto`：`--enable` 写入自动检查配置，`--disable` 关闭，缺省打印当前配置。
fn auto(args: &Args) -> Result<i32, ArgError> {
    if args.flags.enabled("disable") {
        let mut current = read_state();
        let mut auto = current
            .get_mut("auto")
            .map(Value::take)
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        auto["enabled"] = json!(false);
        auto["updatedAt"] = json!(update_state::iso_now());
        write_state_patch(&json!({"auto": auto.clone()}));
        if args.json {
            output::emit_page_success("update", &json!({"ok": true, "result": {"auto": auto}}));
        } else if !args.quiet {
            println!("自动更新检查已关闭");
        }
        return Ok(0);
    }
    if args.flags.enabled("enable") {
        let Some(source) = args.flags.text("source") else {
            return Err(ArgError::new(
                "update auto --enable 需要 --source <https URL>",
            ));
        };
        let interval_ms = match args.flags.text("interval") {
            Some(text) => crate::args::parse_duration_ms(text)?
                .unwrap_or(6 * 60 * 60 * 1000)
                .max(60_000),
            None => 6 * 60 * 60 * 1000,
        };
        let auto = json!({
            "enabled": true,
            "source": source,
            "key": args
                .flags
                .text("key")
                .map(|value| json!(resolve(value).display().to_string()))
                .unwrap_or(Value::Null),
            "intervalMs": interval_ms,
            "download": args.flags.enabled("download"),
            "apply": args.flags.enabled("apply"),
            "applyTarget": args
                .flags
                .text("target")
                .map(|value| json!(resolve(value).display().to_string()))
                .unwrap_or(Value::Null),
            "updatedAt": update_state::iso_now(),
        });
        write_state_patch(&json!({"auto": auto.clone()}));
        if args.json {
            output::emit_page_success("update", &json!({"ok": true, "result": {"auto": auto}}));
        } else if !args.quiet {
            println!(
                "自动更新检查已开启：{}（每 {} 分钟）",
                auto["source"].as_str().unwrap_or(""),
                interval_ms / 60_000
            );
        }
        return Ok(0);
    }
    print_auto(args)
}

fn latest(args: &Args) -> Result<i32, ArgError> {
    let source = args
        .flags
        .text("source")
        .unwrap_or(DEFAULT_SOURCE)
        .to_string();
    let manifest = match fetch_manifest(&source) {
        Ok(manifest) => manifest,
        Err(message) => {
            if args.json {
                output::emit_page_success(
                    "update",
                    &json!({"ok": false, "error": {"code": "E_DAEMON", "message": message}}),
                );
            } else {
                output::print_text_error("E_DAEMON", &message);
            }
            return Ok(1);
        }
    };
    let latest = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if latest.is_empty() {
        return Err(ArgError::new("更新清单缺少 version"));
    }
    let current = env!("CARGO_PKG_VERSION");
    let suffix = if cfg!(windows) { ".zip" } else { ".tar.gz" };
    let platform = if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    let needle = format!("-{platform}-{arch}{suffix}");
    let artifact = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .and_then(|rows| {
            rows.iter().find_map(|row| {
                row.get("name")
                    .and_then(Value::as_str)
                    .filter(|name| name.contains(&needle))
                    .map(str::to_string)
            })
        });
    let up_to_date = latest == current;
    if args.json {
        output::emit_page_success(
            "update",
            &json!({
                "ok": true,
                "result": {
                    "current": current,
                    "latest": latest,
                    "artifact": artifact,
                    "upToDate": up_to_date,
                }
            }),
        );
    } else if !args.quiet {
        println!(
            "当前 v{current}，最新 v{latest}{}",
            if up_to_date {
                "（已是最新）"
            } else {
                "（可升级）"
            }
        );
        if let Some(name) = &artifact {
            println!("下载：{name}");
        }
    }
    Ok(0)
}

// ---------------------------------------------------------------------------
// 发布清单定位与校验
// ---------------------------------------------------------------------------

fn resolve(value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    }
}

fn home() -> PathBuf {
    update_state::home()
}

/// 仓库根：从当前目录与可执行文件位置向上找 `dist/release.json`。
///
/// 单文件 `bridge.exe` 在仓库内构建时为 `rust/app/target/release/bridge.exe`，
/// 向上能找到仓库根；安装到其它目录时找不到，调用方回落到当前目录。
fn repo_root() -> Option<PathBuf> {
    let mut starts: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        starts.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            starts.push(dir.to_path_buf());
        }
    }
    for start in starts {
        let mut current = Some(start.as_path());
        while let Some(dir) = current {
            if dir.join("dist").join("release.json").is_file() {
                return Some(dir.to_path_buf());
            }
            current = dir.parent();
        }
    }
    None
}

fn artifact_root() -> PathBuf {
    repo_root().unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
}

fn default_manifest_path() -> PathBuf {
    repo_root()
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
        .join("dist")
        .join("release.json")
}

/// 校验时相对路径的基准（与 Node `verifyRelease` 使用 `REPO_ROOT` 一致）。
fn artifact_source(item: &Value, root: &Path) -> Option<PathBuf> {
    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
    let file = item
        .get("file")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if name.is_empty() {
                String::new()
            } else {
                format!("dist/{name}")
            }
        });
    if file.is_empty() {
        return None;
    }
    let path = PathBuf::from(&file);
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// 清单里的 artifact 展示名：`name` 优先，否则取 `file` 的文件名。
fn artifact_name(item: &Value) -> String {
    if let Some(name) = item
        .get("name")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
    {
        return name.to_string();
    }
    item.get("file")
        .and_then(Value::as_str)
        .and_then(|file| Path::new(file).file_name())
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string()
}

/// 落盘文件名：只取 basename，避免清单里的 `../` 之类的路径穿越。
fn artifact_basename(item: &Value) -> String {
    let raw = artifact_name(item);
    if raw.is_empty() {
        return raw;
    }
    Path::new(&raw)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string()
}

struct ManifestRead {
    manifest: Option<Value>,
    label: String,
    note: Option<String>,
}

fn read_manifest_file(path: &Path) -> ManifestRead {
    let label = path.display().to_string();
    if !path.is_file() {
        return ManifestRead {
            manifest: None,
            label,
            note: Some(MISSING_MANIFEST_NOTE.to_string()),
        };
    }
    match std::fs::read_to_string(path)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str::<Value>(&text).map_err(|error| error.to_string()))
    {
        Ok(manifest) => ManifestRead {
            manifest: Some(manifest),
            label,
            note: None,
        },
        Err(error) => ManifestRead {
            manifest: None,
            label,
            note: Some(format!("发布清单解析失败：{error}")),
        },
    }
}

fn read_manifest_source(source: &str) -> ManifestRead {
    match fetch_manifest(source) {
        Ok(manifest) => ManifestRead {
            manifest: Some(manifest),
            label: source.to_string(),
            note: None,
        },
        Err(message) => ManifestRead {
            manifest: None,
            label: source.to_string(),
            note: Some(format!("未找到发布清单（{message}）")),
        },
    }
}

/// 缺清单时的结果（`ok:true` + `verified:false` + `note`，不是错误信封）。
fn missing_manifest_result(read: &ManifestRead) -> Value {
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "latest": Value::Null,
        "updateAvailable": false,
        "verified": false,
        "manifest": read.label,
        "note": read.note.clone().unwrap_or_else(|| MISSING_MANIFEST_NOTE.to_string()),
    })
}

/// Node `canonicalRelease()` 的字节级复刻（键顺序固定、artifact 按 name 排序）。
fn canonical_release(manifest: &Value) -> String {
    let mut artifacts: Vec<(String, String, u64, String)> = manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|item| {
                    (
                        item.get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        item.get("file")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        item.get("bytes").and_then(Value::as_u64).unwrap_or(0),
                        item.get("sha256")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_lowercase(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    artifacts.sort_by(|left, right| left.0.cmp(&right.0));
    let rows: Vec<String> = artifacts
        .into_iter()
        .map(|(name, file, bytes, sha256)| {
            format!(
                "{{\"name\":{},\"file\":{},\"bytes\":{},\"sha256\":{}}}",
                json_string(&name),
                json_string(&file),
                bytes,
                json_string(&sha256)
            )
        })
        .collect();
    format!(
        "{{\"version\":{},\"artifacts\":[{}]}}",
        json_string(
            manifest
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
        ),
        rows.join(",")
    )
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right) {
        diff |= a ^ b;
    }
    diff == 0
}

/// 读取显式 `--key` 文件（去首尾空白，与 Node `releaseVerifyKey` 一致）。
fn explicit_key(args: &Args) -> Result<Option<String>, String> {
    match args.flags.text("key") {
        Some(path) => std::fs::read_to_string(resolve(path))
            .map(|text| Some(text.trim().to_string()))
            .map_err(|error| format!("读取 --key 失败：{error}")),
        None => Ok(None),
    }
}

/// 清单签名的校验结果（`signature` 字段）。
///
/// - `present`：清单里是否有 signature；
/// - `alg`：签名算法；
/// - `valid` / `verified`：校验结论（`true`/`false`；没有可用密钥时为 `null`）；
/// - `reason`：无法给出结论时的原因。
///
/// `allow_builtin_ed25519` 为真时（`check` / `verify`）没有 `--key` 也会用内置产品公钥；
/// `stage` / `fetch` 只在显式提供密钥时才校验，避免把非产品密钥签的清单误判为无效。
pub(crate) fn signature_info(manifest: &Value, args: &Args, allow_builtin_ed25519: bool) -> Value {
    let Some(signature) = manifest.get("signature") else {
        return json!({
            "present": false,
            "valid": Value::Null,
            "verified": Value::Null,
        });
    };
    let alg = signature.get("alg").and_then(Value::as_str).unwrap_or("");
    let value = signature.get("value").and_then(Value::as_str).unwrap_or("");
    if value.is_empty() {
        return json!({
            "present": true,
            "alg": alg,
            "valid": false,
            "verified": false,
            "reason": "manifest.signature.value 为空",
        });
    }
    match alg {
        "hmac-sha256" => {
            let key = match explicit_key(args) {
                Ok(Some(key)) if !key.is_empty() => key,
                Ok(_) => std::env::var("BRIDGE_RELEASE_KEY")
                    .ok()
                    .map(|key| key.trim().to_string())
                    .filter(|key| !key.is_empty())
                    .unwrap_or_default(),
                Err(reason) => {
                    return json!({
                        "present": true,
                        "alg": alg,
                        "valid": false,
                        "verified": false,
                        "reason": reason,
                    })
                }
            };
            if key.is_empty() {
                return json!({
                    "present": true,
                    "alg": alg,
                    "valid": Value::Null,
                    "verified": Value::Null,
                    "reason": "没有验证密钥（--key 或 BRIDGE_RELEASE_KEY）",
                });
            }
            let expected = crate::sha256::hmac_sha256_hex(
                key.as_bytes(),
                canonical_release(manifest).as_bytes(),
            );
            let passed =
                constant_time_eq(expected.as_bytes(), value.to_ascii_lowercase().as_bytes());
            json!({
                "present": true,
                "alg": alg,
                "valid": passed,
                "verified": passed,
            })
        }
        "ed25519" => {
            let key = match explicit_key(args) {
                Ok(Some(key)) if !key.is_empty() => key,
                Ok(_) if allow_builtin_ed25519 => DEFAULT_RELEASE_PUBLIC_KEY.to_string(),
                Ok(_) => {
                    return json!({
                        "present": true,
                        "alg": alg,
                        "valid": Value::Null,
                        "verified": Value::Null,
                        "reason": "没有验证密钥（--key）",
                    })
                }
                Err(reason) => {
                    return json!({
                        "present": true,
                        "alg": alg,
                        "valid": false,
                        "verified": false,
                        "reason": reason,
                    })
                }
            };
            match verify_ed25519_via_helper(&key, &canonical_release(manifest), value) {
                Ok(passed) => json!({
                    "present": true,
                    "alg": alg,
                    "valid": passed,
                    "verified": passed,
                }),
                Err(reason) => json!({
                    "present": true,
                    "alg": alg,
                    "valid": Value::Null,
                    "verified": Value::Null,
                    "reason": reason,
                }),
            }
        }
        other => json!({
            "present": true,
            "alg": other,
            "valid": false,
            "verified": false,
            "reason": "未知签名算法",
        }),
    }
}

/// 产品发布 Ed25519 公钥（与 `lib/release-public-key.mjs` 同步；轮换时两边一起改）。
const DEFAULT_RELEASE_PUBLIC_KEY: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAiCeI9gdSwC4QhbJStSFADYyeZk7+VVgv9UBvnndcXb0=\n-----END PUBLIC KEY-----";

/// 用 `bridge __remote ed25519-verify` 校验清单签名（ring 只链在助手里，CLI 保持轻量）。
fn verify_ed25519_via_helper(
    key: &str,
    message: &str,
    signature_base64: &str,
) -> Result<bool, String> {
    // Single executable: `bridge __remote ed25519-verify`; old layout: sibling `bb-remote`.
    crate::remote::helper_verify_ed25519(key, message, signature_base64)
}

/// 按清单校验本地 artifact（bytes + sha256），相对路径以 `root` 为基准。
fn verify_artifacts(manifest: &Value, root: &Path) -> Vec<Value> {
    manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|item| {
                    let name = artifact_name(item);
                    let expected_bytes = item.get("bytes").and_then(Value::as_u64);
                    let expected_sha256 = item
                        .get("sha256")
                        .and_then(Value::as_str)
                        .map(|value| value.to_lowercase());
                    let path = artifact_source(item, root);
                    let (bytes, sha256, error) = match path.as_deref().map(std::fs::read) {
                        Some(Ok(content)) => (
                            Some(content.len() as u64),
                            Some(crate::sha256::sha256_hex(&content)),
                            None,
                        ),
                        Some(Err(error)) => (None, None, Some(error.to_string())),
                        None => (None, None, Some("清单缺少 file/name".to_string())),
                    };
                    let ok = bytes.is_some()
                        && bytes == expected_bytes
                        && sha256.as_deref() == expected_sha256.as_deref();
                    let mut row = json!({
                        "name": name,
                        "ok": ok,
                        "bytes": bytes,
                        "expectedBytes": expected_bytes,
                        "sha256": sha256,
                        "expectedSha256": expected_sha256,
                    });
                    if let Some(error) = error {
                        row["error"] = json!(error);
                    }
                    row
                })
                .collect()
        })
        .unwrap_or_default()
}

fn artifacts_verified(artifacts: &[Value]) -> bool {
    !artifacts.is_empty()
        && artifacts
            .iter()
            .all(|row| row["ok"].as_bool() == Some(true))
}

fn print_check_result(result: &Value) {
    let current = result["version"].as_str().unwrap_or("?");
    let latest = result["latest"].as_str().unwrap_or("?");
    let update_available = result["updateAvailable"].as_bool().unwrap_or(false);
    println!(
        "当前版本：{current}，清单版本：{latest}{}",
        if update_available {
            "（有差异）"
        } else {
            "（一致）"
        }
    );
    for row in result["artifacts"].as_array().cloned().unwrap_or_default() {
        let name = row["name"].as_str().unwrap_or("?");
        let bytes = row["bytes"]
            .as_u64()
            .map(|value| format!("{value}B"))
            .unwrap_or_else(|| "缺文件".to_string());
        println!(
            "{} {name}  {bytes}",
            if row["ok"].as_bool() == Some(true) {
                "OK  "
            } else {
                "FAIL"
            }
        );
    }
    if let Some(signature) = result.get("signature") {
        if signature["present"].as_bool() == Some(true) {
            let state = match signature["valid"].as_bool() {
                Some(true) => "有效",
                Some(false) => "无效",
                None => "未校验",
            };
            println!("签名：{state}");
        }
    }
    println!(
        "{}",
        if result["verified"].as_bool() == Some(true) {
            "发布清单校验通过。"
        } else {
            "发布清单校验失败。"
        }
    );
}

/// `update check` / `update verify`：校验发布清单与签名，并记录 `lastCheck`。
///
/// - `check`：默认读本地 `dist/release.json`，缺清单时 `ok:true` + `verified:false` + `note`；
/// - `verify`：`--source` 优先（HTTP(S)/本地文件），缺省读本地清单；
///   校验不通过时 `ok:false`，退出码 1。
fn manifest_check(args: &Args, verify_mode: bool) -> Result<i32, ArgError> {
    let read = match args.flags.text("source") {
        Some(source) if verify_mode => read_manifest_source(source),
        _ => {
            let path = args
                .flags
                .text("manifest")
                .map(resolve)
                .unwrap_or_else(default_manifest_path);
            read_manifest_file(&path)
        }
    };
    let Some(manifest) = read.manifest.clone() else {
        let result = missing_manifest_result(&read);
        if args.json {
            output::emit_page_success("update", &json!({"ok": !verify_mode, "result": result}));
        } else if !args.quiet {
            println!(
                "{}",
                result["note"].as_str().unwrap_or(MISSING_MANIFEST_NOTE)
            );
        }
        return Ok(if verify_mode { 1 } else { 0 });
    };

    let root = artifact_root();
    let artifacts = verify_artifacts(&manifest, &root);
    let verified = artifacts_verified(&artifacts);
    let signature = signature_info(&manifest, args, true);
    let current = env!("CARGO_PKG_VERSION");
    let latest = manifest
        .get("version")
        .and_then(Value::as_str)
        .map(str::to_string);
    let result = json!({
        "version": current,
        "latest": latest,
        "updateAvailable": latest.as_deref() != Some(current),
        "verified": verified,
        "manifest": read.label,
        "artifacts": artifacts,
        "signature": signature,
    });
    let _ = update_state::write_patch(&json!({
        "lastCheck": {
            "manifest": read.label,
            "latest": result["latest"].clone(),
            "verified": verified,
            "signature": signature,
            "at": update_state::iso_now(),
        }
    }));
    if args.json {
        output::emit_page_success(
            "update",
            &json!({
                "ok": if verify_mode { json!(verified) } else { json!(true) },
                "result": result,
            }),
        );
    } else if !args.quiet {
        print_check_result(&result);
    }
    Ok(if verified { 0 } else { 1 })
}

/// `update stage --dir <dir>`：按清单校验后把 artifact 复制到 `<dir>/v<version>` 并写 `staged.json`。
fn stage_dir(args: &Args) -> Result<i32, ArgError> {
    let dir = args
        .flags
        .text("dir")
        .map(resolve)
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    let manifest_path = args
        .flags
        .text("manifest")
        .map(resolve)
        .unwrap_or_else(default_manifest_path);
    let read = read_manifest_file(&manifest_path);
    let Some(manifest) = read.manifest.clone() else {
        let result = missing_manifest_result(&read);
        if args.json {
            output::emit_page_success("update", &json!({"ok": true, "result": result}));
        } else if !args.quiet {
            println!(
                "{}",
                result["note"].as_str().unwrap_or(MISSING_MANIFEST_NOTE)
            );
        }
        return Ok(0);
    };

    let root = artifact_root();
    let artifacts = verify_artifacts(&manifest, &root);
    let verified = artifacts_verified(&artifacts);
    let signature = signature_info(&manifest, args, false);
    let _ = update_state::write_patch(&json!({
        "lastCheck": {
            "manifest": read.label,
            "latest": manifest.get("version").cloned().unwrap_or(Value::Null),
            "verified": verified,
            "signature": signature,
            "at": update_state::iso_now(),
        }
    }));
    if !verified {
        return Ok(fail(
            args,
            "E_RELEASE_INVALID",
            "发布清单校验失败，拒绝 staging",
        ));
    }
    if signature["valid"].as_bool() == Some(false) {
        return Ok(fail(
            args,
            "E_RELEASE_INVALID",
            "发布清单签名无效，拒绝 staging",
        ));
    }

    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_string();
    let target = dir.join(format!("v{version}"));
    let overwrite = args.flags.enabled("overwrite") || args.flags.enabled("force");
    let non_empty = target.is_dir()
        && std::fs::read_dir(&target)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
    if non_empty && !overwrite {
        return Ok(fail(
            args,
            "E_EXISTS",
            &format!(
                "staging 目录已存在非空内容：{}（加 --overwrite 覆盖）",
                target.display()
            ),
        ));
    }
    if let Err(error) = std::fs::create_dir_all(&target) {
        return Ok(fail(
            args,
            "E_UPDATE",
            &format!("创建 staging 目录失败（{}）：{error}", target.display()),
        ));
    }

    let mut staged: Vec<Value> = Vec::new();
    for item in manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let name = artifact_basename(&item);
        if name.is_empty() {
            continue;
        }
        let Some(source) = artifact_source(&item, &root) else {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("artifact 缺少源路径：{name}"),
            ));
        };
        let dest = target.join(&name);
        if let Err(error) = std::fs::copy(&source, &dest) {
            return Ok(fail(
                args,
                "E_NOT_FOUND",
                &format!("复制 artifact 失败（{}）：{error}", source.display()),
            ));
        }
        let content = match std::fs::read(&dest) {
            Ok(content) => content,
            Err(error) => {
                return Ok(fail(
                    args,
                    "E_UPDATE",
                    &format!("staging 后读取失败（{name}）：{error}"),
                ))
            }
        };
        let bytes = content.len() as u64;
        let sha256 = crate::sha256::sha256_hex(&content);
        let expected_bytes = item.get("bytes").and_then(Value::as_u64);
        let expected_sha256 = item
            .get("sha256")
            .and_then(Value::as_str)
            .map(str::to_lowercase);
        if expected_bytes != Some(bytes) || expected_sha256.as_deref() != Some(sha256.as_str()) {
            return Ok(fail(
                args,
                "E_RELEASE_INVALID",
                &format!("staging 后校验失败：{name}"),
            ));
        }
        staged.push(json!({"name": name, "bytes": bytes, "sha256": sha256}));
    }

    let record = json!({
        "version": version,
        "stagedAt": update_state::iso_now(),
        "manifest": read.label,
        "artifacts": staged,
    });
    let record_text = format!(
        "{}\n",
        serde_json::to_string_pretty(&record).unwrap_or_default()
    );
    if let Err(error) = std::fs::write(target.join("staged.json"), record_text) {
        return Ok(fail(
            args,
            "E_UPDATE",
            &format!("写 staged.json 失败：{error}"),
        ));
    }
    let result = json!({
        "version": version,
        "dir": target.display().to_string(),
        "verified": true,
        "artifacts": staged,
    });
    let _ = update_state::write_patch(&json!({
        "lastStage": {
            "version": version,
            "dir": target.display().to_string(),
            "artifacts": staged.len(),
            "at": update_state::iso_now(),
        }
    }));
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": result}));
    } else if !args.quiet {
        println!("已 staging v{version} → {}", target.display());
        for item in staged {
            println!(
                "  {}  {}B  {}…",
                item["name"].as_str().unwrap_or("?"),
                item["bytes"].as_u64().unwrap_or(0),
                item["sha256"]
                    .as_str()
                    .map(|value| &value[..value.len().min(16)])
                    .unwrap_or("")
            );
        }
        println!("注意：仅落盘 staging，不替换当前安装。");
    }
    Ok(0)
}

/// 旧缓存暂存：把 artifact 复制到 `<home>/update-cache` 并写 `update-stage.json`，
/// 供 `update apply`（不带 `--staging`）按安装流程升级。
fn stage_legacy(args: &Args) -> Result<i32, ArgError> {
    let source = args
        .flags
        .text("source")
        .map(str::to_string)
        .unwrap_or_else(|| default_manifest_path().display().to_string());
    let manifest = match fetch_manifest(&source) {
        Ok(manifest) => manifest,
        Err(message) => return Ok(report_failure(args, "stage", &message)),
    };
    let root = artifact_root();
    let artifacts = verify_artifacts(&manifest, &root);
    let verified = artifacts_verified(&artifacts);
    if !verified {
        return Ok(report_failure(
            args,
            "stage",
            "artifact 校验失败，拒绝暂存（先用 update verify 查看差异）",
        ));
    }
    let signature = signature_info(&manifest, args, false);
    if signature["valid"].as_bool() == Some(false) {
        return Ok(fail(
            args,
            "E_RELEASE_INVALID",
            "发布清单签名无效，拒绝 staging",
        ));
    }
    let cache = home().join("update-cache");
    let _ = std::fs::create_dir_all(&cache);
    let mut staged = Vec::new();
    for item in manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let name = artifact_basename(&item);
        if name.is_empty() {
            continue;
        }
        let Some(source_path) = artifact_source(&item, &root) else {
            continue;
        };
        let target = cache.join(&name);
        match std::fs::copy(&source_path, &target) {
            Ok(bytes) => {
                let content = std::fs::read(&target).unwrap_or_default();
                let sha256 = crate::sha256::sha256_hex(&content);
                staged.push(json!({
                    "name": name,
                    "path": target.display().to_string(),
                    "bytes": bytes,
                    "sha256": sha256,
                }));
            }
            Err(error) => {
                return Ok(report_failure(
                    args,
                    "stage",
                    &format!("复制 artifact 失败（{}）：{error}", source_path.display()),
                ))
            }
        }
    }
    let state = json!({
        "at": now_ms(),
        "manifest": source,
        "version": manifest.get("version").cloned().unwrap_or(Value::Null),
        "verified": true,
        "artifacts": staged,
    });
    let state_path = home().join("update-stage.json");
    let temp = state_path.with_extension("json.tmp");
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&state).unwrap_or_default()
    );
    if let Err(error) =
        std::fs::write(&temp, text).and_then(|_| std::fs::rename(&temp, &state_path))
    {
        return Ok(report_failure(
            args,
            "stage",
            &format!("写 update-stage.json 失败：{error}"),
        ));
    }
    let _ = update_state::write_patch(&json!({
        "lastStage": {
            "version": state["version"].clone(),
            "dir": cache.display().to_string(),
            "artifacts": state["artifacts"].as_array().map(Vec::len).unwrap_or(0),
            "at": update_state::iso_now(),
        }
    }));
    if args.json {
        output::emit_page_success("update", &json!({"ok": true, "result": state}));
    } else if !args.quiet {
        println!(
            "已暂存 {} 个 artifact 到 {}（版本 {}）",
            state["artifacts"].as_array().map(Vec::len).unwrap_or(0),
            cache.display(),
            state["version"].as_str().unwrap_or("?")
        );
    }
    Ok(0)
}

/// 运行时错误以错误信封输出（`ok:false` + `error.code`），退出码 1。
fn fail(args: &Args, code: &str, message: &str) -> i32 {
    if args.json {
        output::emit_page_success(
            "update",
            &json!({"ok": false, "error": {"code": code, "message": message}}),
        );
    } else {
        output::print_text_error(code, message);
    }
    1
}

fn report_failure(args: &Args, command: &str, message: &str) -> i32 {
    if args.json {
        output::emit_page_success(
            "update",
            &json!({"ok": false, "error": {"code": "E_DAEMON", "message": message}}),
        );
    } else {
        output::print_text_error("E_DAEMON", message);
    }
    let _ = command;
    1
}

fn now_ms() -> i64 {
    update_state::now_millis()
}

fn read_state() -> Value {
    update_state::read_state().unwrap_or_else(|| json!({}))
}

/// 合并写入 `update-state.json`（`auto` 配置用）。
fn write_state_patch(patch: &Value) {
    let _ = update_state::write_patch(patch);
}

fn fetch_manifest(source: &str) -> Result<Value, String> {
    let text = if let Some(rest) = source.strip_prefix("file://") {
        std::fs::read_to_string(rest).map_err(|error| format!("读取清单失败（{rest}）：{error}"))?
    } else if source.starts_with("http://") || source.starts_with("https://") {
        fetch_http(source)?
    } else {
        std::fs::read_to_string(source)
            .map_err(|error| format!("读取清单失败（{source}）：{error}"))?
    };
    serde_json::from_str(&text).map_err(|error| format!("更新清单不是合法 JSON：{error}"))
}

fn fetch_http(url: &str) -> Result<String, String> {
    // Single executable: `bridge __remote fetch <url>`; old layout: sibling `bb-remote`.
    crate::remote::helper_fetch(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::args;

    fn parse(argv: &[&str]) -> args::Args {
        args::parse(
            &argv
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>(),
        )
        .expect("解析")
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "bb-update-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
        dir
    }

    /// 把 BB_HOME 指向临时目录，避免测试写入用户真实 `~/.browser-bridge`。
    fn with_temp_home<T>(tag: &str, run: impl FnOnce() -> T) -> T {
        let home = temp_dir(&format!("home-{tag}"));
        let previous = std::env::var_os("BB_HOME");
        std::env::set_var("BB_HOME", &home);
        let result = run();
        match previous {
            Some(value) => std::env::set_var("BB_HOME", value),
            None => std::env::remove_var("BB_HOME"),
        }
        let _ = std::fs::remove_dir_all(&home);
        result
    }

    #[test]
    fn default_prints_auto_state_and_exits_zero() {
        let parsed = parse(&["update", "--json"]);
        assert_eq!(super::run(&parsed).expect("update"), 0);
    }

    #[test]
    fn check_alias_routes_to_local_manifest() {
        assert_eq!(
            resolve_subcommand(&parse(&["update", "check", "--json"])),
            "check"
        );
        assert_eq!(
            resolve_subcommand(&parse(&["update", "--check", "--json"])),
            "check"
        );
        assert_eq!(
            resolve_subcommand(&parse(&["update", "latest", "--check"])),
            "latest"
        );
        assert_eq!(resolve_subcommand(&parse(&["update", "--json"])), "");
        assert_eq!(
            resolve_subcommand(&parse(&["update", "--source", "x.json"])),
            "latest"
        );
    }

    #[test]
    fn missing_manifest_reports_note_and_not_error() {
        let dir = temp_dir("missing");
        let missing = dir.join("nope.json");
        let parsed = parse(&[
            "update",
            "check",
            "--manifest",
            missing.to_str().expect("path"),
            "--json",
        ]);
        // 缺清单是正常结果（verified=false + note），不是参数错误。
        assert_eq!(super::run(&parsed).expect("check"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn latest_reads_manifest_from_local_file() {
        let dir = temp_dir("latest");
        let path = dir.join("release.json");
        std::fs::write(
            &path,
            serde_json::to_string(&json!({
                "version": "9.9.9",
                "artifacts": [{"name": "bridgedeck-win32-x64.zip"}],
            }))
            .unwrap(),
        )
        .expect("write");
        let parsed = parse(&["update", "latest", "--source", path.to_str().expect("path")]);
        assert_eq!(super::run(&parsed).expect("latest"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn artifact_verification_detects_tamper() {
        let dir = temp_dir("verify");
        let artifact = dir.join("app.zip");
        std::fs::write(&artifact, b"hello").expect("write");
        let manifest = json!({
            "version": "9.9.9",
            "artifacts": [{
                "name": "app.zip",
                "file": artifact.display().to_string(),
                "bytes": 5,
                "sha256": crate::sha256::sha256_hex(b"hello"),
            }],
        });
        let rows = super::verify_artifacts(&manifest, &dir);
        assert_eq!(rows[0]["ok"], true, "{rows:?}");
        std::fs::write(&artifact, b"tampered").expect("tamper");
        let rows = super::verify_artifacts(&manifest, &dir);
        assert_eq!(rows[0]["ok"], false, "{rows:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_artifacts_resolve_against_root() {
        let dir = temp_dir("root");
        std::fs::create_dir_all(dir.join("dist")).expect("dist");
        std::fs::write(dir.join("dist").join("app.zip"), b"hello").expect("write");
        let manifest = json!({
            "version": "9.9.9",
            "artifacts": [{
                "name": "app.zip",
                "file": "dist/app.zip",
                "bytes": 5,
                "sha256": crate::sha256::sha256_hex(b"hello"),
            }],
        });
        let rows = super::verify_artifacts(&manifest, &dir);
        assert_eq!(rows[0]["ok"], true, "{rows:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hmac_signature_roundtrip_matches_node_canonical_form() {
        let manifest = json!({
            "version": "9.9.9",
            "artifacts": [{
                "name": "app.zip",
                "file": "dist/app.zip",
                "bytes": 5,
                "sha256": "aa",
            }],
        });
        let canonical = super::canonical_release(&manifest);
        assert!(
            canonical.starts_with("{\"version\":\"9.9.9\",\"artifacts\":[{\"name\""),
            "{canonical}"
        );
        let key = "test-secret";
        let signature = crate::sha256::hmac_sha256_hex(key.as_bytes(), canonical.as_bytes());
        let mut signed = manifest.clone();
        signed["signature"] = json!({"alg": "hmac-sha256", "value": signature});
        let dir = temp_dir("key");
        let key_path = dir.join("release.key");
        std::fs::write(&key_path, format!("{key}\n")).expect("key");
        let args = parse(&[
            "update",
            "check",
            "--key",
            key_path.to_str().expect("path"),
            "--json",
        ]);
        let checked = super::signature_info(&signed, &args, true);
        assert_eq!(checked["valid"], true, "{checked}");
        assert_eq!(checked["verified"], true, "{checked}");
        let wrong_path = dir.join("wrong.key");
        std::fs::write(&wrong_path, "wrong").expect("wrong");
        let wrong_args = parse(&[
            "update",
            "check",
            "--key",
            wrong_path.to_str().expect("path"),
            "--json",
        ]);
        let checked = super::signature_info(&signed, &wrong_args, true);
        assert_eq!(checked["valid"], false, "{checked}");
        // 改动 artifact 字节 → 签名不再匹配。
        let mut tampered = signed.clone();
        tampered["artifacts"][0]["bytes"] = json!(6);
        let checked = super::signature_info(&tampered, &args, true);
        assert_eq!(checked["valid"], false, "{checked}");
        // 无密钥时 hmac 不给结论（null），不是伪造的 true。
        let no_key = parse(&["update", "check", "--json"]);
        let checked = super::signature_info(&signed, &no_key, true);
        assert_eq!(checked["present"], true, "{checked}");
        assert!(checked["valid"].is_null(), "{checked}");
        // 未签名清单：present=false。
        let unsigned = super::signature_info(&manifest, &no_key, true);
        assert_eq!(unsigned["present"], false, "{unsigned}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ed25519_bogus_signature_is_not_accepted() {
        let manifest = json!({
            "version": "9.9.9",
            "artifacts": [{"name": "app.zip", "file": "dist/app.zip", "bytes": 1, "sha256": "aa"}],
            "signature": {"alg": "ed25519", "value": "AAAA"},
        });
        let args = parse(&["update", "verify", "--json"]);
        let checked = super::signature_info(&manifest, &args, true);
        // 找得到 bb-remote 时必须给出 false；找不到时如实为 null。
        assert_ne!(checked["verified"], true, "{checked}");
        assert_eq!(checked["alg"], "ed25519", "{checked}");
    }

    #[test]
    fn stage_dir_copies_artifacts_and_rejects_non_empty_target() {
        let root = temp_dir("stage-root");
        let dist = root.join("dist");
        std::fs::create_dir_all(&dist).expect("dist");
        let first = dist.join("a.zip");
        let second = dist.join("b.zip");
        std::fs::write(&first, b"alpha").expect("a");
        std::fs::write(&second, b"bravo").expect("b");
        // 用绝对路径，避免单测的工作目录与仓库根不同时把相对路径解析到别处。
        let manifest = json!({
            "version": "9.9.9",
            "artifacts": [
                {"name": "a.zip", "file": first.display().to_string(), "bytes": 5, "sha256": crate::sha256::sha256_hex(b"alpha")},
                {"name": "b.zip", "file": second.display().to_string(), "bytes": 5, "sha256": crate::sha256::sha256_hex(b"bravo")},
            ],
        });
        let manifest_path = root.join("release.json");
        std::fs::write(
            &manifest_path,
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .expect("manifest");
        let stage_root = temp_dir("stage-out");
        let args = parse(&[
            "update",
            "stage",
            "--manifest",
            manifest_path.to_str().expect("manifest"),
            "--dir",
            stage_root.to_str().expect("dir"),
            "--json",
        ]);
        // 通过 run 走真实分支；结果写入 stdout，这里只验证落盘结果与重复运行的错误码。
        with_temp_home("stage", || {
            assert_eq!(super::run(&args).expect("stage"), 0);
            let target = stage_root.join("v9.9.9");
            assert!(target.join("a.zip").is_file());
            assert!(target.join("b.zip").is_file());
            assert!(target.join("staged.json").is_file());
            let again = parse(&[
                "update",
                "stage",
                "--manifest",
                manifest_path.to_str().expect("manifest"),
                "--dir",
                stage_root.to_str().expect("dir"),
                "--json",
            ]);
            assert_eq!(super::run(&again).expect("stage again"), 1);
            let overwrite = parse(&[
                "update",
                "stage",
                "--manifest",
                manifest_path.to_str().expect("manifest"),
                "--dir",
                stage_root.to_str().expect("dir"),
                "--overwrite",
                "--json",
            ]);
            assert_eq!(super::run(&overwrite).expect("stage overwrite"), 0);
        });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&stage_root);
    }

    #[test]
    fn product_release_public_key_is_spki_pem() {
        assert!(super::DEFAULT_RELEASE_PUBLIC_KEY.contains("BEGIN PUBLIC KEY"));
        assert!(super::DEFAULT_RELEASE_PUBLIC_KEY.contains("END PUBLIC KEY"));
    }

    #[test]
    fn unknown_subcommand_is_usage_error() {
        let parsed = parse(&["update", "nonsense"]);
        let error = super::run(&parsed).expect_err("unknown");
        assert_eq!(error.code, "E_ARG_USAGE");
    }
}
