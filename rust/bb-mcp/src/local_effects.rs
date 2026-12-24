//! MCP 本地副作用：上传读取文件、截图/PDF/长截图/下载落盘、HAR 重放读取、
//! trace 输出，以及需要本地 CLI 的视频/离线 HAR 工具。
//!
//! 这些动作在 JS 服务端由 MCP 进程本地读盘/写盘，或启动子进程调用 CLI 完成。
//! 本模块只做同样的事：daemon RPC 之外的本地部分；错误如实返回，不伪造成功。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Map, Value};

use crate::b64;
use crate::config::env_value;
use crate::error::Failure;
use crate::resources::{js_string_of, truthy};
use crate::routing::{prepare_out, OutTarget};
use crate::server::Server;
use crate::tools::Tool;

/// 一次工具调用的执行方式。
#[derive(Debug)]
pub(crate) enum LocalPlanKind {
    /// 调 daemon RPC。
    Rpc {
        method: String,
        params: Value,
        timeout_ms: u64,
    },
    /// 调本地 CLI（单可执行 multicall 的 CLI 角色）。
    Cli { args: Vec<String> },
    /// 路由阶段已得到结果（例如 browser_brief 的多次 RPC）。
    Value(Value),
}

/// daemon RPC 成功后的本地后处理。
#[derive(Debug)]
pub(crate) enum LocalEffect {
    /// 无本地副作用。
    None,
    /// `operation.await` 的 JSON 落盘（`{ok,out,bytes}`）。
    OperationOut(OutTarget),
    /// 截图落盘（dataUrl → 文件 + 结果裁剪）。
    ScreenshotOut {
        out: OutTarget,
        tile_size: Option<Value>,
    },
    /// 长截图恢复落盘。
    LongshotOut(OutTarget),
    /// PDF 落盘。
    PdfOut(OutTarget),
    /// trace 输出：总是去掉结果里的 `trace`，可按 output 写文件。
    TraceOut { output: Option<PathBuf> },
    /// 下载落盘：从 transfer staging 或浏览器文件复制到 out，并释放 staging。
    DownloadOut { out: Option<OutTarget> },
}

/// 路由 + 后处理计划。
#[derive(Debug)]
pub(crate) struct LocalPlan {
    /// 执行方式。
    pub kind: LocalPlanKind,
    /// 成功后的本地后处理。
    pub effect: LocalEffect,
}

fn rpc(method: &str, params: Value, timeout_ms: u64, effect: LocalEffect) -> LocalPlan {
    LocalPlan {
        kind: LocalPlanKind::Rpc {
            method: method.to_string(),
            params,
            timeout_ms,
        },
        effect,
    }
}

fn cli(args: Vec<String>) -> LocalPlan {
    LocalPlan {
        kind: LocalPlanKind::Cli { args },
        effect: LocalEffect::None,
    }
}

fn value(v: Value) -> LocalPlan {
    LocalPlan {
        kind: LocalPlanKind::Value(v),
        effect: LocalEffect::None,
    }
}

fn arg_error(message: impl Into<String>) -> Failure {
    Failure::new("E_BAD_ARG", message)
}

fn js_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
        Value::Null => Some(0.0),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Some(0.0)
            } else {
                trimmed.parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn number_json(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn resolve_cwd(text: &str) -> PathBuf {
    let raw = Path::new(text);
    if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(raw))
            .unwrap_or_else(|_| raw.to_path_buf())
    }
}

fn guess_mime(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "txt" => "text/plain",
        "json" => "application/json",
        "csv" => "text/csv",
        "html" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// 媒体类 `out`：只要求路径非空、默认不覆盖（父目录在写入时创建）。
fn prepare_out_loose(args: &Value) -> Result<OutTarget, Failure> {
    let out = match args.get("out") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        _ => return Err(arg_error("out 需要非空文件路径")),
    };
    let path = resolve_cwd(&out);
    let overwrite = args.get("overwrite").and_then(Value::as_bool) == Some(true);
    if !overwrite && path.exists() {
        return Err(Failure::new(
            "E_EXISTS",
            format!("目标文件已存在，拒绝覆盖：{}", path.display()),
        ));
    }
    Ok(OutTarget { path, overwrite })
}

/// 写文件（必要时创建父目录）；不覆盖语义在写入前再次检查。
fn write_bytes(out: &OutTarget, bytes: &[u8]) -> Result<u64, Failure> {
    if !out.overwrite && out.path.exists() {
        return Err(Failure::new(
            "E_EXISTS",
            format!("目标文件已存在，拒绝覆盖：{}", out.path.display()),
        ));
    }
    if let Some(parent) = out.path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| {
                Failure::new(
                    "E_INTERNAL",
                    format!("创建输出目录失败：{}（{error}）", parent.display()),
                )
            })?;
        }
    }
    std::fs::write(&out.path, bytes).map_err(|error| {
        Failure::new(
            "E_INTERNAL",
            format!("写入文件失败：{}（{error}）", out.path.display()),
        )
    })?;
    Ok(bytes.len() as u64)
}

/// 把 dataUrl / 裸 Base64 写成文件。
fn write_base64(out: &OutTarget, encoded: &str, what: &str) -> Result<u64, Failure> {
    let payload = b64::strip_data_url(encoded);
    if payload.is_empty() {
        return Err(Failure::new("E_INTERNAL", format!("{what} 没有返回数据")));
    }
    let bytes = b64::decode(payload)
        .map_err(|error| Failure::new("E_INTERNAL", format!("{what} 不是合法 base64：{error}")))?;
    write_bytes(out, &bytes)
}

/// 读取上传文件：内联（≤20MB）`{name,mime,base64}` + 绝对路径；超过 20MB 明确拒绝。
fn upload_files(args: &Value) -> Result<(Vec<Value>, Vec<Value>), Failure> {
    let list = args
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut files = Vec::new();
    let mut paths = Vec::new();
    let mut total: u64 = 0;
    for item in list {
        let raw = js_string_of(&item);
        let path = resolve_cwd(&raw);
        let bytes = std::fs::read(&path)
            .map_err(|error| arg_error(format!("读取文件失败：{}（{error}）", path.display())))?;
        total = total.saturating_add(bytes.len() as u64);
        let name = path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_default();
        files.push(json!({
            "name": name,
            "mime": guess_mime(&path),
            "base64": b64::encode(&bytes),
        }));
        paths.push(json!(path.to_string_lossy()));
    }
    if total > 20 * 1024 * 1024 {
        return Err(arg_error("上传总大小超过 20MB"));
    }
    Ok((files, paths))
}

/// 从 HAR 文本取一条可重放请求（`log.entries[].request`）。
struct HarEntry {
    index: i64,
    method: String,
    url: String,
    headers: Value,
    body: Option<String>,
}

fn parse_har_entries(har: &Value) -> Vec<HarEntry> {
    let mut out = Vec::new();
    let Some(entries) = har.pointer("/log/entries").and_then(Value::as_array) else {
        return out;
    };
    for entry in entries {
        let Some(request) = entry.get("request") else {
            continue;
        };
        let Some(url) = request.get("url").and_then(Value::as_str) else {
            continue;
        };
        if url.is_empty() {
            continue;
        }
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("GET")
            .to_ascii_uppercase();
        let headers = match request.get("headers") {
            Some(Value::Array(items)) => {
                let mut bag = Map::new();
                for item in items {
                    let Some(name) = item.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    let value = item.get("value").and_then(Value::as_str).unwrap_or("");
                    bag.insert(name.to_string(), json!(value));
                }
                Value::Object(bag)
            }
            Some(Value::Object(bag)) => Value::Object(bag.clone()),
            _ => json!({}),
        };
        let body = request
            .pointer("/postData/text")
            .and_then(Value::as_str)
            .map(str::to_string);
        out.push(HarEntry {
            index: out.len() as i64,
            method,
            url: url.to_string(),
            headers,
            body,
        });
    }
    out
}

fn find_har_entry<'a>(
    entries: &'a [HarEntry],
    index: Option<i64>,
    filter: Option<&str>,
) -> Option<&'a HarEntry> {
    if let Some(index) = index {
        if let Some(found) = entries.iter().find(|entry| entry.index == index) {
            return Some(found);
        }
    }
    if let Some(filter) = filter.filter(|text| !text.is_empty()) {
        if let Some(found) = entries.iter().find(|entry| entry.url.contains(filter)) {
            return Some(found);
        }
    }
    entries.first()
}

/// `browser_brief`：observe + dialog.status 的本地合并。
fn brief_plan(server: &Server<'_>, args: &Value) -> Result<LocalPlan, Failure> {
    let session = server.ensure_session(args)?;
    let observation = server.transport.call(
        "observe",
        &json!({"maxTokens": 1200, "probeHover": false, "session": session}),
        60_000,
    )?;
    let dialog = match server
        .transport
        .call("dialog.status", &json!({"session": session}), 5_000)
    {
        Ok(status) => Some(json!({
            "pending": status.get("pending").and_then(Value::as_bool) == Some(true),
            "armed": status.get("armed").and_then(Value::as_bool) == Some(true),
            "type": status.get("type").filter(|value| truthy(Some(value))).cloned().unwrap_or(Value::Null),
        })),
        Err(_) => None,
    };
    let pending = dialog
        .as_ref()
        .and_then(|value| value.get("pending"))
        .and_then(Value::as_bool)
        == Some(true);
    let mut next: Vec<Value> = if pending {
        vec![json!("dialog accept"), json!("dialog dismiss")]
    } else {
        vec![
            json!("click @eN"),
            json!("fill @eN --value <text>"),
            json!("observe"),
        ]
    };
    if observation.get("truncated").and_then(Value::as_bool) == Some(true) {
        next.push(json!("observe --cursor <cursor>"));
    }
    let observation_text = observation
        .get("observation")
        .filter(|value| truthy(Some(value)))
        .map(js_string_of)
        .unwrap_or_default();
    let refs = observation
        .get("refs")
        .and_then(js_number)
        .filter(|value| value.is_finite() && *value != 0.0)
        .map(number_json)
        .unwrap_or_else(|| json!(0));
    let cursor = observation
        .get("cursor")
        .filter(|value| truthy(Some(value)))
        .cloned()
        .unwrap_or(Value::Null);
    let result = json!({
        "session": session,
        "page": {
            "url": observation.get("url").and_then(Value::as_str).unwrap_or(""),
            "title": observation.get("title").and_then(Value::as_str).unwrap_or(""),
        },
        "observation": {
            "text": observation_text,
            "refs": refs,
            "truncated": observation.get("truncated").and_then(Value::as_bool) == Some(true),
            "cursor": cursor,
        },
        "dialog": dialog,
        "next": next,
        "hint": if pending {
            "页面有待处理对话框，先 accept/dismiss 再继续。"
        } else {
            "使用 @eN ref 操作；导航后旧 ref 失效，重新 observe。"
        },
    });
    Ok(value(result))
}

/// 当前可执行文件是否单可执行 multicall（`bridge` / `bb`），或由 `BRIDGE_BIN` 指定。
fn parse_cli_json(stdout: &str) -> Option<Value> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return Some(value);
    }
    for line in trimmed.lines().rev() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(line) {
            return Some(value);
        }
    }
    None
}

/// 调本地 CLI 的 JSON 模式：成功返回完整 JSON 信封（与 JS 服务端 `runCliJson` 一致），
/// 非零退出时从 stdout 的错误信封取 `code`/`message`；失败绝不伪装成成功。
pub(crate) fn run_cli_json(args: &[String]) -> Result<Value, Failure> {
    // 入口以 `current_exe` 为准（显式 `BRIDGE_BIN` 是单文件 CLI 的覆盖）：单文件 `bridge` 以自身
    // 运行 CLI；独立构建的 bb-mcp / bb-cli 没有 CLI 角色。`app lift` 因此能看出这是启动自身。
    let (exe, explicit) = std::env::current_exe()
        .map(|exe| match env_value("BRIDGE_BIN") {
            Some(bin) => (PathBuf::from(bin), true),
            None => (exe, false),
        })
        .map_err(|error| {
            Failure::new(
                "E_UNSUPPORTED_CAPABILITY",
                format!("无法定位当前可执行文件：{error}"),
            )
        })?;
    if !explicit {
        let stem = exe
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // 单独构建的 bb-mcp / bb-cli 可执行文件没有 CLI 角色；其余（bridge / bb 及其改名副本）
        // 视为 multicall 入口。
        let standalone = ["bb-mcp", "bb_mcp", "bb-cli", "bb_cli"]
            .iter()
            .any(|prefix| stem.starts_with(prefix));
        if standalone {
            return Err(Failure::new(
                "E_UNSUPPORTED_CAPABILITY",
                format!(
                    "本地 CLI 副作用需要从单可执行 bridge 运行 MCP（当前入口：{}）；请用 bridge.exe mcp 或设置 BRIDGE_BIN",
                    exe.display()
                ),
            ));
        }
    }
    let output = Command::new(&exe)
        .args(args)
        .arg("--json")
        .output()
        .map_err(|error| {
            Failure::new(
                "E_INTERNAL",
                format!("无法启动 CLI（{}）：{error}", exe.display()),
            )
        })?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let parsed = parse_cli_json(&stdout);
    if output.status.success() {
        return match parsed {
            Some(value) => Ok(value),
            None => Err(Failure::new(
                "E_INTERNAL",
                format!(
                    "CLI 输出不是 JSON：{}",
                    stdout.chars().take(200).collect::<String>()
                ),
            )),
        };
    }
    if let Some(value) = &parsed {
        if let Some(error) = value.get("error") {
            let code = error
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("E_INTERNAL");
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("CLI 失败");
            return Err(Failure::new(code, message));
        }
    }
    let detail = if stderr.trim().is_empty() {
        String::new()
    } else {
        format!("：{}", stderr.trim())
    };
    Err(Failure::new(
        "E_INTERNAL",
        format!(
            "CLI 子进程退出码 {}，且 stdout 不是错误信封{detail}",
            output.status.code().unwrap_or(-1)
        ),
    ))
}

impl Server<'_> {
    /// 截获需要本地副作用的工具；返回 `None` 时走通用 RPC 路由。
    pub(crate) fn plan_local_tool(
        &self,
        tool: &Tool,
        args: &Value,
    ) -> Option<Result<LocalPlan, Failure>> {
        match tool.name.as_str() {
            "browser_upload" => Some((|| {
                let session = self.ensure_session(args)?;
                let (files, paths) = upload_files(args)?;
                let target = args.get("target").map(js_string_of).unwrap_or_default();
                let mut params = Map::new();
                if target.starts_with("@e") {
                    params.insert("ref".to_string(), json!(target));
                } else {
                    params.insert("selector".to_string(), json!(target));
                }
                params.insert("files".to_string(), Value::Array(files));
                params.insert("paths".to_string(), Value::Array(paths));
                params.insert("session".to_string(), json!(session));
                Ok(rpc(
                    "upload",
                    Value::Object(params),
                    120_000,
                    LocalEffect::None,
                ))
            })()),
            "browser_screenshot" => Some((|| {
                let out = prepare_out_loose(args)?;
                let session = self.ensure_session(args)?;
                let mut params = Map::new();
                params.insert(
                    "fullPage".to_string(),
                    json!(args
                        .get("full_page")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)),
                );
                if let Some(scope) = args.get("scope").and_then(Value::as_str) {
                    if !scope.is_empty() {
                        params.insert("scope".to_string(), json!(scope));
                    }
                }
                if let Some(selector) = args.get("selector").and_then(Value::as_str) {
                    if !selector.is_empty() {
                        params.insert("selector".to_string(), json!(selector));
                    }
                }
                if args.get("annotate").and_then(Value::as_bool) == Some(true) {
                    params.insert("annotate".to_string(), json!(true));
                }
                if let Some(format) = args.get("format").and_then(Value::as_str) {
                    if !format.is_empty() {
                        params.insert("format".to_string(), json!(format));
                    }
                }
                if let Some(quality) = args.get("quality").and_then(js_number) {
                    let value = quality.round().clamp(1.0, 100.0);
                    params.insert("quality".to_string(), json!(value as i64));
                }
                let tile_size = args
                    .get("tile_size")
                    .and_then(js_number)
                    .map(|value| value.round().clamp(256.0, 8192.0) as i64);
                if let Some(tile_size) = tile_size {
                    params.insert("tileSize".to_string(), json!(tile_size));
                }
                if let Some(stale) = args.get("stale_attempts").and_then(js_number) {
                    let value = stale.round().clamp(1.0, 3.0) as i64;
                    params.insert("staleAttempts".to_string(), json!(value));
                }
                if args.get("segmented").and_then(Value::as_bool) == Some(false) {
                    params.insert("segmented".to_string(), json!(false));
                }
                if let Some(overlap) = args.get("overlap").and_then(js_number) {
                    if overlap >= 0.0 {
                        params.insert("overlap".to_string(), json!(overlap));
                    }
                }
                if let Some(region) = args.get("region") {
                    let parsed = match region {
                        Value::String(text) => {
                            let parts: Vec<f64> = text
                                .split(',')
                                .map(|part| part.trim().parse::<f64>())
                                .collect::<Result<Vec<_>, _>>()
                                .map_err(|_| arg_error("region 需要 x,y,width,height"))?;
                            if parts.len() != 4 {
                                return Err(arg_error("region 需要 x,y,width,height"));
                            }
                            json!({"x": parts[0], "y": parts[1], "width": parts[2], "height": parts[3]})
                        }
                        Value::Object(_) => region.clone(),
                        _ => return Err(arg_error("region 需要字符串或对象")),
                    };
                    params.insert("region".to_string(), parsed);
                }
                params.insert("session".to_string(), json!(session));
                Ok(rpc(
                    "screenshot",
                    Value::Object(params),
                    120_000,
                    LocalEffect::ScreenshotOut {
                        out,
                        tile_size: tile_size.map(|value| json!(value)),
                    },
                ))
            })()),
            "browser_longshot_recover" => Some((|| {
                let out = prepare_out_loose(args)?;
                let session = self.ensure_session(args)?;
                let longshot_id = js_string_of(args.get("longshot_id").unwrap_or(&Value::Null));
                Ok(rpc(
                    "longshot.recover",
                    json!({"longshotId": longshot_id, "session": session}),
                    120_000,
                    LocalEffect::LongshotOut(out),
                ))
            })()),
            "browser_pdf" => Some((|| {
                let out = prepare_out_loose(args)?;
                let session = self.ensure_session(args)?;
                let mut params = Map::new();
                params.insert(
                    "landscape".to_string(),
                    json!(args
                        .get("landscape")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)),
                );
                params.insert(
                    "printBackground".to_string(),
                    json!(args.get("print_background").and_then(Value::as_bool) != Some(false)),
                );
                if let Some(pages) = args.get("page_ranges").filter(|value| truthy(Some(value))) {
                    params.insert("pages".to_string(), json!(js_string_of(pages)));
                }
                if let Some(margins) = args.get("margins").filter(|value| value.is_object()) {
                    params.insert("margins".to_string(), margins.clone());
                }
                if let Some(scale) = args.get("scale").and_then(js_number) {
                    if scale.is_finite() {
                        params.insert("scale".to_string(), number_json(scale));
                    }
                }
                params.insert("session".to_string(), json!(session));
                Ok(rpc(
                    "pdf",
                    Value::Object(params),
                    60_000,
                    LocalEffect::PdfOut(out),
                ))
            })()),
            "browser_trace_stop" => Some((|| {
                let session = self.ensure_session(args)?;
                let output = args
                    .get("output")
                    .filter(|value| truthy(Some(value)))
                    .map(|value| resolve_cwd(&js_string_of(value)));
                Ok(rpc(
                    "trace.stop",
                    json!({"session": session}),
                    120_000,
                    LocalEffect::TraceOut { output },
                ))
            })()),
            "browser_download" => Some((|| {
                // 与 CLI 同序：先校验 target/url，再预检 out。
                let mut params = Map::new();
                if let Some(target) = args.get("target").filter(|value| truthy(Some(value))) {
                    let target = js_string_of(target);
                    if target.starts_with('@') {
                        params.insert("ref".to_string(), json!(target));
                    } else {
                        params.insert("selector".to_string(), json!(target));
                    }
                } else if let Some(url) = args.get("url").filter(|value| truthy(Some(value))) {
                    params.insert("url".to_string(), json!(js_string_of(url)));
                } else {
                    return Err(arg_error("download 需要 target 或 url"));
                }
                let out = prepare_out(args)?;
                if let Some(dir) = args
                    .get("browser_relative_dir")
                    .filter(|value| !value.is_null())
                {
                    params.insert("browserRelativeDir".to_string(), json!(js_string_of(dir)));
                }
                if let Some(max_bytes) = args.get("max_byte_size").and_then(js_number) {
                    if max_bytes.is_finite() {
                        params.insert("maxByteSize".to_string(), number_json(max_bytes));
                    }
                }
                if let Some(session) = args.get("session").filter(|value| truthy(Some(value))) {
                    params.insert("session".to_string(), json!(js_string_of(session)));
                }
                Ok(rpc(
                    "download",
                    Value::Object(params),
                    120_000,
                    LocalEffect::DownloadOut { out },
                ))
            })()),
            "browser_network_replay_har" => Some((|| {
                let file = js_string_of(args.get("file").unwrap_or(&Value::Null));
                let path = resolve_cwd(&file);
                let text = std::fs::read_to_string(&path).map_err(|error| {
                    Failure::new(
                        "E_INTERNAL",
                        format!("读取 HAR 失败：{}（{error}）", path.display()),
                    )
                })?;
                let har: Value = serde_json::from_str(&text).map_err(|error| {
                    Failure::new("E_INTERNAL", format!("HAR 不是 JSON：{error}"))
                })?;
                let entries = parse_har_entries(&har);
                if entries.is_empty() {
                    return Err(Failure::new("E_INTERNAL", "HAR 没有可重放请求"));
                }
                let index = args.get("entry").and_then(Value::as_i64);
                let filter = args.get("filter").and_then(Value::as_str);
                let Some(entry) = find_har_entry(&entries, index, filter) else {
                    return Err(Failure::new("E_INTERNAL", "没有匹配的 HAR 请求"));
                };
                let session = self.ensure_session(args)?;
                let mut request = Map::new();
                request.insert("url".to_string(), json!(entry.url));
                request.insert("method".to_string(), json!(entry.method));
                request.insert("headers".to_string(), entry.headers.clone());
                if let Some(body) = &entry.body {
                    request.insert("body".to_string(), json!(body));
                }
                Ok(rpc(
                    "network.replay",
                    json!({"request": Value::Object(request), "id": entry.index, "session": session}),
                    120_000,
                    LocalEffect::None,
                ))
            })()),
            "browser_brief" => Some(brief_plan(self, args)),
            // 本地 CLI 工具：与 JS 服务端一样启动 CLI 的 JSON 模式，由 CLI 写文件/处理媒体。
            "browser_debug_har" => Some((|| {
                let session = self.ensure_session(args)?;
                let out = js_string_of(args.get("out").unwrap_or(&Value::Null));
                Ok(cli(vec![
                    "debug".to_string(),
                    "har".to_string(),
                    "--output".to_string(),
                    out,
                    "--session".to_string(),
                    session,
                ]))
            })()),
            "browser_debug_har_import" => Some((|| {
                let file = js_string_of(args.get("file").unwrap_or(&Value::Null));
                let out = js_string_of(args.get("out").unwrap_or(&Value::Null));
                let mut argv = vec![
                    "debug".to_string(),
                    "har-import".to_string(),
                    file,
                    "--output".to_string(),
                    out,
                ];
                if let Some(name) = args.get("name").filter(|value| truthy(Some(value))) {
                    argv.push("--name".to_string());
                    argv.push(js_string_of(name));
                }
                Ok(cli(argv))
            })()),
            "browser_video_info" => Some((|| {
                let input = js_string_of(args.get("input").unwrap_or(&Value::Null));
                Ok(cli(vec!["video".to_string(), "info".to_string(), input]))
            })()),
            "browser_video_trim" => Some((|| {
                let input = js_string_of(args.get("input").unwrap_or(&Value::Null));
                let out = js_string_of(args.get("out").unwrap_or(&Value::Null));
                let mut argv = vec![
                    "video".to_string(),
                    "trim".to_string(),
                    input,
                    "--out".to_string(),
                    out,
                ];
                if let Some(start) = args.get("start").filter(|value| truthy(Some(value))) {
                    argv.push("--start".to_string());
                    argv.push(js_string_of(start));
                }
                if let Some(end) = args.get("end").filter(|value| truthy(Some(value))) {
                    argv.push("--end".to_string());
                    argv.push(js_string_of(end));
                }
                Ok(cli(argv))
            })()),
            "browser_video_split" => Some((|| {
                let input = js_string_of(args.get("input").unwrap_or(&Value::Null));
                let out_dir = js_string_of(args.get("out_dir").unwrap_or(&Value::Null));
                let mut argv = vec![
                    "video".to_string(),
                    "split".to_string(),
                    input,
                    "--out-dir".to_string(),
                    out_dir,
                ];
                if let Some(parts) = args.get("parts").filter(|value| truthy(Some(value))) {
                    argv.push("--parts".to_string());
                    argv.push(js_string_of(parts));
                }
                Ok(cli(argv))
            })()),
            "browser_video_merge" => Some((|| {
                let inputs: Vec<String> = args
                    .get("inputs")
                    .and_then(Value::as_array)
                    .map(|items| items.iter().map(js_string_of).collect())
                    .unwrap_or_default();
                if inputs.len() < 2 {
                    return Err(Failure::new("E_INTERNAL", "video merge 需要至少两个输入"));
                }
                let out = js_string_of(args.get("out").unwrap_or(&Value::Null));
                let mut argv = vec!["video".to_string(), "merge".to_string()];
                argv.extend(inputs);
                argv.push("--out".to_string());
                argv.push(out);
                Ok(cli(argv))
            })()),
            _ => None,
        }
    }

    /// 把 RPC 结果按本地副作用落盘/裁剪；失败如实返回。
    pub(crate) fn apply_local_effect(
        &self,
        effect: LocalEffect,
        payload: Value,
    ) -> Result<Value, Failure> {
        match effect {
            LocalEffect::None => Ok(payload),
            LocalEffect::OperationOut(out) => {
                let text =
                    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "null".to_string());
                if let Some(parent) = out.path.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).map_err(|error| {
                            Failure::new(
                                "E_INTERNAL",
                                format!("创建输出目录失败：{}（{error}）", parent.display()),
                            )
                        })?;
                    }
                }
                std::fs::write(&out.path, text).map_err(|error| {
                    Failure::new(
                        "E_INTERNAL",
                        format!("写入输出文件失败：{}（{error}）", out.path.display()),
                    )
                })?;
                let bytes = serde_json::to_string(&payload)
                    .map(|text| text.len())
                    .unwrap_or(0);
                Ok(json!({
                    "ok": true,
                    "out": out.path.to_string_lossy(),
                    "bytes": bytes,
                }))
            }
            LocalEffect::ScreenshotOut { out, tile_size } => {
                let data_url = payload.get("dataUrl").and_then(Value::as_str).unwrap_or("");
                let written = write_base64(&out, data_url, "screenshot")?;
                let resolved_tile = payload
                    .get("tile_size")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .or(tile_size)
                    .unwrap_or(Value::Null);
                let mut result = Map::new();
                result.insert("ok".to_string(), json!(true));
                result.insert("path".to_string(), json!(out.path.to_string_lossy()));
                result.insert(
                    "width".to_string(),
                    payload.get("width").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "height".to_string(),
                    payload.get("height").cloned().unwrap_or(Value::Null),
                );
                result.insert("bytes".to_string(), json!(written));
                result.insert("tile_size".to_string(), resolved_tile);
                result.insert(
                    "tiles".to_string(),
                    payload.get("tiles").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "segments".to_string(),
                    payload.get("segments").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "complete".to_string(),
                    payload.get("complete").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "longshot_id".to_string(),
                    payload.get("longshot_id").cloned().unwrap_or(Value::Null),
                );
                Ok(Value::Object(result))
            }
            LocalEffect::LongshotOut(out) => {
                let data_url = payload.get("dataUrl").and_then(Value::as_str).unwrap_or("");
                let written = write_base64(&out, data_url, "longshot.recover")?;
                let mut result = Map::new();
                result.insert("ok".to_string(), json!(true));
                result.insert("path".to_string(), json!(out.path.to_string_lossy()));
                result.insert(
                    "width".to_string(),
                    payload.get("width").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "height".to_string(),
                    payload.get("height").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "tiles".to_string(),
                    payload.get("tiles").cloned().unwrap_or(Value::Null),
                );
                result.insert(
                    "complete".to_string(),
                    payload.get("complete").cloned().unwrap_or(Value::Null),
                );
                result.insert("bytes".to_string(), json!(written));
                Ok(Value::Object(result))
            }
            LocalEffect::PdfOut(out) => {
                let encoded = payload.get("base64").and_then(Value::as_str).unwrap_or("");
                let written = write_base64(&out, encoded, "pdf")?;
                Ok(json!({
                    "ok": true,
                    "path": out.path.to_string_lossy(),
                    "bytes": written,
                }))
            }
            LocalEffect::TraceOut { output } => {
                let trace = payload.get("trace").cloned();
                let mut rest = match payload {
                    Value::Object(mut bag) => {
                        bag.remove("trace");
                        Value::Object(bag)
                    }
                    other => other,
                };
                if let (Some(output), Some(Value::String(text))) = (output, trace.as_ref()) {
                    if !text.is_empty() {
                        std::fs::write(&output, text.as_bytes()).map_err(|error| {
                            Failure::new(
                                "E_INTERNAL",
                                format!("写入 trace 失败：{}（{error}）", output.display()),
                            )
                        })?;
                        if let Some(bag) = rest.as_object_mut() {
                            bag.insert("path".to_string(), json!(output.to_string_lossy()));
                            bag.insert("bytes".to_string(), json!(text.len()));
                        }
                    }
                }
                Ok(rest)
            }
            LocalEffect::DownloadOut { out } => {
                let transfer_id = payload
                    .get("transferId")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                let filename = payload
                    .get("filename")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string);
                let mut result = match payload {
                    Value::Object(bag) => bag,
                    other => return Ok(other),
                };
                if let Some(out) = out {
                    let data = if let Some(transfer_id) = &transfer_id {
                        self.read_transfer(transfer_id)?
                    } else if let Some(filename) = &filename {
                        std::fs::read(filename).map_err(|error| {
                            Failure::new(
                                "E_DOWNLOAD_FAILED",
                                format!("读取浏览器下载文件失败：{filename}（{error}）"),
                            )
                        })?
                    } else {
                        return Err(Failure::new(
                            "E_DOWNLOAD_FAILED",
                            "download 没有返回可落盘的文件",
                        ));
                    };
                    write_bytes(&out, &data).map_err(|failure| {
                        if failure.code == "E_EXISTS" {
                            failure
                        } else {
                            Failure::new(
                                "E_DOWNLOAD_FAILED",
                                format!("写入下载文件失败：{}", failure.message),
                            )
                        }
                    })?;
                    result.insert("path".to_string(), json!(out.path.to_string_lossy()));
                }
                if let Some(transfer_id) = &transfer_id {
                    let _ = self.transport.call(
                        "transfer.release",
                        &json!({"transferId": transfer_id}),
                        10_000,
                    );
                    result.insert("transferReleased".to_string(), json!(true));
                }
                if let Some(filename) = &filename {
                    result.insert("browserPath".to_string(), json!(filename));
                }
                Ok(Value::Object(result))
            }
        }
    }

    /// 分块读回 transfer staging（`transfer.read`），直到 `eof`。
    fn read_transfer(&self, transfer_id: &str) -> Result<Vec<u8>, Failure> {
        let mut data = Vec::new();
        let mut offset: u64 = 0;
        loop {
            let chunk = self.transport.call(
                "transfer.read",
                &json!({
                    "transferId": transfer_id,
                    "offset": offset,
                    "maxBytes": 1_048_576,
                }),
                60_000,
            )?;
            if let Some(encoded) = chunk
                .get("dataBase64")
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                let bytes = b64::decode(encoded).map_err(|error| {
                    Failure::new(
                        "E_INTERNAL",
                        format!("transfer.read dataBase64 非法：{error}"),
                    )
                })?;
                data.extend(bytes);
            }
            if chunk.get("eof").and_then(Value::as_bool) == Some(true) {
                break;
            }
            match chunk.get("nextOffset").and_then(Value::as_u64) {
                Some(next) if next > offset => offset = next,
                _ => {
                    return Err(Failure::new(
                        "E_TRANSFER_STATE",
                        "transfer.read 没有推进 offset",
                    ))
                }
            }
        }
        Ok(data)
    }
}

#[cfg(test)]
#[path = "local_effects_tests.rs"]
mod tests;
