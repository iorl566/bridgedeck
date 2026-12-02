## 0. 当前状态（round 59 重测，覆盖下文 round 12/13 的旧结论）

> 下文 §1–§6 是 round 12/13 的快照（当时 Rust 只实现 3 个方法、9 条命令），**已过时**。
> 当前（round 59）实测：

| 指标 | BSK 0.6.0 | BridgeDeck Node 产品 | BridgeDeck Rust |
| --- | --- | --- | --- |
| CLI 命令面 | 56 | 133（含别名 close/step/plan 等） | **130/133 一致（97.7%）**，仅 exec/mcp-install/update 声明未实现 |
| 协议方法 | 77 | 165 | 165（契约冻结；无扩展错误路径全绿） |
| BSK 参数面 | 384 | — | **覆盖 246；真缺口 0**（其余为策略/信封/改名/形态差异） |
| MCP 工具 | 11 action + 55 schema | 100 | 100（Node/Rust 逐字一致） |
| 真实扩展联调 | — | 222/222（0.4.5 扩展） | 11/11（0.4.5 扩展）+ 11/11（TS 扩展产物） |
| 二进制体积 | 26.26 MB | — | **2.46 MB**（bb-cli 585K + daemon 820K + mcp 1056K） |
| 冷启动 p50 | — | — | 8.95ms（已到 OS 进程创建地板） |

仍未闭合的真实差异见 §7（TLS / CLI exec,mcp-install,update / 72h soak / 性能目标口径）。
# BSK 0.6.0 全面对标审计（round 12 之后）

- 生成时间：2026-12-01（round 13 更新）
- 结论先行：**我们的 Rust 二进制小，不是因为更精简，而是因为实现面只有 2.3%**。
  包体差距 ≈ 功能差距，不是优化差距。

---

## 1. 为什么"包体小"是危险信号（自证）

| 指标 | BSK 0.6.0 | BridgeDeck 产品（Node） | BridgeDeck Rust（迁移中） |
| --- | --- | --- | --- |
| 可执行/入口 | 1 个 `bsk.exe`，**26.26 MB** | Node 入口 + 模块 | 3 个二进制，合计 **1.81 MB** |
| CLI 命令数 | **56** | **133**（`protocol/cli-commands.full.json` 实测枚举） | **129**（round 25；此前 128） |
| 协议方法数 | **77**（wire methods） | **165** | **3**（daemon 只实现 status/session.list/daemon.stop） |
| MCP 工具 | 11 个 action 工具 + 55 参数 schema | **95** 个（契约冻结，逐字一致） | **100** 个（round 20，Node/Rust 逐字一致） |
| Rust 源码 | 222 文件 / 119,182 行 | — | 约 30 文件 / 数千行 |

换算：CLI 命令面 **129/133 = 97.0%**（剩余 5 个见 §2.4）；daemon 方法面 **164/164 = 100%（口径：无扩展错误路径，见 §2.7）**，扩展转发往返已验证 2 条链路。
BSK 的 26 MB 是"一个完整的 Rust 实现"的体积；我们的 1.81 MB 是"骨架 + 契约冻结产物"的体积。
**先把实现面补齐，再谈体积对比才有意义**（届时我们的目标仍应比方小，因为无 i18n/审批策略层等冗余）。

---

## 2. 差距清单（按 BSK 能力面 vs 我方）

### 2.1 CLI 命令面：133 个，已实现 9 个

| 组 | 命令数 | 状态 |
| --- | --- | --- |
| nav（navigate/back/forward/navigate-back/navigate-forward/reload） | 6 | ✅ round 13 |
| status / read / click | 3 | ✅ Phase 1 |
| input（fill/press/select/hover/focus/blur/scroll-to/wheel/drag） | 9 | ✅ round 13 |
| input_extra（download/upload/emulate/click-backend/visual-*/request-help） | 8 | ✅ round 14 |
| inspect（observe/snapshot/get-html/console/network/evaluate/actionable/extract*/visuals） | 12 | ✅ round 13（`refs` 未做） |
| wait（wait-for-element/wait-for-navigation/wait-ms） | 4 | ✅ round 13 |
| state_ops（doctor/settings/audit/ledger/logs/daemon/version/schema/ui/webmcp/diagnose） | 11 | ✅ round 14（exec/install-skill/mcp-install/update/mcp 明确拒绝） |
| session（session*/open/close/sync/browsers/cancel/pair/cooperate/agent/tab*/window） | 17 | ✅ round 14 |
| media（screenshot/pdf/longshot/video*/record*） | 17 | ✅ round 15 |
| flows（plan/step/view/trace/dialog/operation/refs/replay/recipe/debug*） | 44 | ✅ round 15（debug 分析类先返回 RPC 原始数据） |

### 2.2 daemon 方法面：Node 165 / Rust 3

Rust daemon 现在只有 `status`、`session.list`、`daemon.stop`。要"全面对标"，必须补：
- **本地方法**（Node daemon 自己算的）：ledger / audit / settings / recipe / 会话生命周期 / 队列 / 租约；
- **扩展路由方法**（109 个 session.*，由扩展执行）：daemon 侧需要通用的扩展连接 + 转发 + 会话状态机（`bb-core` 已有 session/lease/queue 基础）；
- **传输**：扩展 WebSocket 端点（Node 有，Rust 还没有）。

### 2.3 MCP 面

95 个工具契约已逐字一致，但复合工具（browser_brief 等）的**编排逻辑**仍在 Node 侧；Rust MCP 多数工具是单次 RPC 透传。
另有 4 个协议方法未暴露给 MCP（`screenshot.read/release`、`snapshot`、`wait-for-navigation`）与 `record_await`（round 8 试过扩面，触发 23 个跨表面不变量后回退；用户已授权继续 → 需同步 5 处生成物）。

### 2.4 安全/发布面

| 项 | BSK 0.6.0 | 我们 |
| --- | --- | --- |
| SBOM | ❌ | ✅（round 9，29 组件，门禁） |
| 清单密码学签名 | ❌（仅 sha256） | ✅ Ed25519 |
| fuzz | ❌ | ❌ |
| 可复现构建 | ❌ | ❌ |

---

## 3. 执行计划（按"能拿证据"排序）

1. **W1（本轮，已完成）**：nav + input + wait + inspect → 命令面 3 → **33/133**（24.8%），门禁新增 3 个步骤（命令契约/标志集合/覆盖率下限）。
2. **W2（已完成）**：media + flows → **128/133**。剩余 5 个是独立子系统（见 §2.4）。
3. **W3**：daemon 方法面 —— 先做本地方法（ledger/audit/settings 等）+ 扩展 WS 端点，再逐批补 session.* 路由。
4. **W4**：MCP 表面补齐（5 个方法 + record_await），同步 SDK / Python 桥 / 插件 / 审批表 / 文档 5 处生成物。
5. **W5**：72h soak（用长跑 job 真实执行）、BSK 并发对比、fuzz、可复现构建。
6. **W6**：canary/GA 材料（打包/签名/回滚手册已有雏形）。

每波的验收都用 `tools/migration/diff-cli-matrix.mjs`（命令面）、`diff-daemon.mjs`（方法面）、`gate.mjs`（18 步全门禁）。

---

## 4. 可复现

```powershell
node tools/probe-commands.mjs                 # 枚举真实命令面 → protocol/cli-commands.full.json
node tools/cli-freeze.mjs --check             # 命令契约漂移门禁
node tools/cli-flags-freeze.mjs --check       # 全局标志集合漂移门禁
node tools/migration/diff-cli-matrix.mjs      # 逐命令覆盖数（当前 9/133）
```

### 2.4 CLI 剩余 4 个命令（为什么还没做）

| 命令 | Node 侧行为 | 为什么 Rust 侧不能"顺手实现" |
| --- | --- | --- |
| `exec` | 在本机执行 JS 文件/代码片段 | Rust CLI 没有 JS 运行时；要么内嵌 V8（体积 +20MB，违背包体目标），要么承认这条命令留在 Node |
| `install-skill` | 把技能写进各 agent harness 的配置目录 | 需要理解 Claude/Codex/Cursor 等多套配置格式，属独立子系统 |
| `mcp-install` | 把 MCP server 写进多客户端配置（JSON/JSONC） | 同上，且要处理"不覆盖用户已有配置"的合并语义 |
| `update` | 检查/下载/校验/暂存更新包 | 需接入发布清单与签名校验链，属 Phase 5 发布面 |
| ~~`mcp`~~ | 以 stdio 提供 MCP 服务 | ✅ **round 25 已实现**：`bridge-rs mcp` 直通 `bb-mcp`（定位二进制 → 继承 stdio → 透传退出码） |

剩下 4 个不是"参数包装"，硬做会变成假实现，所以**明确保持未实现**并如实计入未覆盖；`mcp` 已用直通方式落地。
### 2.5 daemon 方法面（round 16 起可度量）

新增 `tools/migration/diff-daemon-matrix.mjs`：同时起 Node daemon（`BB_HOME`）与 Rust daemon（`BB_HOME_RS`），
对 165 个方法逐个发请求，比较 **HTTP 状态 + ok + error.code**。无扩展时两边都走本地错误路径，这正是可对齐的部分。

| 归属 | Node | Rust | 说明 |
| --- | --- | --- | --- |
| local（本地） | 39 | **38** | 全部对齐：`browsers`/`audit.list`/`operations.list`/`pair.*`/`local.trust` 真实实现；`session.*` 与 `settings.*` 按 Node 同形错误码（`E_NO_SESSION` / `E_NO_BROWSER`） |
| session（扩展执行） | 109 | 0 | 需要扩展 WebSocket 桥 + 会话路由（下一步） |
| instance（实例级） | 17 | 0 | 同上（窗口/标签管理） |

**过程中发现并修正了一个测量 bug**：矩阵最初把 `daemon.stop` 也当普通方法调用，
结果两个 daemon 都被停掉，后续 130 个方法"双方都连不上"被误记为覆盖（虚报 42/165）。
修正后：排除 `daemon.stop`，且 **http=0 不算匹配**，基线回落到真实的 2/164，再补到 38/164。

### 2.6 扩展 WebSocket 端点（round 17）

这是 daemon 从本地影子走向能真正接扩展的关键一步。

| 部分 | 状态 | 证据 |
| --- | --- | --- |
| RFC 6455 握手（SHA-1 + base64 + Accept） | ✅ | `tools/migration/ws-e2e.mjs` 用独立实现算 Accept 并比对：5/5 PASS |
| 帧编解码（掩码、扩展长度、分片头、控制帧、16MiB 上限） | ✅ | `crates/bb-daemon/src/ws.rs` 8 个单测（含 RFC 示例帧） |
| `hello` → `hello-ack` | ✅ | 端到端断言 instanceId/protocol |
| `ping` → `pong` | ✅ | 端到端断言 |
| 连接注册/注销 → `browsers` 方法可见 | ✅ | 连接时 =1，断开后 =0 |
| **命令转发（call → 扩展 → call-res）** | ❌ 未做 | 下一步：把这 109 个 session/instance 方法真正转发出去 |
| **challenge-response / 配对认证** | ❌ 未做 | hello-ack 里如实标 `localAuth.state=unpaired` |

**round 27 发现并修掉一个更隐蔽的问题：mock 是"自指"的。**

> 完整逐帧对照（含关闭码、事件帧、认证缺口）见 `docs/analysis/EXTENSION-WIRE-COMPAT.md`。


之前的 `ws-e2e` mock 按**我们自己假设的**帧格式写（`{type:'call'}`），于是"测试通过"只证明
daemon 与自己的 mock 一致，不证明与**真实扩展**一致。读了 `apps/extension/src/daemon/ws.ts` 后确认：

| 项 | 真实扩展期望 | 修前 daemon | 修后 |
| --- | --- | --- | --- |
| 命令帧类型 | `{type:'cmd', id, method, params, timeoutMs}` | `{type:'call'}` ❌ | `cmd` ✅ |
| `hello-ack.capabilities` | 字符串数组 `string[]` | `{}`（对象）❌ | 12 项能力数组 ✅ |
| `call-res.id` | 扩展 `normalizeId` 会把 id 转成**字符串**回传 | 只认数字 ❌ | 字符串/数字都认 ✅ |

mock 已改成"只认 `cmd`、回包 id 用字符串"，12/12 仍 PASS——这次通过才说明与真实扩展线协议一致。

补充：**扩展侧当前批次同样未实现配对 HMAC**（`onAuthChallenge` 明确拒绝），
所以"认证缺失"不是 Rust 单方面的问题；双方都只能本机非严格模式。
同样核对过 **event 帧**：Node 侧 `sendInstanceEvent` 有定义但**全仓无调用点**，
即双方当前都不发事件帧——也不是 Rust 单方面缺口。

**过程中修掉一个真实并发缺陷**：daemon 原来是**单线程内联 accept**，一个 `/ws` 长连接会把所有 `/rpc` 卡死（e2e 实测：浏览器 RPC 等待 30s 直到 WS 读超时）。
现改为**每条连接一个线程**，`daemon.stop` 用 `AtomicBool` + 自连接唤醒 accept 循环。

**另一个实测发现**：给 `bb-cli` 内嵌 86 KB 的 `protocol/methods.json` 后，冷启动从 ~6.8ms 涨到 ~9-11ms。
已改为**运行时读文件**（与 Node CLI 一致，按可执行文件相对路径查找），二进制回落到 508 KB，冷启动回到 0.455× BSK。

### 2.7 命令转发与口径说明（round 18）

**实现了什么**：`crates/bb-daemon/src/bridge.rs` 把 session/instance 归属的方法变成真实往返
`{type:'call', id, method, params}` → 扩展 → `{type:'call-res', id, ok, result|error}`。

校验顺序与 Node 完全一致（这是错误码能逐一对上的原因）：
1. `schema.required` 缺参 → `E_BAD_ARG`（新增 `protocol/schemas.json` 契约，155 方法 / 17 个带必填）；
2. `session` 归属方法缺会话或会话未登记 → `E_NO_SESSION`；
3. 没有任何已连接扩展 → `E_NO_BROWSER`；
4. 转发并等待（默认 60s，可用 `timeoutMs` 覆盖）；超时 → `E_TIMEOUT`；写入失败/断开 → `E_NO_BROWSER`。

会话绑定：`session.start` 成功后从响应取 `sessionId` 绑定到实例，后续带该 session 的方法路由到同一实例。

**口径必须说清（防止自我夸大）**：

| 指标 | 数值 | 这意味着什么 |
| --- | --- | --- |
| `diff-daemon-matrix` | **164/164（100%）** | **无扩展连接时**，每个方法的 HTTP 状态 + ok + 错误码都与 Node 一致（校验顺序、作用域都在内）。**不代表**扩展执行路径已被验证 |
| `ws-e2e` | **8/8** | 握手、hello-ack、ping-pong、注册/注销，以及 `session.start` → `click`（带会话路由）两条**真实转发链路** |

所以准确表述是：**daemon 的"无扩展错误路径"已逐方法对齐；转发通道已端到端打通 2 条链路；
164 个方法在"有扩展时"的执行正确性尚未逐条验证**（需要真实扩展或更完整的 mock）。

### 2.8 并发与长稳（round 19）

| 项 | 结果 | 口径 |
| --- | --- | --- |
| CLI 并发（N=32 × 3 轮，两次独立测量） | 墙钟 **0.93–0.96×**（165/172 ms 与 248/266 ms 两次）；单进程 p50 **1.04×**；双方 0 失败 | 各自守护 daemon，BSK 关浏览器等待；含进程启动 |
| 长稳 soak | `daemon-soak --seconds=5400 --requests=200000` 后台运行中（跨轮继续），产物 `reports/phase3/soak-long.json` | 真实时间维度；72h 仍需独立机器 |

**诚实解读**：并发**差距不大**——聚合墙钟我们略快（4.5%），但单进程 p50 我们略慢（4%），
原因是 Rust CLI 二进制在补齐命令面后从 388KB 涨到 508KB。不能宣称"并发大幅领先"。

### 2.9 MCP 工具面补齐（round 20）

**做了什么**：把此前"协议有实现、MCP 没入口"的 4 个方法补齐，并补上 BSK 的 `record_await`：

| 新工具 | 对应方法 | 说明 |
| --- | --- | --- |
| `browser_snapshot` | `snapshot` | 只暴露协议真支持的参数（不暴露 max_depth/max_tokens——暴露了就是死参数） |
| `browser_wait_for_navigation` | `wait-for-navigation` | 超时返回 timedOut，不假装成功 |
| `browser_screenshot_read` | `screenshot.read` | 流式截图分块读取 |
| `browser_screenshot_release` | `screenshot.release` | 流式截图收尾释放 |
| `browser_record_await` | `record.status`（轮询实现） | 对齐 BSK 语义；返回 `waited_ms` / `timed_out`，不谎报 |

**为什么这次能做**：round 8 尝试时触发了 23 个跨表面不变量失败。这次逐项同步了 5 处生成物：

| 表面 | 改动 |
| --- | --- |
| MCP 注册 + 策略 | `mcp/tools-extra.mjs`、`tool-methods`、`TOOL_TITLES`（5 条，审批分级 none 88→93） |
| 契约冻结 | `protocol/mcp-tools.json`（100 工具）、`protocol/*` 重新生成（tools=100） |
| Node SDK | 目录自动派生；`sdk/index.d.ts` 的 `ToolName` union +5 |
| Python SDK | `gen-tool-catalog.mjs --write`（100 工具）+ `PAGINATED_TOOLS` +1 |
| DSH 插件三方对照 | `MCP_TO_PLUGIN` +5 条豁免；移除 4 条"已暴露方法"的过期豁免 |

**验证**：

| 项 | 结果 |
| --- | --- |
| MCP 自检 | **216/216** |
| Node vs Rust MCP 差分 | **100/100 工具逐字一致**（0 未声明差异） |
| MCP/SDK/Python/插件单测 | 全绿 |
| Rust 测试 | **406** 全绿 |
| 全门禁 | **25 步：24 PASS + 1 PASS-WITH-SKIP + 0 FAIL** |

**仍不成立的部分（如实）**：**参数面超集**没有达成。BSK 384 个参数我们覆盖 207（53.9%），
其中 100 个是 BSK 的策略字段（context_id/depends_on/expect 等）我们**刻意不抄**，
真正缺的是 click.capture_id / image_x / image_y / modifiers / timeout_ms 这类 27 个参数名。
这些要动 click/fill 等既有工具的 schema（会改变已发布客户端的入参），属产品决策，不在本轮范围内。

### 2.9.1 可靠性：90 分钟长稳实测（round 31）

| 项 | 数值 |
| --- | --- |
| 持续时长 | 5,400 s（90 分钟） |
| 请求量 | **6,264,133** 次（1,160/s） |
| 失败 | **0** |
| 串行 20 万次 | p50 0.799 ms / p95 1.739 ms / p99 2.876 ms |
| 并发 64 | 32 ms，0 失败 |
| 泄漏 | 句柄 Δ0、线程 Δ-3、RSS **Δ-0.04 MiB** |
| 累计（6 轮） | 6,506,133 次请求 / 0 失败 |

**边界**：这是 90 分钟密集请求，不是 72 小时；72h soak 未做（单会话无法连续运行 72h）。

### 2.10 带 daemon 的命令面一致性（round 23）

此前 `cli-matrix` 只在"没有 daemon"时比错误码，这会掩盖一类真实错误：
**Rust 侧调用了错误/不存在的方法名**——没 daemon 时两边都报 `E_DAEMON`，看起来一致；
daemon 在线时错误方法名会变成 404 `E_UNKNOWN_METHOD`。

新增 `tools/migration/diff-cli-matrix-daemon.mjs`：起一个隔离 Node daemon（无扩展/无浏览器），
逐条比对 **退出码 + error.code + ok**。

| 口径 | 结果 |
| --- | --- |
| 带 daemon 一致率 | **129/133（97.0%）**；不一致的 4 条正是**声明未实现**的 exec/install-skill/mcp-install/update |
| Rust `E_UNKNOWN_METHOD` 次数 | **0**（说明 133 个命令调用的方法名全部存在） |
| 无 daemon 一致率 | 129/133（同上 4 条） |

**这轮抓到的真实语义差异（已修）**：

1. `tab *`：Node 先连 daemon（不可达报 `E_DAEMON`），连上后才发现没会话 → `E_NO_SESSION`；
   Rust 原来直接报 `E_NO_SESSION`、且错用参数错误退出码 2。已改为"先探 daemon 再查会话"，退出码 1。
2. `debug status`：Node 取 `debug.current` 失败后回退 `debug.history`，仍失败也返回 ok 空摘要；
   Rust 原来直接透传错误。已按同样顺序实现，并且**探针失败不输出失败信封**（否则污染 --json）。
3. `debug operations`：Node 调 `operations.list`（无会话也能成功），Rust 错映射成 `debug.history` → `E_NO_SESSION`。已修正。

已进全门禁（`cli-coverage-with-daemon` 步骤），并只对 5 个声明未实现的命令放行。
