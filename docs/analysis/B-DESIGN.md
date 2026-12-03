# 选项 B 实施设计：单 Agent 窗口 + 每 session 一个标签页

> 前置：需产品负责人明确授权（会改变"每个 session 一个独立 Agent 窗口"的既定 UX 与文档承诺）。本文只做设计，不启用。

## 目标

把 D8 的时间比从 **0.998×** 压到 **≤0.8×**（Z 组 13 个夹具任务从 ~46s 降到 ~8s），同时保持会话隔离（每 session 仍是独立 tab、独立 lease/权限/对话框状态）。

## 方案

1. **窗口复用**：扩展维护一个"当前 Agent 窗口"（已有 `bb.agentWindowId`）。
   - `window.newAgent` 增加 `reuseWindow`（由 daemon 的 `session.start` 传入）：
     - 若现有 Agent 窗口存活 → `chrome.tabs.create({windowId, url, active:false})`，返回该 tabId；
     - 窗口不存在或已关闭 → 仍按现在的方式 `chrome.windows.create({url})` 建窗口。
   - 新 session 绑定新 tab；旧 session 的 tab 保留在原窗口（可被 `tab list` 看到）。
2. **窗口关闭策略**：`session.stop` 只关闭该 session 的 tab（`tab.close`）；窗口在**最后一个 Agent tab 关闭时**才 `windows.remove`（扩展里已有 idle-close 规划可复用）。
3. **CLI/daemon 契约**：
   - `session.start` 新增可选 `windowMode: 'per-session' | 'shared'`（默认 `per-session`，保持兼容）；
   - 只有显式传 `shared`（或未来的产品默认切换）才复用窗口；
   - 对比基准运行使用产品当前默认；若产品默认改为 `shared`，需同步文档与 e2e。
4. **文档/UX**：`bridge` 内嵌 skill、README、`docs/PROTOCOL.md` 中"每个 session 独立窗口"改为"默认复用 Agent 窗口、每个 session 独立标签页；`--window-per-session` 可要求独立窗口"。
5. **e2e/回归**：
   - 扩展 222 项里窗口相关断言（`window.newAgent`、`windows.create`、窗口 id 变化）需改成允许复用；
   - 新增两条：① 两个 session 共享窗口但 tab 不同；② `window-per-session` 仍独立建窗；
   - 40 项对比套件、三平台 CI、D10 扩展整栈全部重跑。

## 影响面清单

- `extension/src/tabs.js`（`newAgentWindow`、`windowClose`、idle close）
- `daemon/session-start.js`（`window.newAgent` 参数、session 记录的 windowId/tabId）
- `crates/bb-daemon/src/bridge.rs`（Rust 链 `agent_params`、session 记录）
- `cli/commands/schema-ledger.mjs`、Rust CLI `open`（如需透传窗口模式）
- `apps/extension/src/**`（TS 扩展同类逻辑，D10 要求 Rust+TS）
- 文档：`bridge` skill、`docs/PROTOCOL.md`、`README`、`docs/BSK-0.6.0-SURPASS-*.md`
- 测试：扩展单测/e2e、Rust `daemon_cli` 相关用例、40 项对比套件

## 预期收益

| 指标 | 现状 | B 之后（估） |
|---|---|---|
| Z 组 13 任务合计 | ~46s | ~8s |
| 40 项总时 | 166.6s | ~130s |
| 时间比 | 0.998× | **~0.78×** |
| 通过数/bskOnly | 39/40、0 | 39/40、0（预期不变） |

## 风险

- 窗口复用后多个 session 的 tab 同窗：截图/焦点/浮层可能互相影响 → 需要 e2e 覆盖"并行两 session"；
- 用户手动关窗会把其他 session 一起带走 → 需要在扩展里检测窗口关闭并给受影响 session 明确状态（`session stop` 语义、`E_NO_TAB`）；
- 文档与既有断言改动较大（2–3 天工作量 + 全量回归）。

## 决策点

- 产品是否接受"默认复用 Agent 窗口"作为新 UX？
- 若接受，是否保留 `--window-per-session`（推荐保留，兼容老用户与需要强隔离的场景）。
