//! 本机 RPC 读限流：
//!
//! 默认**关闭**（与 Node 产品行为一致）；`BB_RPC_RATE_LIMIT_PER_MIN=<n>` 开启后按每分钟 n 次/客户端 IP 限流。
//! 只限 `/rpc`（`/health` 与 `/ws` 不受影响），超限返回 HTTP 429 + `E_RATE_LIMITED`，
//! `Retry-After: 1`。窗口按客户端 IP 的 60s 滑动统计。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

pub const DEFAULT_PER_MIN: usize = 0; // 默认关闭（与 Node 产品行为一致）；语义通过 env 开启

pub struct RpcRateLimiter {
    limit: usize,
    hits: Mutex<HashMap<String, VecDeque<i64>>>,
}

impl RpcRateLimiter {
    pub fn from_env() -> Self {
        let limit = std::env::var("BB_RPC_RATE_LIMIT_PER_MIN")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(DEFAULT_PER_MIN);
        Self::new(limit)
    }

    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            hits: Mutex::new(HashMap::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.limit > 0
    }

    /// 记录一次请求；未启用时始终放行；超限返回建议的 Retry-After（秒）。
    pub fn check(&self, key: &str) -> Result<(), u64> {
        if !self.enabled() {
            return Ok(());
        }
        let now = crate::state::now_ms();
        let window_start = now - 60_000;
        let mut hits = self
            .hits
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let queue = hits.entry(key.to_string()).or_default();
        while queue
            .front()
            .is_some_and(|timestamp| *timestamp < window_start)
        {
            queue.pop_front();
        }
        if queue.len() >= self.limit {
            return Err(1);
        }
        queue.push_back(now);
        // 防无界：窗口内每个 IP 最多 limit 条，键本身也可能很多；空闲键定期清理。
        if hits.len() > 4096 {
            hits.retain(|_, queue| {
                queue
                    .back()
                    .is_some_and(|timestamp| *timestamp >= window_start)
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_per_key_within_window() {
        let limiter = RpcRateLimiter::new(3);
        for _ in 0..3 {
            assert!(limiter.check("127.0.0.1").is_ok());
        }
        let retry = limiter.check("127.0.0.1").expect_err("应限流");
        assert!(retry >= 1);
        // 其他客户端不受影响
        assert!(limiter.check("10.0.0.2").is_ok());
    }

    #[test]
    fn zero_disables_limiter() {
        let limiter = RpcRateLimiter::new(0);
        assert!(!limiter.enabled());
        for _ in 0..10_000 {
            assert!(limiter.check("k").is_ok());
        }
    }
}
