//! MCP 工具 → daemon RPC 的路由：会话注入、入参 snake_case→camelCase 转发、
//! 以及 `browser_inspect_html` / `browser_assist_*` / session·tab 查询等本地动作的换算。
//!
//! 单一来源：
//! - MCP 入参 schema 来自冻结的 `protocol/mcp-tools.json`（校验由 [`crate::args`] 完成）；
//! - 协议参数名来自 `protocol/schemas.json`（与 `lib/mcp-schemas.mjs` 的 `snakeName` 同口径）；
//! - 设备预设来自 `cli/commands/emulate.mjs` 的 `DEVICE_PRESETS`（逐字复制，本 crate 不依赖 CLI）。
//!
//! 会话语义：
//! - 带 `session` 入参的工具：优先用调用方给的 `session`，否则用会话状态里的
//!   `BB_SESSION` / 已建立的默认会话，最后 `session.start`；随后把 `session` 注入协议参数；
//! - 全局查询（`browsers` / `session.list` / `status` 等）不建会话；
//! - 多方法工具（`browser_settings` / `browser_pair` / ... 的动作分派）本轮仍只透传
//!   `method[0]`，见审计文档「剩余缺口」。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::{json, Map, Value};

use crate::args::codes;
use crate::error::Failure;
use crate::resources::{js_string_of, truthy};
use crate::server::Server;

/// `protocol/schemas.json` 的 `methods` 表（协议参数名来源）。
const SCHEMAS_JSON: &str = include_str!("../../../protocol/schemas.json");

static METHOD_SCHEMAS: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    let root: Value = serde_json::from_str(SCHEMAS_JSON).expect("protocol/schemas.json 损坏");
    root.get("methods")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
});

/// 不进入协议参数体的信封参数（与 `mcp/tools-input.mjs` 的 `ENVELOPE_ARGS` 一致）。
const ENVELOPE_ARGS: [&str; 3] = ["session", "session_id", "tab_id"];

/// 一次工具调用的 RPC 路由。
#[derive(Debug, Clone)]
pub(crate) struct Route {
    /// daemon 协议方法。
    pub method: String,
    /// 协议参数体。
    pub params: Value,
    /// 传输超时（毫秒）。
    pub timeout_ms: u64,
    /// `operation.await` 的落盘目标（`out` + `overwrite`）。
    pub out: Option<OutTarget>,
}

/// `out` 落盘计划。
#[derive(Debug, Clone)]
pub(crate) struct OutTarget {
    /// 目标文件绝对路径。
    pub path: PathBuf,
    /// 是否允许覆盖已存在的文件。
    pub overwrite: bool,
}

/// 设备预设（与 `cli/commands/emulate.mjs` 的 `DEVICE_PRESETS` 一致）。
struct Preset {
    name: &'static str,
    width: u64,
    height: u64,
    dpr: f64,
    mobile: bool,
    ua: &'static str,
}

const DEVICE_PRESETS: [Preset; 7] = [
    Preset {
        name: "iphone-14",
        width: 390,
        height: 844,
        dpr: 3.0,
        mobile: true,
        ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1",
    },
    Preset {
        name: "iphone-14-pro-max",
        width: 430,
        height: 932,
        dpr: 3.0,
        mobile: true,
        ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1",
    },
    Preset {
        name: "iphone-se",
        width: 375,
        height: 667,
        dpr: 2.0,
        mobile: true,
        ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 15_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.0 Mobile/15E148 Safari/604.1",
    },
    Preset {
        name: "pixel-7",
        width: 412,
        height: 915,
        dpr: 2.625,
        mobile: true,
        ua: "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36",
    },
    Preset {
        name: "galaxy-s23",
        width: 360,
        height: 780,
        dpr: 3.0,
        mobile: true,
        ua: "Mozilla/5.0 (Linux; Android 13; SM-S911B) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36",
    },
    Preset {
        name: "ipad-mini",
        width: 768,
        height: 1024,
        dpr: 2.0,
        mobile: true,
        ua: "Mozilla/5.0 (iPad; CPU OS 16_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/16.0 Mobile/15E148 Safari/604.1",
    },
    Preset {
        name: "galaxy-tab-s8",
        width: 800,
        height: 1280,
        dpr: 2.0,
        mobile: true,
        ua: "Mozilla/5.0 (Linux; Android 13; SM-X700) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
    },
];

fn preset_of(name: &str) -> Option<&'static Preset> {
    DEVICE_PRESETS.iter().find(|preset| preset.name == name)
}

fn preset_names() -> String {
    DEVICE_PRESETS
        .iter()
        .map(|preset| preset.name)
        .collect::<Vec<_>>()
        .join("|")
}

/// `snakeName` 的显式别名（与 `lib/mcp-schemas.mjs` 的 `SNAKE_NAMES` 一致）。
fn snake_name(camel: &str) -> String {
    let special = match camel {
        "tabId" => Some("tab_id"),
        "noClear" => Some("no_clear"),
        "fullPage" => Some("full_page"),
        "timeoutMs" => Some("timeout_ms"),
        "waitTimeoutMs" => Some("wait_timeout"),
        "settleMs" => Some("settle_ms"),
        "maxTokens" => Some("max_tokens"),
        "maxDepth" => Some("max_depth"),
        "maxRows" => Some("max_rows"),
        "maxBytes" => Some("max_bytes"),
        "itemSelector" => Some("item_selector"),
        "waitUntil" => Some("wait_until"),
        "probeHover" => Some("probe_hover"),
        "debugSurfaces" => Some("debug_surfaces"),
        "closedShadow" => Some("closed_shadow"),
        "fieldsJson" => Some("fields_json"),
        "noFocus" => Some("no_focus"),
        _ => None,
    };
    if let Some(name) = special {
        return name.to_string();
    }
    let mut out = String::with_capacity(camel.len() + 4);
    for character in camel.chars() {
        if character.is_ascii_uppercase() {
            out.push('_');
            out.push(character.to_ascii_lowercase());
        } else {
            out.push(character);
        }
    }
    out
}

/// 把 MCP 入参转成协议参数体（只转发方法 schema 声明过的字段；信封字段另行注入）。
pub(crate) fn forward_protocol_args(method: &str, args: &Value) -> Value {
    let mut params = Map::new();
    let Some(schema) = METHOD_SCHEMAS.get(method) else {
        return Value::Object(params);
    };
    let Some(properties) = schema.get("properties").and_then(Value::as_object) else {
        return Value::Object(params);
    };
    let table: HashMap<String, String> = properties
        .keys()
        .map(|camel| (snake_name(camel), camel.clone()))
        .collect();
    let Some(bag) = args.as_object() else {
        return Value::Object(params);
    };
    for (name, value) in bag {
        if ENVELOPE_ARGS.contains(&name.as_str()) {
            continue;
        }
        if let Some(target) = table.get(name) {
            params.insert(target.clone(), value.clone());
        }
    }
    Value::Object(params)
}

fn with_session(params: Value, session: &str) -> Value {
    let mut bag = match params {
        Value::Object(bag) => bag,
        _ => Map::new(),
    };
    bag.insert("session".to_string(), json!(session));
    Value::Object(bag)
}

fn arg_error(code: &'static str, path: &str, message: impl Into<String>) -> Failure {
    Failure::new(code, format!("{path} — {}", message.into()))
}

/// JS `Number(value)`（只覆盖 JSON 里可能出现的类型；无法转换返回 None）。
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

/// JS 数字的 JSON 形状：整数值输出整数（`JSON.stringify(390)` 是 `390`，不是 `390.0`）。
fn number_json(value: f64) -> Value {
    if value.is_finite()
        && value.fract() == 0.0
        && value >= i64::MIN as f64
        && value <= i64::MAX as f64
    {
        json!(value as i64)
    } else {
        json!(value)
    }
}

fn clamp_round(value: f64, min: u64, max: u64) -> u64 {
    let rounded = value.round();
    if !rounded.is_finite() {
        return min;
    }
    let bounded = rounded.max(min as f64).min(max as f64);
    bounded as u64
}

/// 模拟 `buildEmulateParams`：扁平 MCP 入参 → 协议 `emulate` 参数（含设备预设换算）。
fn build_emulate_params(args: &Value) -> Result<Value, Failure> {
    let has = |name: &str| args.get(name).is_some();
    let preset_name = match args.get("device") {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string_of(value),
    };
    let preset = if preset_name.is_empty() {
        None
    } else {
        match preset_of(&preset_name) {
            Some(preset) => Some(preset),
            None => {
                return Err(arg_error(
                    codes::ENUM,
                    "device",
                    format!(
                        "未知 device 预设 \"{preset_name}\"；可用：{}",
                        preset_names()
                    ),
                ))
            }
        }
    };
    let mut params = Map::new();
    let width = if has("width") {
        args.get("width").and_then(js_number)
    } else {
        preset.map(|preset| preset.width as f64)
    };
    let height = if has("height") {
        args.get("height").and_then(js_number)
    } else {
        preset.map(|preset| preset.height as f64)
    };
    if width.is_some() || height.is_some() {
        let (Some(width), Some(height)) = (width, height) else {
            return Err(arg_error(
                codes::MISSING,
                if width.is_none() { "width" } else { "height" },
                "width 与 height 需要同时给（或改用 device 预设）",
            ));
        };
        let mut viewport = Map::new();
        viewport.insert("width".to_string(), number_json(width));
        viewport.insert("height".to_string(), number_json(height));
        let dpr = if has("dpr") {
            args.get("dpr").and_then(js_number)
        } else {
            preset.map(|preset| preset.dpr)
        };
        if let Some(dpr) = dpr {
            if !dpr.is_finite() || dpr < 0.0 {
                return Err(arg_error(codes::RANGE, "dpr", "dpr 必须是非负数字"));
            }
            viewport.insert("deviceScaleFactor".to_string(), number_json(dpr));
        }
        let mobile = if has("mobile") {
            args.get("mobile").and_then(Value::as_bool).unwrap_or(false)
        } else {
            preset.map(|preset| preset.mobile).unwrap_or(false)
        };
        viewport.insert("mobile".to_string(), json!(mobile));
        params.insert("viewport".to_string(), Value::Object(viewport));
    }
    let ua = if has("ua") {
        match args.get("ua") {
            Some(Value::Null) | None => String::new(),
            Some(value) => js_string_of(value),
        }
    } else {
        preset.map(|preset| preset.ua.to_string()).unwrap_or_default()
    };
    if !ua.is_empty() {
        params.insert("userAgent".to_string(), json!(ua));
    }
    if has("touch") {
        params.insert(
            "touch".to_string(),
            json!(args.get("touch").and_then(Value::as_bool).unwrap_or(false)),
        );
    }
    for name in ["timezone", "locale"] {
        if has(name) {
            let text = match args.get(name) {
                Some(Value::Null) | None => "null".to_string(),
                Some(value) => js_string_of(value),
            };
            params.insert(name.to_string(), json!(text));
        }
    }
    if has("geolocation") {
        let location = args.get("geolocation");
        let Some(location) = location.and_then(Value::as_object) else {
            return Err(arg_error(
                codes::TYPE,
                "geolocation",
                "geolocation 必须是 {latitude,longitude} 对象",
            ));
        };
        let latitude = location.get("latitude").and_then(js_number);
        let longitude = location.get("longitude").and_then(js_number);
        let (Some(latitude), Some(longitude)) = (latitude, longitude) else {
            return Err(arg_error(
                codes::TYPE,
                "geolocation",
                "geolocation 需要数字 latitude/longitude",
            ));
        };
        let mut applied = Map::new();
        applied.insert("latitude".to_string(), number_json(latitude));
        applied.insert("longitude".to_string(), number_json(longitude));
        if let Some(accuracy) = location.get("accuracy").and_then(js_number) {
            applied.insert("accuracy".to_string(), number_json(accuracy));
        }
        params.insert("geolocation".to_string(), Value::Object(applied));
    }
    if args.get("reset").and_then(Value::as_bool) == Some(true) {
        if !params.is_empty() {
            return Err(arg_error(
                codes::UNEXPECTED,
                "reset",
                "reset 与其它仿真参数互斥（先 reset 再单独设置）",
            ));
        }
        params.insert("reset".to_string(), json!(true));
    }
    if params.is_empty() {
        return Err(arg_error(
            codes::MISSING,
            "arguments",
            "emulate 至少给一个参数：device/width+height/dpr/mobile/ua/touch/timezone/locale/geolocation/reset",
        ));
    }
    Ok(Value::Object(params))
}

/// `request-help` 的等待预算：默认 180s，夹在 [5s, 600s]。
fn request_help_budget(params: &Value) -> u64 {
    match params.get("timeoutMs").and_then(js_number) {
        Some(raw) if raw > 0.0 => clamp_round(raw, 5_000, 600_000),
        _ => 180_000,
    }
}

/// `operation.await` 的等待预算：默认 10s，夹在 [1s, 300s]。
fn operation_wait_budget(params: &Value) -> u64 {
    match params.get("timeoutMs").and_then(js_number) {
        Some(raw) if raw > 0.0 => clamp_round(raw, 1_000, 300_000),
        _ => 10_000,
    }
}

/// 解析并预检 `out` 目标（父目录必须已存在，不覆盖已存在文件；`operation.await` 与
/// `browser_download` 共用）。
pub(crate) fn prepare_out(args: &Value) -> Result<Option<OutTarget>, Failure> {
    let out = match args.get("out") {
        None | Some(Value::Null) => String::new(),
        Some(value) => js_string_of(value),
    };
    if out.is_empty() {
        return Ok(None);
    }
    if out.ends_with('/') || out.ends_with('\\') {
        return Err(arg_error(
            "E_BAD_ARG",
            "out",
            format!("out 不能以目录分隔符结尾：{out}"),
        ));
    }
    let raw = Path::new(&out);
    let path = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(raw))
            .unwrap_or_else(|_| raw.to_path_buf())
    };
    if path.is_dir() {
        return Err(arg_error(
            "E_BAD_ARG",
            "out",
            format!("out 指向目录，需要文件路径：{out}"),
        ));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    if !parent.is_dir() {
        return Err(arg_error(
            "E_BAD_ARG",
            "out",
            format!("out 的父目录不存在或不是目录：{}", parent.display()),
        ));
    }
    let overwrite = args.get("overwrite").and_then(Value::as_bool) == Some(true);
    if !overwrite && path.exists() {
        return Err(Failure::new(
            "E_EXISTS",
            format!(
                "目标文件已存在：{}（加 overwrite:true 覆盖）",
                path.display()
            ),
        ));
    }
    Ok(Some(OutTarget { path, overwrite }))
}

/// 解析 `operation_id`（优先 `operation_id`，兼容协议字段 `id`）；缺失报 `E_ARG_MISSING`。
fn operation_id(args: &Value, params: &Value) -> Result<String, Failure> {
    let from_arg = args.get("operation_id").filter(|value| !value.is_null());
    let candidate = match from_arg {
        Some(value) => js_string_of(value),
        None => params
            .get("id")
            .filter(|value| !value.is_null())
            .map(js_string_of)
            .unwrap_or_default(),
    };
    if candidate.is_empty() {
        return Err(arg_error(
            codes::MISSING,
            "operation_id",
            "需要 operation_id（被原生对话框/下载挂起的原始 operation id）",
        ));
    }
    Ok(candidate)
}

/// 当前时间的可恢复启动 token（`<expiry-unix-ms>:<id>`，TTL 5 分钟）。
fn create_start_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = crate::time::now_ms();
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{}:{}:{}", std::process::id(), now, counter);
    let suffix: String = crate::sha256::hex_digest(seed.as_bytes())
        .chars()
        .take(16)
        .collect();
    format!("{}:{suffix}", now + 5 * 60 * 1000)
}

impl Server<'_> {
    /// 取当前默认会话（`BB_SESSION` / 已建立 / 新建；按 scope 解析）。
    pub(crate) fn ensure_session(&self, args: &Value) -> Result<String, Failure> {
        if let Some(session) = args.get("session") {
            if truthy(Some(session)) {
                return Ok(js_string_of(session));
            }
        }
        if let Some(session) = self.state().session_id.clone() {
            return Ok(session);
        }
        let scope = self.state().session_scope.clone();
        let session = if let Some(scope) = scope {
            let listed = self.transport.call("session.list", &json!({}), 60_000)?;
            let sessions = listed
                .get("sessions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            resolve_session_by_scope(&sessions, &scope)?
        } else {
            let started = self.transport.call("session.start", &json!({}), 60_000)?;
            started
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .ok_or_else(|| Failure::new("E_NO_SESSION", "session.start 未返回 sessionId"))?
        };
        self.state().session_id = Some(session.clone());
        Ok(session)
    }

    /// 把一个工具调用解析成 RPC 路由（含会话注入与本地参数换算）。
    ///
    /// 返回 `Err(E_UNSUPPORTED_CAPABILITY)` 表示该工具没有可执行的协议方法（本地 CLI 工具）。
    pub(crate) fn resolve_route(&self, tool: &crate::tools::Tool, args: &Value) -> Result<Route, Failure> {
        let name = tool.name.as_str();
        let methods: Vec<String> = tool.methods.clone();
        let tier_timeout = tool.timeout_ms();
        // 1) 有专门换算的动作入口。
        match name {
            "browser_status" => {
                return Ok(Route {
                    method: "status".to_string(),
                    params: json!({}),
                    timeout_ms: tier_timeout,
                    out: None,
                })
            }
            "browser_session_browsers" => {
                return Ok(Route {
                    method: "browsers".to_string(),
                    params: forward_protocol_args("browsers", args),
                    timeout_ms: tier_timeout,
                    out: None,
                })
            }
            "browser_session_list" => {
                return Ok(Route {
                    method: "session.list".to_string(),
                    params: forward_protocol_args("session.list", args),
                    timeout_ms: tier_timeout,
                    out: None,
                })
            }
            "browser_tabs" => {
                let mut params = Map::new();
                if let Some(scope) = args.get("scope").filter(|value| truthy(Some(value))) {
                    params.insert("scope".to_string(), json!(js_string_of(scope)));
                }
                return Ok(Route {
                    method: "tab.list".to_string(),
                    params: Value::Object(params),
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            "browser_tab_close" | "browser_tab_select" => {
                let method = if name == "browser_tab_close" {
                    "tab.close"
                } else {
                    "tab.select"
                };
                let mut params = Map::new();
                if let Some(tab) = args.get("tab_id") {
                    params.insert("tabId".to_string(), tab.clone());
                }
                return Ok(Route {
                    method: method.to_string(),
                    params: Value::Object(params),
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            "browser_tab_move" => {
                let mut params = Map::new();
                if let Some(tab) = args.get("tab_id") {
                    params.insert("tabId".to_string(), tab.clone());
                }
                if let Some(window) = args.get("window_id") {
                    params.insert("windowId".to_string(), window.clone());
                }
                if let Some(index) = args.get("index") {
                    if index.as_i64().is_some() {
                        params.insert("index".to_string(), index.clone());
                    }
                }
                return Ok(Route {
                    method: "tab.move".to_string(),
                    params: Value::Object(params),
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            "browser_session_request_prepare" => {
                let request_id = match args.get("request_id").filter(|value| truthy(Some(value))) {
                    Some(value) => js_string_of(value),
                    None => create_start_token(),
                };
                let mut params = Map::new();
                params.insert("requestId".to_string(), json!(request_id));
                if let Some(browser) = args.get("browser").filter(|value| truthy(Some(value))) {
                    params.insert("browser".to_string(), json!(js_string_of(browser)));
                }
                if args.get("no_focus").and_then(Value::as_bool) == Some(true) {
                    params.insert("noFocus".to_string(), json!(true));
                }
                if args.get("incognito").and_then(Value::as_bool) == Some(true) {
                    params.insert("incognito".to_string(), json!(true));
                }
                return Ok(Route {
                    method: "session.request_prepare".to_string(),
                    params: Value::Object(params),
                    timeout_ms: 40_000,
                    out: None,
                });
            }
            "browser_session_request_status"
            | "browser_session_request_claim"
            | "browser_session_request_cancel" => {
                let method = format!(
                    "session.{}",
                    name.trim_start_matches("browser_session_")
                );
                let request_id = args
                    .get("request_id")
                    .map(js_string_of)
                    .unwrap_or_default();
                return Ok(Route {
                    method,
                    params: json!({"requestId": request_id}),
                    timeout_ms: 40_000,
                    out: None,
                });
            }
            "browser_tab_borrow" => {
                // Node 直接 `rpc('tab.borrow', {tabId, confirm?, confirmationTimeoutMs?})`，不建会话。
                let mut params = forward_protocol_args("tab.borrow", args);
                let tab = args.get("tab_id").cloned().unwrap_or(Value::Null);
                if let Some(bag) = params.as_object_mut() {
                    bag.insert("tabId".to_string(), tab);
                }
                let budget = args
                    .get("confirmation_timeout_ms")
                    .and_then(js_number)
                    .map(|value| value.round() as i64);
                let timeout_ms = match budget {
                    Some(value) if value > 0 => {
                        (value as u64).max(90_000).max((value as u64).saturating_add(10_000))
                    }
                    _ => 90_000,
                };
                return Ok(Route {
                    method: "tab.borrow".to_string(),
                    params,
                    timeout_ms,
                    out: None,
                });
            }
            "browser_tab_return" => {
                return Ok(Route {
                    method: "tab.return".to_string(),
                    params: json!({"tabId": args.get("tab_id").cloned().unwrap_or(Value::Null)}),
                    timeout_ms: 90_000,
                    out: None,
                })
            }
            "browser_video_list" => {
                let session = match args.get("session").filter(|value| truthy(Some(value))) {
                    Some(value) => Some(js_string_of(value)),
                    None => self.state().session_id.clone(),
                };
                let params = match session {
                    Some(session) => json!({"session": session}),
                    None => json!({}),
                };
                return Ok(Route {
                    method: "video.list".to_string(),
                    params,
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            "browser_video_stop" => {
                let recording = args
                    .get("recording")
                    .filter(|value| truthy(Some(value)))
                    .or_else(|| args.get("recording_id").filter(|value| truthy(Some(value))));
                let out = match args.get("out") {
                    None | Some(Value::Null) => String::new(),
                    Some(value) => js_string_of(value),
                };
                if !out.is_empty() {
                    return Err(Failure::new(
                        "E_UNSUPPORTED_CAPABILITY",
                        "browser_video_stop 的 out 落盘依赖本地视频保存能力；bb-mcp 未实现，请改用不带 out 的停止或使用 CLI 保存",
                    ));
                }
                let params = match recording {
                    Some(value) => json!({"recording": js_string_of(value)}),
                    None => json!({}),
                };
                return Ok(Route {
                    method: "video.stop".to_string(),
                    params,
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            "browser_assist_emulate" => {
                let session = self.ensure_session(args)?;
                let params = with_session(build_emulate_params(args)?, &session);
                return Ok(Route {
                    method: "emulate".to_string(),
                    params,
                    timeout_ms: 120_000,
                    out: None,
                });
            }
            "browser_assist_request_help" => {
                let session = self.ensure_session(args)?;
                let mut params = forward_protocol_args("request-help", args);
                if let Some(bag) = params.as_object_mut() {
                    if let Some(criteria) = args.get("criteria").filter(|value| value.is_array()) {
                        bag.insert("criteria".to_string(), criteria.clone());
                    }
                    if let Some(targets) = args.get("targets").and_then(Value::as_array) {
                        let clipped: Vec<Value> = targets
                            .iter()
                            .take(8)
                            .map(|item| json!(js_string_of(item)))
                            .collect();
                        bag.insert("targets".to_string(), Value::Array(clipped));
                    }
                    if let Some(title) = args.get("title").and_then(Value::as_str) {
                        let trimmed = title.trim();
                        if !trimmed.is_empty() {
                            bag.insert("title".to_string(), json!(trimmed));
                        }
                    }
                }
                let budget = request_help_budget(&params);
                if let Some(bag) = params.as_object_mut() {
                    bag.insert("timeoutMs".to_string(), json!(budget));
                }
                return Ok(Route {
                    method: "request-help".to_string(),
                    params: with_session(params, &session),
                    timeout_ms: budget + 10_000,
                    out: None,
                });
            }
            "browser_assist_operation_await" | "browser_assist_operation_cancel" => {
                let session = self.ensure_session(args)?;
                let waiting = name == "browser_assist_operation_await";
                let method = if waiting {
                    "operation.await"
                } else {
                    "operation.cancel"
                };
                let mut params = forward_protocol_args(method, args);
                let id = operation_id(args, &params)?;
                if let Some(bag) = params.as_object_mut() {
                    bag.insert("id".to_string(), json!(id));
                }
                if waiting {
                    let budget = operation_wait_budget(&params);
                    if let Some(bag) = params.as_object_mut() {
                        bag.insert("timeoutMs".to_string(), json!(budget));
                    }
                    let out = prepare_out(args)?;
                    return Ok(Route {
                        method: method.to_string(),
                        params: with_session(params, &session),
                        timeout_ms: budget + 10_000,
                        out,
                    });
                }
                return Ok(Route {
                    method: method.to_string(),
                    params: with_session(params, &session),
                    timeout_ms: 90_000,
                    out: None,
                });
            }
            "browser_click" => {
                let session = self.ensure_session(args)?;
                let has_point = ["capture_id", "image_x", "image_y"]
                    .iter()
                    .any(|key| args.get(*key).is_some());
                if has_point {
                    let mut point = Map::new();
                    if let Some(capture) = args.get("capture_id") {
                        point.insert("capture".to_string(), json!(js_string_of(capture)));
                    }
                    if let Some(x) = args.get("image_x").and_then(js_number) {
                        point.insert("imageX".to_string(), number_json(x));
                    }
                    if let Some(y) = args.get("image_y").and_then(js_number) {
                        point.insert("imageY".to_string(), number_json(y));
                    }
                    return Ok(Route {
                        method: "click-point".to_string(),
                        params: with_session(Value::Object(point), &session),
                        timeout_ms: tier_timeout,
                        out: None,
                    });
                }
                return Ok(Route {
                    method: "click".to_string(),
                    params: with_session(forward_protocol_args("click", args), &session),
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            _ => {}
        }
        // 2) 单方法工具：标准入参转发 + 会话注入；全局查询不建会话。
        if methods.len() == 1 {
            let method = methods[0].as_str();
            let params = forward_protocol_args(method, args);
            if is_global_query(method) {
                return Ok(Route {
                    method: method.to_string(),
                    params,
                    timeout_ms: tier_timeout,
                    out: None,
                });
            }
            let session = self.ensure_session(args)?;
            return Ok(Route {
                method: method.to_string(),
                params: with_session(params, &session),
                timeout_ms: tier_timeout,
                out: None,
            });
        }
        // 3) 多方法动作分派（本轮未逐个实现）：保留既有透传语义，避免静默改路由。
        if let Some(method) = tool.primary_method() {
            return Ok(Route {
                method: method.to_string(),
                params: args.clone(),
                timeout_ms: tier_timeout,
                out: None,
            });
        }
        Err(Failure::new(
            "E_UNSUPPORTED_CAPABILITY",
            format!(
                "工具 {name} 没有协议方法映射（本地工具）；bb-mcp 尚未实现本地执行"
            ),
        ))
    }
}

/// 不建立会话的全局查询方法（Node 侧 `run()` 直接 `rpc(method, ...)`，不调用 `ensureSession`）。
fn is_global_query(method: &str) -> bool {
    matches!(
        method,
        "status"
            | "browsers"
            | "session.list"
            | "tab.list"
            | "tab.close"
            | "tab.select"
            | "tab.move"
            | "tab.borrow"
            | "tab.return"
            | "download"
            | "video.stop"
            | "video.list"
            | "session.request_prepare"
            | "session.request_status"
            | "session.request_claim"
            | "session.request_cancel"
    )
}

/// 按会话作用域解析默认会话（`lib/session-scope.mjs` 的同口径匹配）。
fn resolve_session_by_scope(sessions: &[Value], scope: &str) -> Result<String, Failure> {
    let wanted = scope.trim();
    if wanted.is_empty() {
        return Err(Failure::new("E_BAD_ARG", "--session-scope 不能为空"));
    }
    let matched: Vec<&Value> = sessions
        .iter()
        .filter(|session| session_matches_scope(session, wanted))
        .collect();
    if matched.len() == 1 {
        return matched[0]
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .ok_or_else(|| Failure::new("E_NO_SESSION", "匹配到的会话缺少 sessionId"));
    }
    let describe = |session: &Value| -> String {
        let controller = session.get("controller").and_then(Value::as_object);
        let labels: Vec<String> = [
            session.get("scope").and_then(Value::as_str).map(str::to_string),
            controller
                .and_then(|bag| bag.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string),
            controller
                .and_then(|bag| bag.get("project"))
                .and_then(Value::as_str)
                .map(str::to_string),
        ]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
        .collect();
        let id = session
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or("?");
        if labels.is_empty() {
            id.to_string()
        } else {
            format!("{id}({})", labels.join("/"))
        }
    };
    if matched.is_empty() {
        let available = sessions
            .iter()
            .map(describe)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(Failure::new(
            "E_NO_SESSION",
            format!(
                "没有匹配 scope \"{wanted}\" 的会话；可用：{}",
                if available.is_empty() {
                    "(无)".to_string()
                } else {
                    available
                }
            ),
        ));
    }
    Err(Failure::new(
        "E_NO_SESSION",
        format!(
            "scope \"{wanted}\" 匹配多个会话（{}）；请用 --session 指定",
            matched.iter().map(|item| describe(item)).collect::<Vec<_>>().join(", ")
        ),
    ))
}

fn session_matches_scope(session: &Value, wanted: &str) -> bool {
    let Some(bag) = session.as_object() else {
        return false;
    };
    if bag.get("sessionId").and_then(Value::as_str) == Some(wanted) {
        return true;
    }
    if bag.get("scope").and_then(Value::as_str) == Some(wanted) {
        return true;
    }
    let Some(controller) = bag.get("controller").and_then(Value::as_object) else {
        return false;
    };
    ["name", "project", "scope"]
        .iter()
        .any(|key| controller.get(*key).and_then(Value::as_str) == Some(wanted))
}

#[cfg(test)]
#[path = "routing_tests.rs"]
mod tests;
