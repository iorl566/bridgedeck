//! 集成测试公共设施：临时 BB_HOME、隔离环境、批量 stdio 客户端、快照归一化。

#![allow(dead_code)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

/// 创建唯一临时 BB_HOME（位于系统临时目录，测试结束清理）。
pub fn temp_home(prefix: &str) -> PathBuf {
    let base = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let dir = base.join(format!("{prefix}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("创建临时 BB_HOME");
    dir
}

/// 清理临时目录（忽略失败）。
pub fn cleanup(home: &Path) {
    let _ = std::fs::remove_dir_all(home);
}

/// 隔离环境：移除继承的 BB_*，再显式设置 BB_HOME 等。
pub fn isolated_env(command: &mut Command, home: &Path) {
    for (key, _) in std::env::vars() {
        if key.to_ascii_uppercase().starts_with("BB_") {
            command.env_remove(key);
        }
    }
    command
        .env("BB_HOME", home)
        .env("BB_AUTO_START", "0")
        .env("BB_NO_PROBE", "1")
        .env("BB_PORT", "1")
        .env("DSH_HOME", home.join("dsh-home"));
}

/// 一次 `bb-mcp` 进程调用的输出帧（响应与通知按行解析）。
pub struct RunOutput {
    /// 所有 JSON 帧（stdout 行）。
    pub frames: Vec<Value>,
    /// stderr。
    pub stderr: String,
    /// 退出码。
    pub code: Option<i32>,
}

impl RunOutput {
    /// 按 id 找响应。
    pub fn response(&self, id: i64) -> Option<&Value> {
        self.frames.iter().find(|frame| {
            frame.get("id").and_then(Value::as_i64) == Some(id)
                && (frame.get("result").is_some() || frame.get("error").is_some())
        })
    }

    /// 某方法的通知。
    pub fn notifications(&self, method: &str) -> Vec<&Value> {
        self.frames
            .iter()
            .filter(|frame| frame.get("method").and_then(Value::as_str) == Some(method))
            .collect()
    }
}

/// 启动 `bb-mcp` 批量发送请求（关闭 stdin 后等待退出）。
pub fn run_batch(home: &Path, requests: &[Value]) -> RunOutput {
    let exe = env!("CARGO_BIN_EXE_bb-mcp");
    let mut command = Command::new(exe);
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    isolated_env(&mut command, home);
    let mut child = command.spawn().expect("启动 bb-mcp");
    {
        let mut stdin = child.stdin.take().expect("stdin");
        for request in requests {
            let line = serde_json::to_string(request).expect("序列化请求");
            stdin.write_all(line.as_bytes()).expect("写请求");
            stdin.write_all(b"\n").expect("写换行");
        }
    }
    let output = child.wait_with_output().expect("等待 bb-mcp");
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let frames: Vec<Value> = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|err| panic!("stdout 非 JSON：{err}: {line}"))
        })
        .collect();
    RunOutput {
        frames,
        stderr,
        code: output.status.code(),
    }
}

const VOLATILE_KEYS: [&str; 5] = [
    "subscribedAt",
    "lastNotifiedAt",
    "ageMs",
    "longestIdleMs",
    "notifiedAt",
];

/// 归一化：把临时 home 路径替换为 `<BB_HOME>`，易变时间字段置空。
pub fn normalize(value: &Value, home: &Path) -> Value {
    let mut variants: Vec<String> = Vec::new();
    let raw = home.to_string_lossy().to_string();
    if !raw.is_empty() {
        variants.push(raw.clone());
        variants.push(raw.replace('\\', "/"));
        // JSON 文本里的路径会把反斜杠写成 `\\`；这个变体用于嵌入字符串的 JSON 文本。
        variants.push(raw.replace('\\', "\\\\"));
    }
    normalize_inner(value, &variants)
}

fn normalize_inner(value: &Value, variants: &[String]) -> Value {
    match value {
        Value::String(text) => {
            let mut out = text.clone();
            for variant in variants {
                out = out.replace(variant.as_str(), "<BB_HOME>");
            }
            // Paths under the temporary home use the host separator; compare them with one
            // separator so the Windows-recorded oracle matches a Unix implementation. Some
            // recorded JSON text carries the Windows separator inside escaped JSON too, so
            // collapse every separator that follows the home placeholder.
            out = out.replace("<BB_HOME>\\", "<BB_HOME>/");
            while out.contains("<BB_HOME>/\\") {
                out = out.replace("<BB_HOME>/\\", "<BB_HOME>/");
            }
            Value::String(out)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| normalize_inner(item, variants))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                if VOLATILE_KEYS.contains(&key.as_str()) {
                    out.insert(key.clone(), Value::Null);
                } else {
                    out.insert(key.clone(), normalize_inner(item, variants));
                }
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// 请求构造：`{"jsonrpc":"2.0","id":id,"method":...,"params":...}`。
pub fn request(id: i64, method: &str, params: Value) -> Value {
    serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

/// `initialize` 请求。
pub fn initialize_request(id: i64, version: &str) -> Value {
    request(
        id,
        "initialize",
        serde_json::json!({
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": {"name": "bb-mcp-test", "version": "0.0.0"}
        }),
    )
}

/// 提取响应里的 result（没有则 panic）。
pub fn result_of<'a>(response: &'a Value, context: &str) -> &'a Value {
    response
        .get("result")
        .unwrap_or_else(|| panic!("{context}: 响应没有 result: {response}"))
}

/// 提取响应里的错误。
pub fn error_of<'a>(response: &'a Value, context: &str) -> &'a Value {
    response
        .get("error")
        .unwrap_or_else(|| panic!("{context}: 响应没有 error: {response}"))
}
