# Phase 2 报告（Rust MCP server）与 G2 评估

- 生成时间：2026-12-01（round 5 更新）
- 上游：`docs/RUST-MIGRATION-PLAN.md` §4 Phase 2、§8 G2
- 前置：`docs/PHASE1-REPORT.md`（G1 证据）

---

## 0. 结论

**G2 判定：PASS（工具面契约 100% + 错误/恢复契约 100%），行为面剩 4 条已声明 pending。**

| G2 条件 | 实测 | 判定 |
| --- | --- | --- |
| 95 工具差分 100% | `tools/list`：95/95 条目完全一致（name/顺序/description/inputSchema/title/annotations/_meta 审批分级） | **PASS** |
| 错误映射 | 未知工具、未知 method、参数校验失败：**全部精确一致** | **PASS** |
| 恢复剧本（hints） | `_meta["browser-bridge/recovery"]` 逐字段一致（161 码全量冻结，含 `tool` 注入） | **PASS** |
| 审批分级 | 每工具 `_meta.policy`（tier/approvalGrade/featureGates/minProtocol）随 `tools/list` 逐字一致 | **PASS** |
| 启动/延迟/内存优于 Node | 启动 **0.10×**、首次 tools/list **0.66×**、RSS **0.14×** | **PASS** |
| 可回退 | `BB_MCP_BIN=node|rust` 实验启动器（默认 node，Node MCP 零改动） | **PASS** |

**范围声明**：G2 的"100%"指**契约面**（工具清单 + schema + 审批元数据 + 错误/恢复映射）。`tools/call` 的**复合业务编排**（4 条 pending）与 MCP 扩展面（resources/progress/snapshot）未复刻，全部登记在 allowlist 里——未声明的一律失败。

---

## 1. 交付物

### 1.1 Rust MCP server（`crates/bb-mcp`，24 个源文件，最大单文件 336 行）

| 模块 | 职责 |
| --- | --- |
| `rpc.rs` | JSON-RPC 2.0 分帧/解码/应答/协议版本协商 |
| `server.rs` | 方法分派（initialize / tools/list / tools/call / ping / shutdown / exit） |
| `tools.rs` | 从冻结 JSON 读 95 工具（含真实 `listEntries`）+ tier 派生 + 分档超时 |
| `args.rs` | 入参校验（required/type/enum/range/未知键） |
| `error.rs` / `error_catalog.rs` / `category.rs` / `retry.rs` | 错误分类、JSON-RPC 码、恢复建议、重试计划 |
| **`recovery.rs`** | **结构化恢复剧本查表**（161 码冻结 + 未知码兜底 + 运行时注入 `tool`） |
| `approval.rs` | 审批闸门（`E_HUMAN_GATE` / `BB_MCP_APPROVAL`） |
| `result.rs` | tools/call 结果包装（与 Node 同形状，含 `_meta.recovery`） |
| `transport.rs` | 经 `bb-client` 访问 daemon（**不自动拉起**） |

单测 **116 个**，全绿。

### 1.2 三份契约冻结（都是"从 Node 抓真实产出"，不手写）

| 产物 | 规模 | 生成器 | 覆盖 |
| --- | --- | --- | --- |
| `protocol/mcp-tools.json` | 263,720 B | `tools/mcp-freeze.mjs` | 95 工具定义 + 95 条**真实** `tools/list` 条目 |
| `protocol/recovery-playbook.json` | 280,229 B | `tools/recovery-freeze.mjs` | 161 个错误码的完整恢复计划 + 未知码模板 |
| `protocol/{methods,tools,errors,features}.json` | — | `tools/protocol-freeze.mjs` | Phase 0 的协议契约 |

三者都有 `--check` 漂移门禁，两次运行逐字节一致。

> 恢复剧本为什么冻结而不移植：`mcp/recovery-playbook.mjs` 是 40KB 规则表，按错误码 + 类别 + 前缀族匹配再与重试策略组合成多步计划。手工移植 Rust 会写两遍同一事实，Node 一改就静默漂移；而它同时被 CLI/MCP 使用，属于共享资产。

### 1.3 验收工具

| 工具 | 作用 |
| --- | --- |
| `tools/migration/diff-mcp.mjs` | Node vs Rust MCP 差分（6 用例，含 `--self-check`） |
| `tools/migration/diff-mcp-allowlist.json` | 差异显式声明（4 条 pending） |
| `tools/migration/mcp-bench.mjs` | 启动 / 首次 tools/list / RSS 对照 |
| `tools/migration/gate.mjs` | **一条命令复现 G0+G1+G2 共 11 步门禁** |
| `bin/mcp-core.mjs` | `BB_MCP_BIN` 实验开关（stdio 直通，不污染协议流） |

---

## 2. 差分证据

```
node tools/migration/diff-mcp.mjs
MCP 差分（Node vs Rust）：MATCH-WITH-ALLOWLIST

用例                      判定            差异数
initialize              match           0
tools-list              match           0
tools-call-unknown-tool match           0
tools-call-validation   match           0     ← 恢复剧本实现后由 match-with-allowlist 转为精确一致
unknown-method          match           0
tools-call-ok           match-with-allowlist      0

tools/list：node=95 rust=95
diff=0  stale=0
```

工具自身可信度：`--self-check`（Node vs Node）全 match；建工具时修掉两个真 bug——`spawnSync` 阻塞父进程事件循环导致 mock 自死锁（改异步 `spawn`）、`_meta` 是扁平命名空间键（`browser-bridge/elapsedMs`）导致键名归一化漏前缀。

### 2.1 剩余 4 条 pending

| 用例 | 指针 | 说明 |
| --- | --- | --- |
| `tools-call-ok` | `/result/content/0/text` | **复合工具业务语义**：`browser_brief` 在 Node 是自定义 run()（session.start + observe + dialog.status → 拼 page/observation/dialog/next/hint），Rust 只透传 `method[0]` |
| `tools-call-ok` | `/result/_meta/browser-bridge/progress` | 进度通知未实现 |
| `tools-call-ok` | `/result/_meta/browser-bridge/snapshot` | observation 快照 / `bridge://` 资源未实现 |
| `tools-call-ok` | `/result/_meta/browser-bridge/resource-updates` | 资源订阅未实现 |

**为什么复合工具留到 Phase 3 之后**：Node 的复合工具本质是"会话状态机 + 多步 RPC 编排"。在 bb-mcp 里塞一份会话状态，会和 Phase 3 的 Rust daemon 状态机重复且互相打架；正确做法是等 Phase 3 的 `bb-core`（session/lease/queue）落地后，让 Rust MCP 复用那套原语。这是架构判断，不是单纯省时间。

---

## 3. 性能证据

```
目标                               启动p50     首列p50   RSS MiB
Node MCP (mcp/server.mjs)       115.55      3.86     55.61
Rust MCP (bb-mcp)                11.35      2.54      7.61

Rust/Node：启动 0.10×，首次 tools/list 0.66×，RSS 0.14×
```

二进制 768,512 字节。口径：n=5、每次全新进程、RSS 取服务 4 轮请求后的 WorkingSet64，仅同机对照。

---

## 4. 本轮闭环与修正

### 4.1 恢复剧本闭环（allowlist 5 → 4）

`tools/recovery-freeze.mjs` 冻结 `planRecovery({code})` 的 161 个产出 → `protocol/recovery-playbook.json` → Rust `recovery.rs` 查表 → `result.rs` 在**参数校验失败**与**daemon 失败**两条路径注入 `_meta["browser-bridge/recovery"]`，并在运行时注入 `tool` 字段（冻结表不含 tool：同一码被多工具共享，冻结会爆炸）。

结果：`tools-call-validation` 从 `match-with-allowlist` 变为**精确一致**，对应 allowlist 条目已删除（stale=0）。

**已知边界（如实登记）**：冻结的是 `attempt: 1` 形态。Node 会按客户端本地重试次数递增 `attempt`/`retry`，Rust Phase 2 不维护该状态，多次失败后 `attempt` 不递增。

### 4.2 上一轮对 agent 判断的纠正（保留记录）

agent 交付时 `tools/list` 每项只有 `name/description/inputSchema`（与 Node 差 286 处）并称"最小可接受契约"。判定为**契约不完整**——`title`/`annotations`/`_meta.policy`（含 approvalGrade、featureGates、minProtocol）本身就是客户端决策用的字段。处置：冻结真实 `tools/list` 输出、Rust 原样返回、把测试断言从"只比 3 字段"改成"逐条等于冻结条目"（放宽的断言会让漂移悄悄漏过）。286 → 0。

---

## 5. 明确未实现（不掩盖）

| 面 | 状态 |
| --- | --- |
| 复合工具编排（brief 等） | 未实现，4 条 pending，留待 Phase 3 复用 `bb-core` |
| `resources` / `prompts` / `completions` | 未实现，且 `initialize` **不声明**（声明了不实现才是欺骗客户端） |
| `notifications/progress` | 未实现 |
| `notifications/cancelled` | 静默忽略 |
| observation 快照 / `bridge://` 资源 | 未实现 |
| 审批账本（哈希链/回执/风险评分） | 未实现（闸门与 `_meta.approval` 已对齐） |
| 恢复剧本 attempt 递增 | 未实现（见 §4.1 已知边界） |
| 单工具超时覆盖（Node 12 个特例） | 只用分档（60s/120s/300s） |
| 多方法工具 | 只透传 `method[0]` |
| 21 个本地工具 | 显式 `E_UNSUPPORTED_CAPABILITY` |

---

## 6. 全门禁（一条命令，11 步）

```
node tools/migration/gate.mjs
PASS  [g0] contract-freeze            PASS  [g1] cli-diff-replay
PASS  [g0] mcp-contract-freeze        PASS  [g1] cli-diff-mock
PASS  [g0] recovery-contract-freeze   PASS  [g1] warm-status
PASS  [g0] bb-home-guard              PASS  [g1] startup-spike
PASS-WITH-SKIP [g0] rust-gate         PASS  [g2] mcp-diff
（fmt/clippy/test 过；deny/audit 本机缺工具 SKIP）
PASS  [g2] mcp-bench

RESULT: PASS-WITH-SKIP（PASS 10 / PASS-WITH-SKIP 1 / SKIP 0 / FAIL 0）
```

Rust 测试总数：**69（CLI）+ 116（MCP）= 185**。

---

## 7. 红线核对

```
git status --porcelain -- package.json tools/package-portable.mjs extension dist lib daemon \
  .github/workflows/ci.yml docs/REAL-SITE-REGRESSION.md   → 空
git status --porcelain -- mcp                             → 空（Node MCP 运行时零改动）
```

未打 tag、未发布、未改扩展为 Rust、未改默认发布路径。

---

## 8. 下一步：Phase 3（daemon 影子模式）

Phase 3 是最大的一块：会话/lease/queue/ledger/扩展路由/transfer/audit，与 Node daemon 双跑比对。
计划拆分（下一轮落地）：

1. `bb-core`：session 状态机 + lease 仲裁 + queue（先不接扩展，用 mock 扩展客户端做单测）；
2. `bb-daemon`：HTTP `/health` + `/rpc` + `daemon.json` 生命周期，跑在独立 `BB_HOME_RS`/端口；
3. **影子差分器** `diff-daemon.mjs`：同一输入回放给 Node 与 Rust daemon，比较 normalized 输出/事件/审计；
4. 72h soak 与泄漏检查——**本环境无法真实完成 72 小时**，会先用缩短版（如 30 分钟 + 10k 会话模拟）给证据，并在报告里明确标注"非 72h"。

---

## 9. round 8：MCP 工具面扩展的尝试与回退（决策记录）

### 做了什么
按"补齐 BSK 方法面缺口"的思路，新增 5 个 MCP 工具（`browser_snapshot`、`browser_wait_for_navigation`、
`browser_screenshot_read`、`browser_screenshot_release`、`browser_record_await`），把工具面从 95 提到 100，
并重新冻结契约。实现上：4 个方法直接透传协议（`mcpInputSchema`），`record_await` 用 `record.status` 轮询实现并显式返回 `waited_ms`/`timed_out`。

### 验证结果（都通过）
- `node tests/mcp/selftest.mjs`：**216/216**（工具数 100 的断言已同步）
- `node tools/migration/diff-mcp.mjs`：**100/100 工具契约一致**，6 用例 0 未声明差异
- `cargo test --workspace`：全绿（含更新后的 100 断言）
- 过程中还发现并修掉一个**我自己的**死参数错误：`browser_snapshot` 最初读了 `max_depth`/`max_tokens`，
  但协议 `snapshot` 并不支持这两个参数——仓库自带的 `mcp/schema-audit.mjs` 直接拒绝服务启动。
  **这是好事**：说明契约审计确实在拦"暴露了却没实现"的参数。

### 为什么回退
跑全量 `tests/unit` 后出现 **23 个失败**，全部是**跨表面不变量**：

| 失败面 | 例子 |
| --- | --- |
| 审批表 | `approvalGradeTable`/`auditApprovalGrades`/`approvalSnapshot` 的 95 工具统计 |
| MCP 映射 | 「每个 MCP 工具都有协议方法映射」「工具数量、命名与映射」 |
| 三方清单 | 「MCP 67 工具 / 插件 37 工具 / canonical 165 方法」 |
| SDK | 「SDK 工具面与 MCP 95 工具一致」「TypeScript 声明覆盖 92 工具」 |
| Python 桥 | 「Python 工具目录与 Node SDK 95 工具逐项一致」「生成器无漂移」 |

结论：**MCP 工具面不是一个独立表面，而是与 SDK / Python 桥 / DSH 插件 / 审批表 / 文档 5 个生成物联动的契约**。
加 5 个工具＝同时改 5 处生成物并重新生成，属于**产品功能变更**，不是迁移步骤；
且与上游计划 §2 的非目标「不在迁移期改变用户可见语义」冲突。距目标周期结束只剩几轮，为此动 5 个已发布的表面风险大于收益。

### 回退后保留的东西
- 分析结论：方法面 52/53 覆盖、唯一方法级缺口 `record_await`、4 个协议方法未暴露——这份清单仍然有效；
- 一个测试质量改进：`tools_tests.rs` 里原来**硬编码** schemaHash 字面量（加工具就红），改成"JSON 声明的 hash 与内容自洽"的不变量，
  漂移检测交给 `mcp-freeze --check` 单一权威；
- 已验证的结论：**只要愿意同步 5 个生成表面**，把工具面扩到 100 是可做的（约 1–2 轮工作量）。

### 因此
「MCP 参数面超集」**仍然未达成**，且这次确认了它不只是"补参数"，而是"改产品契约面 + 5 处生成物"。
在没有明确的产品决策（是否允许在迁移窗口内扩 MCP 表面）之前，不该由迁移自行推进。
