//! 在途 `tools/call` 登记：`notifications/cancelled` 用它停止等待并转发 daemon 取消。
//!
//! 与 `mcp/cancel.mjs` 的状态机一致：一次调用只有两种终局——先完成（`Finished`）或先被取消
//! （`Cancelled`）。先完成时取消通知对这次调用无效（不补发取消进度、不转发取消）；先取消时
//! 调用线程丢弃结果、不回响应，由取消处理方发出最终的 `cancelled` 进度通知。
//!
//! 取消转发是 best-effort：`inflight.list` → 按工具映射的方法筛选 → `command.cancel`。

use std::sync::Mutex;

use serde_json::{json, Value};

use crate::time::now_ms;

/// 一次调用的终局状态。
#[derive(Debug, Clone)]
enum CallState {
    /// 仍在执行。
    Running,
    /// 已取消。
    Cancelled,
    /// 已正常结束（成功或失败）。
    Finished,
}

/// 一条在途调用的共享记录。
#[derive(Debug)]
pub struct InFlightCall {
    /// 工具名。
    pub tool: String,
    /// 该工具映射的协议方法（用于匹配 daemon 在途命令）。
    pub methods: Vec<String>,
    /// 进度令牌（没有则不发取消进度）。
    pub progress_token: Option<Value>,
    /// 进度是否启用（有令牌且未被环境关闭）。
    pub progress_enabled: bool,
    /// 进度档位。
    pub progress_class: String,
    /// 开始时间（Unix 毫秒）。
    pub started_ms: u64,
    state: Mutex<CallState>,
}

impl InFlightCall {
    /// 登记一次调用。
    pub fn new(
        tool: &str,
        methods: &[String],
        progress_token: Option<Value>,
        progress_enabled: bool,
        progress_class: &str,
    ) -> Self {
        Self {
            tool: tool.to_string(),
            methods: methods.to_vec(),
            progress_token,
            progress_enabled,
            progress_class: progress_class.to_string(),
            started_ms: now_ms(),
            state: Mutex::new(CallState::Running),
        }
    }

    /// 尝试取消：只有仍在执行时成功（幂等；重复取消/已完成调用返回 false）。
    pub fn cancel(&self, reason: &str) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let _ = reason;
        if matches!(*state, CallState::Running) {
            *state = CallState::Cancelled;
            true
        } else {
            false
        }
    }

    /// 调用线程尝试标记完成：成功返回 true（可回响应）；已取消返回 false（抑制响应）。
    pub fn finish(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if matches!(*state, CallState::Running) {
            *state = CallState::Finished;
            true
        } else {
            false
        }
    }

    /// 当前是否已被取消（仅诊断用）。
    pub fn cancelled(&self) -> bool {
        matches!(
            *self
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner()),
            CallState::Cancelled
        )
    }

    /// 已耗时毫秒。
    pub fn elapsed_ms(&self) -> u64 {
        now_ms().saturating_sub(self.started_ms)
    }

    /// 取消时的最终进度通知（与 `progress.cancel()` 同形：`<tool> 已取消（<reason>）`）。
    pub fn cancel_notification(&self, reason: &str) -> Option<Value> {
        if !self.progress_enabled {
            return None;
        }
        let token = self.progress_token.clone()?;
        let elapsed = self.elapsed_ms();
        let suffix = if reason.is_empty() {
            String::new()
        } else {
            format!("（{reason}）")
        };
        Some(json!({
            "jsonrpc": "2.0",
            "method": "notifications/progress",
            "params": {
                "progressToken": token,
                "progress": elapsed,
                "message": format!("{} 已取消{}", self.tool, suffix),
                "_meta": {
                    "browser-bridge/progress": {
                        "tool": self.tool,
                        "class": self.progress_class,
                        "phase": "final",
                        "elapsedMs": elapsed,
                    }
                }
            }
        }))
    }
}

/// JSON-RPC 请求 id → 在途登记键（数字与字符串区分，null 单独一项）。
pub fn request_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_else(|_| "null".to_string())
}
