//! `update`：发布清单读取 / 版本检查 / 升级状态 / 安装回滚。
//!
//! 子命令：
//! - 无子命令 / `state` / `auto`：读 `<home>/update-state.json` 并输出；
//! - `latest` / `check`：读发布清单（`--source`，支持本地文件 / `file://` / http(s)），
//!    输出 `{current, latest, artifact, upToDate}`；
//! - `verify` / `fetch` / `stage` / `install` / `rollback` / `apply`：清单校验、下载、暂存、
//!    安装与回滚。

use serde_json::{json, Value};

use crate::args::{ArgError, Args};
use crate::output;

const DEFAULT_SOURCE: &str =
    "https://github.com/iorl566/bridgedeck/releases/latest/download/release.json";

pub fn run(args: &Args) -> Result<i32, ArgError> {
    let sub = args
        .command_args()
        .first()
        .map(|value| value.to_string())
        .unwrap_or_default();
    let sub = if sub.is_empty() && args.flags.text("source").is_none() {
        String::new()
    } else if sub.is_empty() {
        "latest".to_string()
    } else {
        sub
    };
    let state_path = home().join("update-state.json");
    match sub.as_str() {
        "" => {
            let state = read_state(&state_path);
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
        "state" => {
            let state = read_state(&state_path);
            if args.json {
                output::emit_page_success(
                    "update",
                    &json!({"ok": true, "result": {"state": state}}),
                );
            } else if !args.quiet {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&state).unwrap_or_default()
                );
            }
            Ok(0)
        }
        "auto" => {
            let state = read_state(&state_path);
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
        "latest" | "check" => latest(args),
        "verify" => verify(args),
        "stage" => stage(args),
        "install" => super::update_install::install(args),
        "rollback" => super::update_install::rollback(args),
        "apply" => super::update_install::apply(args),
        "fetch" => super::update_install::fetch(args),
        other => Err(ArgError::new(format!(
            "update 只支持 latest|check|state|auto|verify|stage|install|rollback|apply|fetch；不认识 '{other}'"
        ))),
    }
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

/// 解析清单里的 artifact 源路径（相对当前目录；Node 相对 REPO_ROOT）。
fn artifact_path(item: &Value) -> Option<std::path::PathBuf> {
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
    let path = std::path::PathBuf::from(&file);
    Some(if path.is_absolute() {
        path
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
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

/// 校验清单签名（hmac-sha256 可本地验；ed25519 需要 Node CLI 的内置公钥）。
fn verify_signature(manifest: &Value, args: &Args) -> Value {
    let Some(signature) = manifest.get("signature") else {
        return json!({"present": false});
    };
    let alg = signature.get("alg").and_then(Value::as_str).unwrap_or("");
    let value = signature.get("value").and_then(Value::as_str).unwrap_or("");
    if value.is_empty() {
        return json!({"present": false, "reason": "manifest.signature.value 为空"});
    }
    match alg {
        "hmac-sha256" => {
            let key = args
                .flags
                .text("key")
                .map(|path| {
                    std::fs::read_to_string(path)
                        .map(|text| text.trim().to_string())
                        .unwrap_or_default()
                })
                .or_else(|| std::env::var("BRIDGE_RELEASE_KEY").ok())
                .unwrap_or_default();
            if key.is_empty() {
                return json!({"present": true, "alg": alg, "verified": Value::Null,
                    "reason": "没有验证密钥（--key 或 BRIDGE_RELEASE_KEY）"});
            }
            let expected = crate::sha256::hmac_sha256_hex(
                key.as_bytes(),
                canonical_release(manifest).as_bytes(),
            );
            let verified = expected == value.to_lowercase();
            json!({"present": true, "alg": alg, "verified": verified})
        }
        "ed25519" => {
            // 公钥：--key 文件优先，否则用内置产品发布公钥（与 lib/release-public-key.mjs 同步）。
            let key = match args.flags.text("key") {
                Some(path) => match std::fs::read_to_string(path) {
                    Ok(text) => text.trim().to_string(),
                    Err(error) => {
                        return json!({"present": true, "alg": alg, "verified": false,
                            "reason": format!("读取 --key 失败：{error}")})
                    }
                },
                None => DEFAULT_RELEASE_PUBLIC_KEY.to_string(),
            };
            match verify_ed25519_via_helper(&key, &canonical_release(manifest), value) {
                Ok(verified) => json!({"present": true, "alg": alg, "verified": verified}),
                Err(reason) => {
                    json!({"present": true, "alg": alg, "verified": Value::Null, "reason": reason})
                }
            }
        }
        other => {
            json!({"present": true, "alg": other, "verified": false, "reason": "未知签名算法"})
        }
    }
}

/// 产品发布 Ed25519 公钥（与 `lib/release-public-key.mjs` 同步；轮换时两边一起改）。
const DEFAULT_RELEASE_PUBLIC_KEY: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAiCeI9gdSwC4QhbJStSFADYyeZk7+VVgv9UBvnndcXb0=\n-----END PUBLIC KEY-----";

/// 用 `bb-remote ed25519-verify` 校验清单签名（ring 只链在助手里，CLI 保持轻量）。
fn verify_ed25519_via_helper(
    key: &str,
    message: &str,
    signature_base64: &str,
) -> Result<bool, String> {
    let helper = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent().map(|dir| {
                dir.join(if cfg!(windows) {
                    "bb-remote.exe"
                } else {
                    "bb-remote"
                })
            })
        })
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            "找不到 bb-remote 助手（应与 bb-cli 同目录），无法校验 ed25519 签名".to_string()
        })?;
    let dir = home().join("update-cache");
    std::fs::create_dir_all(&dir).map_err(|error| format!("创建缓存目录失败：{error}"))?;
    let stamp = format!("{}-{}", now_ms(), std::process::id());
    let key_path = dir.join(format!("release-key-{stamp}.pem"));
    let msg_path = dir.join(format!("release-canonical-{stamp}.json"));
    std::fs::write(&key_path, key).map_err(|error| format!("写公钥临时文件失败：{error}"))?;
    std::fs::write(&msg_path, message).map_err(|error| format!("写消息临时文件失败：{error}"))?;
    let output = std::process::Command::new(&helper)
        .arg("ed25519-verify")
        .arg(&key_path)
        .arg(&msg_path)
        .arg(signature_base64)
        .stdin(std::process::Stdio::null())
        .output();
    let _ = std::fs::remove_file(&key_path);
    let _ = std::fs::remove_file(&msg_path);
    let output = output.map_err(|error| format!("启动 bb-remote 失败：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "bb-remote 验签失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim() == "ok")
}

/// 按清单校验本地 artifact（bytes + sha256）。
fn verify_artifacts(manifest: &Value) -> Vec<Value> {
    manifest
        .get("artifacts")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|item| {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("");
                    let expected_bytes = item.get("bytes").and_then(Value::as_u64);
                    let expected_sha256 = item
                        .get("sha256")
                        .and_then(Value::as_str)
                        .map(|value| value.to_lowercase());
                    let path = artifact_path(item);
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
                    json!({
                        "name": name,
                        "source": path.as_ref().map(|path| path.display().to_string()),
                        "ok": ok,
                        "bytes": bytes,
                        "expectedBytes": expected_bytes,
                        "sha256": sha256,
                        "expectedSha256": expected_sha256,
                        "error": error,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn verify(args: &Args) -> Result<i32, ArgError> {
    let source = args
        .flags
        .text("source")
        .unwrap_or(DEFAULT_SOURCE)
        .to_string();
    let manifest = match fetch_manifest(&source) {
        Ok(manifest) => manifest,
        Err(message) => return Ok(report_failure(args, "verify", &message)),
    };
    let artifacts = verify_artifacts(&manifest);
    let verified = !artifacts.is_empty()
        && artifacts
            .iter()
            .all(|row| row["ok"].as_bool() == Some(true));
    let signature = verify_signature(&manifest, args);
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
        "manifest": source,
        "artifacts": artifacts,
        "signature": signature,
    });
    if args.json {
        output::emit_page_success("update", &json!({"ok": verified, "result": result}));
    } else if !args.quiet {
        println!(
            "清单 {}：{}（{} 个 artifact）",
            source,
            if verified {
                "校验通过"
            } else {
                "校验失败"
            },
            result["artifacts"].as_array().map(Vec::len).unwrap_or(0)
        );
        for row in result["artifacts"].as_array().cloned().unwrap_or_default() {
            println!(
                "  {} → {}{}",
                row["name"].as_str().unwrap_or("?"),
                if row["ok"].as_bool() == Some(true) {
                    "ok"
                } else {
                    "FAILED"
                },
                row["error"]
                    .as_str()
                    .map(|value| format!("（{value}）"))
                    .unwrap_or_default()
            );
        }
    }
    Ok(if verified { 0 } else { 1 })
}

fn stage(args: &Args) -> Result<i32, ArgError> {
    let source = args
        .flags
        .text("source")
        .unwrap_or(DEFAULT_SOURCE)
        .to_string();
    let manifest = match fetch_manifest(&source) {
        Ok(manifest) => manifest,
        Err(message) => return Ok(report_failure(args, "stage", &message)),
    };
    let artifacts = verify_artifacts(&manifest);
    let verified = !artifacts.is_empty()
        && artifacts
            .iter()
            .all(|row| row["ok"].as_bool() == Some(true));
    if !verified {
        return Ok(report_failure(
            args,
            "stage",
            "artifact 校验失败，拒绝暂存（先用 update verify 查看差异）",
        ));
    }
    let cache = home().join("update-cache");
    let _ = std::fs::create_dir_all(&cache);
    let mut staged = Vec::new();
    for (index, row) in artifacts.iter().enumerate() {
        let name = row["name"].as_str().unwrap_or("artifact");
        let source_path = manifest["artifacts"][index]["file"]
            .as_str()
            .map(|file| {
                let path = std::path::PathBuf::from(file);
                if path.is_absolute() {
                    path
                } else {
                    std::env::current_dir().unwrap_or_default().join(path)
                }
            })
            .or_else(|| artifact_path(&manifest["artifacts"][index]));
        let Some(source_path) = source_path else {
            continue;
        };
        let target = cache.join(name);
        match std::fs::copy(&source_path, &target) {
            Ok(bytes) => {
                let sha256 = crate::sha256::sha256_hex(&std::fs::read(&target).unwrap_or_default());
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
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

fn read_state(path: &std::path::Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or_else(|| json!({}))
}

fn home() -> std::path::PathBuf {
    bb_client::discovery::resolve_home()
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
    let helper = std::env::current_exe()
        .ok()
        .and_then(|exe| {
            exe.parent().map(|dir| {
                dir.join(if cfg!(windows) {
                    "bb-remote.exe"
                } else {
                    "bb-remote"
                })
            })
        })
        .filter(|path| path.is_file())
        .ok_or_else(|| {
            "找不到 bb-remote 助手（应与 bb-cli 同目录），无法下载更新清单".to_string()
        })?;
    let output = std::process::Command::new(helper)
        .arg("fetch")
        .arg(url)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| format!("启动 bb-remote 失败：{error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if detail.is_empty() {
            format!("下载更新清单失败（{}）", url)
        } else {
            detail
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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

    #[test]
    fn default_prints_auto_state_and_exits_zero() {
        let parsed = parse(&["update", "--json"]);
        assert_eq!(super::run(&parsed).expect("update"), 0);
    }

    #[test]
    fn latest_reads_manifest_from_local_file() {
        let dir = std::env::temp_dir().join(format!(
            "bb-update-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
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
        let dir = std::env::temp_dir().join(format!(
            "bb-update-verify-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("dir");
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
        let rows = super::verify_artifacts(&manifest);
        assert_eq!(rows[0]["ok"], true, "{rows:?}");
        std::fs::write(&artifact, b"tampered").expect("tamper");
        let rows = super::verify_artifacts(&manifest);
        assert_eq!(rows[0]["ok"], false, "{rows:?}");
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
        let dir = std::env::temp_dir().join(format!("bb-update-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let key_path = dir.join("release.key");
        std::fs::write(&key_path, key).expect("key");
        let args = parse(&[
            "update",
            "verify",
            "--key",
            key_path.to_str().expect("path"),
        ]);
        let checked = super::verify_signature(&signed, &args);
        assert_eq!(checked["verified"], true, "{checked}");
        let wrong_path = dir.join("wrong.key");
        std::fs::write(&wrong_path, "wrong").expect("wrong");
        let wrong_args = parse(&[
            "update",
            "verify",
            "--key",
            wrong_path.to_str().expect("path"),
        ]);
        let checked = super::verify_signature(&signed, &wrong_args);
        assert_eq!(checked["verified"], false, "{checked}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ed25519_bogus_signature_is_not_accepted() {
        let manifest = json!({
            "version": "9.9.9",
            "artifacts": [{"name": "app.zip", "file": "dist/app.zip", "bytes": 1, "sha256": "aa"}],
            "signature": {"alg": "ed25519", "value": "AAAA"},
        });
        let args = parse(&["update", "verify"]);
        let checked = super::verify_signature(&manifest, &args);
        // 找得到 bb-remote 时必须给出 false；找不到时如实为 null。
        assert_ne!(checked["verified"], true, "{checked}");
        assert_eq!(checked["alg"], "ed25519", "{checked}");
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
