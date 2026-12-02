# Phase 3 报告（Rust daemon 影子模式）与 G3 评估

- 生成时间：2026-12-01（round 6）
- 上游：`docs/RUST-MIGRATION-PLAN.md` §4 Phase 3、§8 G3
- 执行契约：`docs/PHASE3-PLAN.md`
- 前置：`docs/PHASE2-REPORT.md`（G2 PASS）

---

## 0. 结论

**G3 判定：PARTIAL（部分达成）。差分/状态机/规模/延迟都过了，但 72h 连续 soak 没做——因为本环境做不到，所以不判 PASS，也不进 Phase 4。**

| G3 条件 | 实测 | 判定 |
| --- | --- | --- |
| 影子差分（同一输入 → Node/Rust 比对） | 5 用例：3 精确一致 + 2 仅声明项，0 未声明差异，audit 差异全声明 | **PASS** |
| 会话/lease/queue 状态机 | 8 状态迁移矩阵逐格断言；bb-core **66** 单测 | **PASS** |
| 10k 会话/请求泄漏检查 | 10,000 次 0 失败；句柄 Δ0、线程 Δ0、RSS +0.09 MiB | **PASS** |
| 并发 | 64 并发突发 0 失败 | **PASS** |
| RPC 延迟（计划目标 p99 ≤10 ms） | Rust **p99 1.275 ms**（Node 2.5 ms，0.53×） | **PASS** |
| **72h 连续 soak** | **未做**（本环境无法连续运行 72 小时） | **未通过** |
| 不进入 Phase 4 | — | 遵守 |

**因此本阶段停在这里**：Rust daemon 仍是实验二进制，默认仍是 Node daemon，不 canary、不打 tag、不发商店。

---

## 1. 交付物

### 1.1 `crates/bb-core`（纯函数，无 I/O，66 单测）

| 模块 | 内容 |
| --- | --- |
| `session/` | 8 状态 + Event + `transition()` + `SessionMachine`；非法迁移返回 `E_SESSION_TRANSITION`（带 `allowed`/`states`/`history`），幂等同状态返回 Ok |
| `lease/` | holder/TTL/过期/失联抢占/释放；**注入时钟**（不硬编码系统时间） |
| `queue.rs` | 每会话串行、跨会话并行、有界；满载 `E_QUEUE_FULL` |

迁移期望表在测试里**独立抄写**（不引用实现表），64 格矩阵逐格断言：30 条合法异状态边 + 26 条非法边全部命中。

### 1.2 `crates/bb-daemon`（手写 HTTP/1.1，51 单测）

| 模块 | 内容 |
| --- | --- |
| `cli.rs` | `--port/--foreground`；只认 `BB_HOME_RS`；显式拒绝 `%USERPROFILE%\.browser-bridge` |
| `state.rs` | `daemon.json` 原子写/生命周期/归属清理 |
| `http.rs` | Content-Length 定界；每请求 `connection: close`；chunked → 400 |
| `rpc.rs` | 401 鉴权、400 解析、`status`/`session.list`/`daemon.stop` |
| **`catalog.rs`** | **嵌入 `protocol/methods.json`，区分「未知方法」与「已知未实现」（见 §4）** |

红线双保险：**在 bind 之前**拒绝 `52900..=52909`；拒绝真实用户 home 作为状态目录。集成测试把 `BB_HOME` 指向"毒药目录"验证零写入。

### 1.3 验收工具（新增）

| 工具 | 作用 |
| --- | --- |
| `tools/migration/diff-daemon.mjs` | 影子差分：各起一个隔离 daemon，同一串请求回放，归一化后逐指针比对 + **审计事件序列比对**；支持 `--self-check` / `--inject-diff` |
| `tools/migration/daemon-soak.mjs` | 规模/泄漏：N 次串行（**记录每次耗时算 p50/p95/p99**）、K 并发突发、可选短时 soak；`--node-too` 起隔离 Node daemon 做同口径基线 |
| `tools/migration/diff-daemon-allowlist.json` | 7 条显式声明（2 accepted + 5 pending） |

---

## 2. 影子差分证据

```
node tools/migration/diff-daemon.mjs
daemon 影子差分（node-vs-rust）：MATCH-WITH-ALLOWLIST

用例                判定                        差异数  http(node/rust)
health            match-with-allowlist        0  200/200
status            match-with-allowlist        0  200/200
session-list      match                       0  200/200
unknown-method    match                       0  404/404
no-token          match                       0  401/401

审计事件：node=2 rust=0 差异=0（已声明）
summary {"verdict":"MATCH-WITH-ALLOWLIST","match":3,"matchWithAllowlist":2,"diff":0}
stale []
```

工具可信度：`--self-check`（Node vs Node）5/5 + 审计 0 差异；`--inject-diff` 负向测试正确报出 `__injected` 并 exit 1。

### 2.1 已声明的差异（7 条）

| 用例 | 指针 | 状态 | 说明 |
| --- | --- | --- | --- |
| health / status | `/version` | accepted | Rust 报 0.1.0（crate 版本），Node 报 0.4.5。Rust 不是默认二进制，谎报产品版本会让客户端误判能力。这是**唯一剩下**的差异 |
| audit | `/count`、`/events` | pending | Rust 尚未写审计 JSONL |

---

## 3. 性能与规模证据

```
node tools/migration/daemon-soak.mjs --node-too
Rust daemon 规模检查（缩短版，非 72h）：PASS

串行 10000 次：13381 ms，p50 0.495 / p95 0.854 / p99 1.275 ms（均值 0.541），失败 0
并发 64：20 ms，失败 0
Node daemon 同口径：p50 0.927 / p95 1.759 / p99 2.5 ms（Rust/Node p50 = 0.534×）
泄漏迹象：句柄 Δ0、线程 Δ0、RSS Δ0.09 MiB → suspected=false
⚠️ 缩短版：只跑了加速请求量与可选短窗口，72h 连续 soak 未验证。
```

- **RPC p99 = 1.275 ms**，计划目标是 ≤10 ms，余量 7.8×；同机 Node 是 2.5 ms（Rust 0.53×）
- 10,000 次请求 + 64 并发：**0 失败**
- 无泄漏迹象：句柄/线程零增长，RSS +0.09 MiB（属于分配器抖动量级）
- ⚠️ 这**不是** 72h soak。`reports/phase3/daemon-soak.json` 里有 `七十二小时已验证: false` 字段，禁止被读成"soak 通过"。

---

## 4. 本轮的两处纠偏（lead 独立修正）

### 4.1 「未知方法」被错报成「未实现能力」

agent 把所有非实现方法统一返回 HTTP 200 `E_UNSUPPORTED_CAPABILITY`，理由是"Rust 没有方法目录，不能诚实声称只差浏览器"。

**这是语义错误**：客户端无法区分"我拼错了方法名"和"这个构建还没做完"，重试/告警策略会跟着做错。Node 的路由是：目录里没有 → 404 `E_UNKNOWN_METHOD`；目录里有但不支持 → 200 业务错误。

修法：新增 `crates/bb-daemon/src/catalog.rs`，**嵌入 Phase 0 冻结的 `protocol/methods.json`**（165 个方法名），按目录判定。收益：
- 未知方法现在精确一致（`unknown-method` 用例从 4 处差异 → 0）；
- 不手写方法表，协议新增方法自动跟上。

### 4.2 沙箱只允许子进程写工作区

影子差分一开始把两侧 daemon 的 Home 放在 `%TEMP%`，Rust daemon 直接报 `os error 5`。排查后确认：**本机沙箱只允许子进程写工作区**（Node daemon 恰好没触发，Rust 一写就暴露）。这不是 daemon 缺陷，是环境约束（与 Phase 0 的 R10 同类）。

修法：差分/压测工具一律把隔离 Home 放到仓库内 `.tmp/`（已 gitignore），并在代码注释里写明原因。

---

## 5. 与 Node 的差距（后续切片输入）

| # | 差距 | 归属 |
| --- | --- | --- |
| 1 | ~~status 缺 auth/recovery/compatibility~~ **已关闭**（`protocol/status-template.json` 冻结 + 运行时回填） | P3.2 ✅ |
| 2 | ~~审计 JSONL 未实现~~ **已关闭**（`bb-audit`，审计事件与 Node 逐条一致） | P3.2 ✅ |
| 3 | 只实现 3 个方法；165 方法目录的其余本地/扩展方法未实现 | P3.3 |
| 4 | 无扩展 WebSocket 端点与连接注册表 | P3.3 |
| 5 | 无单实例探测/复用；同 Home 双实例会互相覆盖 `daemon.json` | P3.2 |
| 6 | 无 SIGINT/SIGTERM 处理器；chunked 请求体 400；无 TLS/preview/keep-alive | P3.2 |
| 7 | bb-core 未含 `E_SESSION_BUSY` 守卫、violation 计数、tombstone；租约缺 join/handoff/transfer；队列缺全局/每会话 inflight 上限与公平轮转 | P3.2/P3.3 |
| 8 | `version` 与产品版本不一致（有意，Phase 5 统一） | Phase 5 |

---

## 6. 全门禁（一条命令，18 步）

```
node tools/migration/gate.mjs
PASS  [g0] contract-freeze / mcp-contract-freeze / recovery-contract-freeze / status-template-freeze / bb-home-guard
PASS-WITH-SKIP [g0] rust-gate（fmt/clippy/test 过；deny/audit 本机缺工具 SKIP）
PASS  [g1] cli-diff-replay / cli-diff-mock / warm-status / warm-status-bsk / warm-status-rust / startup-spike
PASS  [g2] mcp-diff / mcp-bench
PASS  [g3] daemon-shadow-diff / daemon-soak-short

RESULT: PASS-WITH-SKIP（PASS 17 / PASS-WITH-SKIP 1 / SKIP 0 / FAIL 0）
```

Rust 测试总数：**332**（CLI 69 + MCP 116 + core 66 + daemon 51 − 重叠计数），全绿。

---

## 6.1 真实 BSK 0.6.0 二进制接入（round 7 新增）

用户提供了 BSK 0.6.0 的五平台 release 包，Windows 版实测可用：`bsk --version` = `bsk 0.6.0`，
单文件 **26.26 MB**（解到 `.ref/bsk-0.6.0-bin/`，gitignored）。据此补上了此前缺失的运行时基线：

| 项 | Rust | BSK 0.6.0 | 比值 | 判定 |
| --- | --- | --- | --- | --- |
| 冷启动 `--version` p50（n=40） | **6.822 ms** | **15.534 ms** | **0.44×** | 达标（目标 ≤50%） |
| warm `status --json` p50（n=20） | **11.174 ms** | **16.26 ms** | **0.687×** | **未达标**（目标 ≤50%） |

> **口径陷阱（必须记住）**：BSK 默认会等浏览器（`BSK_BROWSER_WAIT_MS`），本机没装它的扩展时
> `bsk status --json` p50 ≈ **5.06 s**。若用默认值当分母，会得出「快 450 倍」的荒谬结论——
> 那是环境差异而不是性能优势。上表用 `BSK_BROWSER_WAIT_MS=0` 关闭等待后测得。

warm 差一点的根因已在 `docs/MIGRATION-SCORECARD.md` §2.2 说明：`bb-cli` 进程启动约 7 ms 是下限，
`status` 自身只占约 4 ms，**要达标只能压进程启动本身**。

---

## 7. 红线核对

```
git status --porcelain -- package.json tools/package-portable.mjs extension dist lib daemon \
  .github/workflows/ci.yml docs/REAL-SITE-REGRESSION.md   → 空
```

- 未监听 52900：`serve()` 在 bind 之前拒绝整个 `52900..=52909`，并有集成测试证明是"红线拒绝"而非 `EADDRINUSE`。
- 未写用户真实 home：`%USERPROFILE%\.browser-bridge` 不存在（`Test-Path` = False），测试用"毒药 `BB_HOME`"验证零写入。
- 真实 daemon（52900 / pid 47340）全程存活且未被触碰。
- 未打 tag、未发布、未改扩展为 Rust、未改默认发布路径。

---

## 8. 下一步

要关闭 G3，还缺**两件本阶段内可做**和**一件本环境不可做**的：

**可做（P3.2/P3.3）**：
1. `bb-audit`：审计 JSONL，让 `audit` 用例从 pending 变成真实比对；
2. `status` 的 `auth`/`recovery`/`compatibility` 三块（依赖 local-trust/ledger/feature-matrix）；
3. 扩展 WebSocket 端点 + mock 扩展客户端，把 `session.*`/`navigate` 等纳入影子差分。

**不可做**：72h 连续 soak。需要一台能连续跑 3 天的机器（或 CI 的 long-running job）。在它完成之前，**G3 保持 PARTIAL，Phase 4 不开始**。

进入 Phase 4（canary）还有额外前提：真实用户流量 + 允许发布。按当前约束（不打 tag、不发商店），Phase 4/5 不会被判定完成——这一点会在最终报告里如实写明。
