//! 会话命令队列：
//!
//! 语义：
//! - 同一会话内命令串行；跨会话并行（与 Node 一致）。
//! - 可选 `priority`（0-9，缺省 0）：高优先级先获得执行权；同优先级按到达顺序（FIFO）。
//! - 背压：等待队列上限 `BB_SESSION_QUEUE_MAX`（缺省 256），超出返回 `E_QUEUE_FULL`。
//! - 队列状态可通过 `stats()` 观测（内部/测试用；不改变冻结的 RPC 契约）。

use std::sync::{Arc, Condvar, Mutex};

use serde_json::{json, Value};

/// 记录一次服务：等待样本（环形 256）、最大等待、按优先级计数。
fn record_serve(state: &mut QueueState, priority: u64, wait_ms: u64) {
    if state.wait_samples.len() >= 256 {
        state.wait_samples.remove(0);
    }
    state.wait_samples.push(wait_ms);
    state.max_wait_ms = state.max_wait_ms.max(wait_ms);
    state.total_served += 1;
    *state.served_by_priority.entry(priority).or_insert(0) += 1;
}

#[derive(Clone, Debug)]
struct Ticket {
    seq: u64,
    priority: u64,
}

#[derive(Default)]
struct QueueState {
    active: bool,
    next_seq: u64,
    pending: Vec<Ticket>,
    /// 最近的排队等待样本（ms，环形上限 256）。
    wait_samples: Vec<u64>,
    /// 各优先级实际服务次数。
    served_by_priority: std::collections::HashMap<u64, u64>,
    max_wait_ms: u64,
    total_served: u64,
    rejected: u64,
}

pub struct SessionQueue {
    state: Mutex<QueueState>,
    condvar: Condvar,
    capacity: usize,
}

pub struct QueueGuard {
    queue: Arc<SessionQueue>,
}

impl Drop for QueueGuard {
    fn drop(&mut self) {
        self.queue.release();
    }
}

impl SessionQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            state: Mutex::new(QueueState::default()),
            condvar: Condvar::new(),
            capacity: capacity.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// 申请执行权；`priority` 越高越先执行（同优先级 FIFO）。
    pub fn acquire(self: &Arc<Self>, priority: u64) -> Option<QueueGuard> {
        let started = std::time::Instant::now();
        let priority = priority.min(9);
        let mut state = self.lock();
        if !state.active {
            state.active = true;
            record_serve(&mut state, priority, 0);
            return Some(QueueGuard {
                queue: Arc::clone(self),
            });
        }
        if state.pending.len() >= self.capacity {
            state.rejected += 1;
            return None;
        }
        state.next_seq += 1;
        let ticket = Ticket {
            seq: state.next_seq,
            priority,
        };
        state.pending.push(ticket.clone());
        loop {
            state = self
                .condvar
                .wait(state)
                .unwrap_or_else(|poison| poison.into_inner());
            if state.active {
                continue;
            }
            let first = state
                .pending
                .iter()
                .min_by(|left, right| {
                    right
                        .priority
                        .cmp(&left.priority)
                        .then(left.seq.cmp(&right.seq))
                })
                .cloned();
            if first.as_ref().map(|item| item.seq) == Some(ticket.seq) {
                state.pending.retain(|item| item.seq != ticket.seq);
                state.active = true;
                let waited = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                record_serve(&mut state, priority, waited);
                return Some(QueueGuard {
                    queue: Arc::clone(self),
                });
            }
        }
    }

    /// 队列指标（`queue.metrics`）：等待 P50/P95、最大等待、各优先级服务数、背压拒绝数。
    pub fn metrics(&self) -> Value {
        let state = self.lock();
        let mut samples = state.wait_samples.clone();
        samples.sort_unstable();
        let percentile = |p: usize| -> u64 {
            if samples.is_empty() {
                return 0;
            }
            let index = ((samples.len() * p).div_ceil(100))
                .saturating_sub(1)
                .min(samples.len() - 1);
            samples[index]
        };
        let mut served: Vec<Value> = state
            .served_by_priority
            .iter()
            .map(|(priority, count)| json!({"priority": priority, "served": count}))
            .collect();
        served.sort_by_key(|item| item["priority"].as_u64().unwrap_or(0));
        json!({
            "active": state.active,
            "pending": state.pending.len(),
            "capacity": self.capacity,
            "waitP50Ms": percentile(50),
            "waitP95Ms": percentile(95),
            "maxWaitMs": state.max_wait_ms,
            "samples": samples.len(),
            "totalServed": state.total_served,
            "rejected": state.rejected,
            "servedByPriority": served,
        })
    }

    fn release(&self) {
        let mut state = self.lock();
        state.active = false;
        self.condvar.notify_all();
    }

    /// (是否有命令在执行, 排队数量)。
    pub fn stats(&self) -> (bool, usize) {
        let state = self.lock();
        (state.active, state.pending.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn serializes_and_prioritizes() {
        let queue = Arc::new(SessionQueue::new(8));
        let guard = queue.acquire(0).expect("first");
        let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));

        let mut handles = Vec::new();
        for (name, priority) in [("low", 1_u64), ("high", 9_u64), ("mid", 5_u64)] {
            let queue = Arc::clone(&queue);
            let order = Arc::clone(&order);
            handles.push(std::thread::spawn(move || {
                let _guard = queue.acquire(priority).expect("acquire");
                order.lock().expect("order").push(name);
                std::thread::sleep(Duration::from_millis(10));
            }));
        }
        std::thread::sleep(Duration::from_millis(50));
        drop(guard);
        for handle in handles {
            handle.join().expect("join");
        }
        let order = order.lock().expect("order").clone();
        assert_eq!(order, vec!["high", "mid", "low"], "{order:?}");
    }

    #[test]
    fn rejects_when_capacity_exceeded() {
        let queue = Arc::new(SessionQueue::new(1));
        let guard = queue.acquire(0).expect("first");
        let waiter = {
            let queue = Arc::clone(&queue);
            std::thread::spawn(move || {
                let _ = queue.acquire(1);
            })
        };
        // 等排队位真的被占住（避免与线程调度竞态）。
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while queue.stats().1 == 0 {
            assert!(std::time::Instant::now() < deadline, "排队位未占住");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            queue.acquire(1).is_none(),
            "容量 1 时应返回 E_QUEUE_FULL 语义"
        );
        drop(guard);
        waiter.join().expect("join");
    }

    #[test]
    fn stats_tracks_active_and_pending() {
        let queue = Arc::new(SessionQueue::new(4));
        assert_eq!(queue.stats(), (false, 0));
        let guard = queue.acquire(0).expect("acquire");
        assert_eq!(queue.stats(), (true, 0));
        drop(guard);
        assert_eq!(queue.stats(), (false, 0));
    }
}
