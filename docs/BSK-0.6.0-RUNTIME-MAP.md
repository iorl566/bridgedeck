# BSK 0.6.0 全链路运行图 vs BridgeDeck（2026-12-02）

> 目的：回答三个问题——① 我们比 BSK 少了什么功能；② Rust 是否补齐；③ BSK 0.6.0 从启动到收尾到底跑了哪些代码、与我们差在哪。
>
> 方法：源码（`.ref/bsk-0.6.0-src`，Rust crates + 扩展 + packages）+ 实跑（BSK 0.6.0 CLI/扩展、BridgeDeck Node 产品链、BridgeDeck Rust 链，同一 17 步生命周期）。

---

## 1. 结论先行

1. **同一 17 步生命周期，BSK、BridgeDeck Node、BridgeDeck Rust 三方全部跑通（0 失败）**。证据：`docs/comparison/runtime-traces/2026-12-02/{bsk,node,rust}.json`。
2. **功能面差异不在浏览器能力**（点击/读取/提取/截图/网络/调试/对话框/上传下载/视频/多标签/协作都有），而在 **daemon 的"策略层/升级层/远程层"**：
   - TLS 远程配对（BSK `daemon/remote*`，我们**没有**）；
   - daemon 内建 tool_policy/tool_pipeline（expect/observation/context/scope 强校验、命令队列、in-flight/cancel/abort、run_log、intent WAL 回落）——Node 有部分，**Rust 基本没有**；
   - daemon 升级 handover（BSK `daemon/start/handover`，我们**没有**）；
   - local_auth 生命周期维护/读限流（部分有）。
3. **Rust 本轮又补齐 5 处真实差距**：`open` 组合导航+观察、`close` 无参收尾、daemon `stop`、单会话默认解析、`tab` 默认会话（以及上轮的协议校验/借用/install-skill）。Rust 全链路从 3/17 → **17/17**。
4. **MCP/参数/包体/启动**方向我们领先：MCP 100 工具 vs BSK 11；参数真缺口 0；2.46MB vs 26.26MB；冷启动 p50 8.95ms；真实任务 26/27 vs BSK 16/27。

---

## 2. 三方全链路实跑（17 步）

时间单位 ms；同机、同夹具页、同 Edge 158。

| 阶段 | BSK 0.6.0 | BridgeDeck Node | BridgeDeck Rust | 备注 |
| --- | --- | --- | --- | --- |
| daemon 就绪 | 106 | 313 | 104 | BSK/Rust 原生；Node 需起 node 进程 |
| 浏览器连接 | 1316 | 2197 | 1499 | 扩展握手 |
| open | 879 | 599 | 515 | session.start + navigate + observe |
| sync/observe | 51 | 244 | 68 | |
| read | 51 | 176 | 43 | |
| extract | 118 | 156 | 33 | |
| screenshot | 174 | 273 | 150 | |
| network | 56 | 141 | 41 | |
| debug start | 148 | 155 | 42 | |
| debug requests | 55 | 159 | 33 | |
| debug stop | 65 | 162 | 53 | |
| click（guarded） | 490 | 220 | 120 | |
| fill（guarded） | 86 | 190 | 102 | |
| tab list | 39 | 130 | 52 | |
| session list | 46 | 127 | 33 | |
| close | 173 | 168 | 40 | |
| daemon stop | 113 | 287 | 50 | |

**解读**：Rust 链在绝大多数阶段快于 BSK（CLI 是原生进程、扩展 IPC 更短）；Node 链慢在进程创建与 RPC 包装，属预期。BSK 的 `click` 首次较慢（490ms）是它每次动作前的 strict 观察/策略校验开销。

复现脚本（可重跑）：

```bash
node .tmp/trace-bsk-lifecycle3.mjs        # BSK 0.6.0（需 .tmp/bsk-compare/{bsk.exe,ext}）
node .tmp/trace-ours-lifecycle.mjs        # BridgeDeck Node 产品链
node .tmp/trace-rust-lifecycle.mjs        # BridgeDeck Rust 链（target/release）
```

---

## 3. BSK 0.6.0 从启动到收尾的代码运行图

### 3.1 启动（CLI → daemon）

| 顺序 | BSK 代码模块 | 实际动作（日志/源码） | 我们的对应 |
| --- | --- | --- | --- |
| 1 | `bsk-cli/src/cli/ensure_daemon`、`cli/daemon` | 探测 `daemon.json`；没有则拉起 daemon | `bb-client/discovery` + CLI 自动拉起（Node/Rust 同） |
| 2 | `daemon/start`、`daemon/lockfile`、`daemon/paths` | 抢 daemon 锁、写 daemon.json、Windows job 托管 | Rust `bb-daemon` main/state；Node `daemon/server.mjs` |
| 3 | `daemon/ws` | WebSocket 监听（默认 52800） | 同（Rust `extension.rs`；Node `ws`） |
| 4 | `daemon/ipc_transport` + `ipc` + `ipc_sessions` | Windows 命名管道 IPC（CLI↔daemon） | Node：HTTP `/rpc`；Rust：HTTP `/rpc`（**无命名管道**） |
| 5 | `daemon/state`、`daemon/json_store` | 持久化 sessions/scopes/审计 | Node `sessions.json`/ledger；Rust `state.rs` |
| 6 | `daemon/intent_wal`、`daemon/audit`、`daemon/run_log` | WAL 回放未决动作、审计、运行日志 | Node：ledger/audit/run-log（部分）；Rust：start_journal + 无 run_log/WAL |
| 7 | `daemon/local_auth/*` | 本机认证状态机、配对存储、读限流 | Node pairing + Rust pairing（创建/兑换/续期/吊销） |
| 8 | `daemon/remote/*` | 远程连接：授权、限流、TLS 服务 | **无**（Node/Rust 都没有 TLS 远程） |
| 9 | `daemon/start/handover` | 新 daemon 接管旧 daemon 的会话 | **无** |
| 10 | `daemon/queue`、`daemon/probe` | 每会话工具队列、探活 | Node 有队列/并发控制；Rust 无 |

### 3.2 扩展连接与握手

| 顺序 | BSK | 我们 |
| --- | --- | --- |
| 1 | `daemon/ws` 接扩展 WS | Rust `extension.rs`；Node `ws` 服务 |
| 2 | `hello`/`hello-ack`（**protocol 2.0**） | 同（Rust 本轮已补协议 major 校验，拒绝 1.x/3.x） |
| 3 | `daemon/local_auth/handshake` challenge-response + `peek_authorization` | Node HMAC 挑战应答；Rust `auth.rs`（同算法） |
| 4 | `daemon/peer_authorization`、`browsers` 注册表 | Node instances 表；Rust extension_handles |
| 5 | 扩展：`apps/extension/src`（VOM、cooperation、content scripts、offscreen video） | 我们：`extension/`（0.4.5 JS，13 locales）；TS 产物 `apps/extension`（协议已修，整栈未满） |

### 3.3 会话与动作执行（每次 CLI 命令）

| 顺序 | BSK | 我们 |
| --- | --- | --- |
| 1 | `cli/session` + `daemon/scopes` 解析 scope/controller | Node scope/lease/claim-control；Rust 仅 session 记录 |
| 2 | `daemon/tool_policy`（expect/observation/context/scope 校验） | Node 有 expect/observation 参数；Rust 无该策略层 |
| 3 | `daemon/tool_pipeline`（排队 → 转发 → 结果归一） | Node `daemon/queue`；Rust `bridge::forward`（无队列） |
| 4 | `daemon/inflight`、`cancel_forward`、`abort` | Node cancel/inflight；Rust 无 |
| 5 | 扩展执行（observe/VOM、interaction、read、extract、network、debug、video…） | 同（协议方法 165 全转发） |
| 6 | `daemon/intent_wal` 记录变更意图（防半执行） | Node ledger；Rust 无 |
| 7 | 结果渲染 `cli/atomic_output`、`render_error` | Node/Rust output 层 |

### 3.4 收尾

| 顺序 | BSK | 我们 |
| --- | --- | --- |
| 1 | `cli/lifecycle`（close：停会话、归还借用 tab、立即 detach debugger） | 本轮补齐：Node/Rust `close` 均支持无参/`--all`/指定 id；会话停止会归还借用 tab 并 detach |
| 2 | `daemon/session_interrupt`、`session_requests` | Node 有会话中断/请求；Rust 无 |
| 3 | `daemon/audit` 落审计 | 同（Rust audit 文件） |
| 4 | `daemon/start` 的 handover/退出清理 | Rust：仅删 daemon.json/退出 |

### 3.5 功能子系统（BSK 源码模块 → 我们状态）

| BSK 子系统（源码） | BSK 能力 | 我们状态 |
| --- | --- | --- |
| `cli/mcp/{server,tools}` | MCP 11 工具 | ✅ 我们 100 工具（逐字与 Node 一致） |
| `cli/skill_install/*`（bundle/harness/mcp/transaction/provenance/sync/conflicts） | 安装技能、冲突处理 | 🟡 Node 全；Rust 本轮补核心（15 文件、13 harness、原子事务、SHA-256、冲突跳过）；`--mcp/--commands` 未实现 |
| `cli/update/*`（sources/state/windows） | 自更新（下载/验签/替换/回滚） | 🟡 Node 有；Rust 未实现（需 Ed25519 + TLS） |
| `cli/cooperate/*`（presentation/saved_reply/settle） | 人机协作、回复保存、settle | ✅ 有合作浮层/共享控制；`saved_reply`、`settle` 子能力未逐项对齐 |
| `cli/recipe/*`（draft/model/runner/store/vom） | 录制草稿→审批→重放、VOM diff | 🟡 有 recipe 审批/执行；draft/model/vom diff 子集 |
| `cli/plan`、`cli/step`、`cli/orchestration` | plan/step + expect + 观察预算 | ✅ 命令存在（Node）；Rust 经转发 |
| `cli/record*`（record/export/recovery/state） | 用户操作录制成 trace 教材 | ✅ record start/stop/export/list；recovery/state 子集 |
| `cli/observation_view`、`cli/view` | 离线看已保存观测 | ✅ view |
| `cli/human_loop` | request-help/人工接管 | ✅ request-help + cooperate hold |
| `cli/network`、`cli/debug`（CDP/规则/HAR） | 网络、调试、规则、HAR | ✅（含本轮 network 正文捕获） |
| `cli/video` | MP4 录制（daemon+offscreen） | ✅ 扩展端录制 |
| `cli/download`/`upload`/`daemon/file_transfer` | 下载/上传/分块传输 | ✅ 传输含 Rust 分块/SHA-256 |
| `cli/screenshot`/`snapshot`/`observe`/`get_html` | VOM/aria/截图 | ✅（自研 observe/snapshot） |
| `cli/dialogs`/`dialog_operation` | 原生对话框 + 挂起操作 | ✅ 对话框 + operation await/cancel |
| `cli/emulate`/`waits`/`scroll`/`wheel`/`interaction_policy` | 仿真/等待/滚动/滚轮/交互策略 | ✅ |
| `packages/vom` | VOM 渲染与 token 预算 | ✅ 语义树 + 预算（实现不同） |
| `packages/i18n` | 10 语言扩展 UI | ✅ 我们 **13 locales**（更多） |
| `packages/ui` | React UI 组件 | ✅ 自研 UI |
| `daemon/local_auth/maintenance`、`read_limit` | 配对维护、读取限流 | 🟡 有配对创建/兑换/吊销；维护/读限流未平移 |
| `daemon/remote/*`（TLS、授权、限流） | 远程安全接入 | ❌ 缺（crates.io 403，rustls 依赖不可得） |
| `daemon/start/handover` | 升级接管 | ❌ 缺 |
| `daemon/tool_policy`+`tool_pipeline`+`queue`+`inflight`/`cancel`/`abort` | 策略校验/队列/取消 | 🟡 Node 有队列/cancel；**Rust 缺** |
| `daemon/intent_wal`+`run_log`+`probe` | WAL/运行日志/探活 | 🟡 Node 部分；**Rust 缺** |
| `daemon/scopes`+`session_requests`+`session_interrupt` | 多 Agent 作用域/请求队列/中断 | 🟡 Node scope/lease/takeover；**Rust 缺** |
| `windows_process`（job 托管） | 子进程生命周期 | ✅ Rust 用 Windows job（daemon） |

---

## 4. 问题②：Rust 是否补齐？

| 面 | 状态 | 证据 |
| --- | --- | --- |
| Rust CLI 命令面 | **130/133（97.7%）**；缺 `exec`/`mcp-install`/`update`（明确声明未实现） | `reports/phase1/cli-matrix-daemon.json` |
| Rust CLI 本轮新增 | `open`（start→navigate→observe 组合）、`close`（无参/单会话/多会话报错）、`daemon stop`、`--session-scope` 透传、`tab` 默认会话、`install-skill` | 本文件 §2 17/17 + 单测 |
| Rust daemon 协议面 | 165 方法契约 + 扩展转发；本地 39 方法（pair/transfer/session/operations/audit 文件） | 契约冻结 + 452 测试 |
| Rust daemon 本轮新增 | 协议 major 校验（拒 1.x/3.x）、单会话默认解析（所有 owner）、`session.start --tab/--share`、`stop_all` 真语义、借用登记/tabId 注入 | `crates/bb-daemon/src/{extension,bridge,rpc}.rs` |
| Rust daemon 缺口 | TLS/远程、daemon 队列/策略管线/in-flight/cancel、intent WAL/run_log/probe、scope/lease/session_requests、升级 handover | 见 §3.5 |
| 真实扩展联调 | 0.4.5 扩展 11/11；TS 扩展产物 11/11；全链路 17/17 | `reports/phase3/rust-real-extension-e2e*.json` + `runtime-traces/rust.json` |
| 测试/质量 | Rust 452 测试全绿、clippy `-D warnings` 干净、一键验收 23/23 | `reports/final-verification.json` |

**一句话**：浏览器能力面 Rust 已补到可用（17/17 生命周期 + 真实扩展联调）；**daemon 的"安全/策略/升级"层尚未平移**（这些目前只有 Node 产品里有，Rust 依赖扩展转发跑通主链）。

---

## 5. 问题①：我们比 BSK 少了哪些功能（可执行清单）

按"是否影响真实任务"排序：

| # | BSK 能力 | 影响 | 我们的现状 | 补齐难度 |
| --- | --- | --- | --- | --- |
| 1 | TLS 远程接入 + 远程配对限流 | 远程/跨机使用 | ❌ 完全没有 | 中（需 rustls；crates.io 403 阻塞） |
| 2 | daemon tool_policy/tool_pipeline（expect/observation/context/scope 强校验、命令队列、in-flight/cancel/abort） | 严格策略/并发安全 | 🟡 Node 部分有（expect/observation 参数、cancel、queue）；Rust 无 | 中 |
| 3 | intent WAL + run_log + probe | 半执行恢复、可观测性 | 🟡 Node ledger/audit/run-log；Rust 无 | 中 |
| 4 | daemon 升级 handover | 升级不中断 | ❌ 无 | 中 |
| 5 | local_auth 维护（设备生命周期/读限流/速率限制） | 安全运维 | 🟡 有配对生命周期；维护/限流未平移 | 低-中 |
| 6 | Rust `exec` / `mcp-install` / `update` | CLI 完整性 | ❌ 声明未实现（exec 需 JS 运行时；mcp-install 30 客户端配置；update 需 Ed25519+TLS） | exec 高；mcp-install 中；update 高 |
| 7 | recipe draft/model/VOM diff、cooperate saved_reply/settle | 高级工作流 | 🟡 子集 | 中 |
| 8 | 扩展 UI 的 React 组件化与 11 语言 | 体验 | ✅ 我们 13 locales（语言数更多），UI 自研 | — |
| 9 | MCP 11 工具 | MCP 能力 | ✅ 我们 100 工具（更强） | — |

**结论**：真实浏览器任务层面（26/27 vs 16/27）我们已领先；差距集中在 **远程安全（TLS/配对运维）、daemon 策略/恢复/升级层、以及 Rust CLI 的 3 个重本地命令**。

---

## 6. 证据与复现

- 三方全链路：`docs/comparison/runtime-traces/2026-12-02/{bsk,node,rust}.json`
- 真实任务对比：`docs/comparison/runs/2026-12-02-bsk-0.6.0/`（26/27 vs 16/27）
- 真实扩展联调：`reports/phase3/rust-real-extension-e2e*.json`（11/11 + 11/11）
- 一键验收：`node tools/migration/verify-all.mjs`（含 `rust-lifecycle-trace` 与 `bsk-vs-bridgedeck-tasks` 检查；后者读 `docs/comparison/runs/<id>/` 的 JSON，跑对比用 `node tools/compare/run.mjs`）
