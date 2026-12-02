# Phase 3 执行计划（Rust daemon 影子模式）

- 上游：`docs/RUST-MIGRATION-PLAN.md` §4 Phase 3、§8 G3
- 前置：`docs/PHASE2-REPORT.md`（G2 PASS）
- 本文件是 Phase 3 的执行契约：切片、验收、证据、以及**哪些 Gate 在本环境不可能真正达成**。

---

## 0. 先划清边界（避免自欺）

计划里的 G3 是"daemon 影子 72h 无差异/泄漏"。**72 小时连续运行在本环境无法真实完成**（单次会话时长有限、且会被中断）。因此本阶段的立场是：

| 项 | 本环境可否给出真证据 | 处置 |
| --- | --- | --- |
| 影子模式差分（同一输入 → Node/Rust 输出比对） | ✅ 可以 | 必须做，且是 G3 的主证据 |
| 会话/lease/queue 状态机单测矩阵 | ✅ 可以 | 必须做 |
| 10k 会话/租约/传输的泄漏检查 | ✅ 可以（加速模拟） | 必须做 |
| **72h 连续 soak** | ❌ **不可以** | 用**缩短版（30 分钟）**给趋势证据，**明确标注"非 72h"**；G3 因此**保持未通过**，不进入 Phase 4 |
| canary（真实用户比例） | ❌ 不可以（且禁止发布） | 不做，G4 保持未开始 |

**结论**：本阶段能推进到"影子差分 + 状态机 + 泄漏检查"，但 **G3 不会被判 PASS**。按用户要求"未达标停在当前阶段"，Phase 3 会停在这里，不伪装通过。

---

## 1. 目标架构（本阶段要落地的最小闭环）

```text
bb-daemon (Rust)
  ├─ bb-ipc      HTTP/1.1 server on 127.0.0.1（/health, /rpc）＋ daemon.json 生命周期
  ├─ bb-core     session 状态机 / lease 仲裁 / command queue
  ├─ bb-browser  扩展连接注册表（Phase 3 先用 mock 扩展，不接真扩展）
  ├─ bb-audit    审计 JSONL（结构化事件）
  └─ bb-security token 校验（读现有 daemon.json 的语义）
```

约束（与 Phase 0/1/2 一致）：
- **独立 Home 与端口**：`BB_HOME_RS` / `--port`，绝不写用户真实 `.browser-bridge`，绝不占用 52900。
- **不接真实扩展**：Phase 3 用 mock 扩展客户端（脚本化的 WebSocket 客户端）驱动，避免污染用户浏览器。
- 默认发布路径不动：Node daemon 仍是默认；Rust daemon 只由 `BB_CORE=rust`/独立二进制启动。

---

## 2. 切片与验收

### P3.1 `bb-core`：会话状态机（无 I/O）

- 对齐 `lib/session*.mjs` 的状态与非法迁移（8 状态迁移表、幂等同状态、`E_SESSION_TRANSITION`）。
- 对齐 lease 仲裁（`daemon/lease-arbitration.mjs` 的优先级/租约超时语义）。
- 对齐 command queue（`daemon/command-queue.mjs` 的串行/跨会话并行/背压）。
- **验收**：单测矩阵 ≥ 40 条，逐条对应 Node 的状态迁移与非法迁移；状态机必须是纯函数（输入状态+事件→新状态|错误），便于差分。

### P3.2 `bb-ipc` + `bb-daemon`：HTTP 面与生命周期

- `GET /health`（无 token）、`POST /rpc`（`x-bridge-token`）。
- `daemon.json` 写入/清理语义（pid/port/token/version/startedAt/tls）。
- 错误映射与 Node daemon 一致（401/404/业务错误码）。
- **验收**：与 Node daemon 同输入回放（`/health`、`/rpc status`、`/rpc session.*`）的 normalized 响应一致。

### P3.3 影子差分器 `tools/migration/diff-daemon.mjs`（本阶段的主证据）

设计（复用前两阶段验证过的套路）：
1. 各起一个隔离 daemon（Node 用临时 `BB_HOME`，Rust 用 `BB_HOME_RS`），**独立随机端口**；
2. 同一串请求按相同顺序打给两边（`/health`、`status`、`session.start/list/stop`、`command.cancel`…）；
3. 归一化 pid/port/token/时间戳/会话 id，逐 JSON pointer 比对；
4. 同时比对**审计 JSONL** 的事件序列（归一化后逐行比对）；
5. 任何未声明差异 → 失败；差异必须进 `diff-daemon-allowlist.json`。

**验收**：
- 自检（Node vs Node）0 差异；
- 负向测试（注入差异）必须被抓到；
- Node vs Rust 的差异要么为 0，要么全部显式 allowlist。

### P3.4 泄漏与规模（加速版）

- 10,000 次 `session.start/stop` 循环：检查 fd / 线程数 / 内存斜率 / 临时文件残留；
- 1,000 并发在途请求：检查队列背压与错误码（`E_QUEUE_FULL`）；
- 缩短 soak：30 分钟随机命令 + 取消 + 断连 + `kill -9` 恢复；
- **验收**：无 fd/线程泄漏（斜率 ≈ 0）、无临时文件残留、kill -9 后能重启并清理陈旧 `daemon.json`。

---

## 3. Gate G3 判定（诚实版）

| 条件 | 本阶段能给 | G3 判定 |
| --- | --- | --- |
| 影子 72h 无差异/泄漏 | 缩短版 30 分钟 + 差分 0（含 allowlist） | **未通过**（时长不满足） |
| 状态机/差分/泄漏单测 | 全部可给 | 通过 |
| 不进入 Phase 4 | — | 遵守 |

**处理方式**：G3 记为 `PARTIAL`，在报告里写清"差分/泄漏/状态机已达标；72h 未验证"。**不切换默认二进制、不 canary、不打 tag**。

---

## 4. 风险

| # | 风险 | 缓解 |
| --- | --- | --- |
| P3-R1 | Rust daemon 状态机与 Node 语义偏差 | 差分器 + 纯函数状态机 + 迁移表逐条对照 |
| P3-R2 | mock 扩展与真实扩展行为不同 | Phase 3 只验 daemon 侧；扩展交互的真实性留到 Phase 4（canary） |
| P3-R3 | 审计 JSONL 格式漂移 | 审计也进差分（事件序列比对） |
| P3-R4 | 端口/Home 冲突污染用户环境 | 强制 `BB_HOME_RS` + 随机端口 + 测试前断言端口不在 52000–54000 用户段 |
| P3-R5 | 72h 无法验证但被误读为已验证 | 报告/Gate 明确写 `PARTIAL`，禁止用"soak 通过"措辞 |

---

## 5. 下一步（本阶段内的顺序）

1. `diff-daemon.mjs` 先做（自检 + 负向测试），让后续每个切片都有验收手段；
2. `bb-core` 状态机 + 单测矩阵；
3. `bb-ipc`/`bb-daemon` 最小 HTTP 面 → 接入差分器；
4. 泄漏/规模检查；
5. 写 `docs/PHASE3-REPORT.md`，判 G3 = PARTIAL 并停在这里。
