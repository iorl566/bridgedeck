# BridgeDeck 全面超越 BSK 0.6.0 规划

> 制定：2026-12-02。基线：`docs/BSK-VS-BRIDGEDECK-FULL-COMPARISON.md`、`docs/BSK-0.6.0-FULL-PARITY-AUDIT.md`、
> 竞品源码 `.ref/bsk-0.6.0-src`、实测报告 `reports/`。
> 已确认决策（2026-12-02）：① 交付**收敛为单 exe 主线**；② 策略层**保持自研 context/lease 模型**，
> 用差分证明等价或更严；③ 72h soak 与跨平台实测**有干净机器 / 可加白名单**；
> ④ **删除 `bb-core`**，daemon 为唯一真理源；⑤ 发布扩展为 **JS**，TS 扩展做到 **≥200/222** + 显式登记；
> ⑥ **72h 放在全部工作项完成后的最终验收阶段**，开发期只跑 90 min 短稳；⑦ 主指标改为 **RPC + 端到端**，
> warm 降为观测项；MCP 旧路径迁移按"安装器重写 + `doctor --fix`"（第 3 项回复与第 2 项重复，按推荐默认落库，如有异议随时改）。
> 约束（沿用迁移红线）：不打 tag、不发商店、扩展不改 Rust；产品代码与发布文档不出现参考实现名
> （本文件与 `BSK-*` 系列属内部资料，`tools/product-name-check.mjs` 的 `MD_SKIP` 已排除）。

## 0. 一页结论

1. **真正的差距比对照文档写的少，但证据比它写的更要命。** 复核后：2 条"差距"结论不成立
   （BSK daemon 没有租约仲裁、BSK recipe 没有 if/loop/分支），1 条口径错误
   （所谓 100 个策略字段只是 4 个字段名），另有 5 处数字/命令/标签失真。
   不先纠偏，预算会花在"抄 BSK 根本不存在的东西"上。
2. 剩余真差距只有 **4 个能力面**（scope 路由、队列失败语义/诊断、WAL 四态与闸门、设备代际事务）
   和 **4 个交付面**（单 exe、跨平台实测、72h soak、TS 扩展证据）。
3. "全面超越"的判定不是"功能像 BSK"，而是 **L1 覆盖全绿 + L2 ≥6 维严格更优 + L3 ≥10 项 BSK 无法复现 +
   证据零冲突**，由新门禁 `tools/migration/surpass.mjs` 计算，并带负向自检。
4. 总量 **≈127 人日**（115 工作项 + 12 缓冲）；3–4 轨并行 **≈8 周**，单人串行 ≈25 周。关键路径 W2（daemon 深度，40 人日），
   必须双人拆包。**72h soak 不在开发期挂机**，移到 B6 最终验收（全部工作项完成后），故整体交付 ≈8 周 + 3 天。
5. 未来 10 个工作日先做 5 件事：修 `stop_all` 真实缺陷、证据纠偏、单 exe 技术验证（冷启动门禁）、
   **删除 `bb-core`**、`rust-ci` 上远端。

## 1. "全面超越"的可度量定义

### 1.1 三层定义

| 层 | 定义 | 判定门槛 |
| --- | --- | --- |
| **L1 覆盖** | BSK 0.6.0 的每个能力面都有实现，或有**带证据的等价/更严语义**；不接受"刻意不抄"作未解释差异 | 12/12 维度无 ❌、无"未验证" |
| **L2 领先** | 可量化维度严格更优：比值 ≤0.8，或通过数 ≥ BSK+8，或 BSK 无同类可复跑证据 | ≥6 个维度 |
| **L3 不可复现** | BSK 结构上无法提供、且我们有可复跑证据的能力 | ≥10 项 |

判定规则：

- **R1 同机同时段**：性能对比必须同机、交替采样（20+20 取中位），双方二进制 sha256 入报告。
- **R2 一个命令一条证据**：每条结论必须对应一个**真实存在**的 `node tools/...` 或 `cargo test` 命令；文档里的命令名不得虚构。
- **R3 数字单一源**：文档/验收单里的头条数字必须等于 `reports/surpass/verdict.json` 的字段，不允许手抄。
- **R4 未验证不算领先**：任何"待复验/环境阻断"不计入 L2，只能标 `partial`。
- **R5 负向可证伪**：`surpass.mjs --inject-regression=<维度>` 必须让总判定变红。

### 1.2 12 维超越矩阵

| # | 维度 | 现测（2026-12-02） | 超越判据 | 证据源 | 门禁 |
| --- | --- | --- | --- | --- | --- |
| D1 | 冷启动 | 7.28 ms vs 14.97 ms（0.486×） | 单 exe 后 **≤0.55× 且绝对 ≤9 ms** | `reports/phase1/startup-spike.json` | `startup-spike --n=40` 交替 |
| D2 | 延迟口径 | RPC p50 0.951 / p99 2.362 ms；任务 161.4 s vs 167.3 s；warm 两套数（0.693×/0.86×） | **RPC p50 ≤1 ms、p99 ≤5 ms；40 任务总时长 ≤0.8×BSK；warm 降为观测项 ≤0.6×** | `reports/phase3/soak-reps-summary.json`、`docs/comparison/` | `daemon-soak --node-too`、`compare/run.mjs` |
| D3 | 并发 | daemon 32 路 wall 43.6–44.4 ms、0 失败；CLI 进程 0.959× | **32 路 wall ≤50 ms、失败 0**；CLI 进程并发只记事实，不再作 2× 门 | `reports/phase3/daemon-concurrency.json` | `daemon-concurrency.mjs` |
| D4 | 包体与交付 | 4 二进制合计 4,913,424 B（对照文档写 4.02 MB，已过期） | **单 exe ≤8 MB 且 ≤0.3×BSK（26.26 MB）** | `target/release/`、`reports/surpass/` | `single-exe-size` |
| D5 | 可靠性 | 90 min / 6,504,133 请求 / 0 失败；72h 未做 | **单 run ≥72 h 连续**，0 失败、RSS 斜率 <1 MiB/24h、句柄 Δ≤48、末小时 p99 ≤1.5×首小时 | `reports/phase3/soak-72h.json` | `daemon-soak --seconds=259200` |
| D6 | 安全与升级信任根 | sha256 + hmac + ed25519、SBOM、可复现、黑盒 fuzz；BSK 仅 sha256 | 验签链 ⊇ BSK，且逐字节可复现 + CI deny/audit 出真实结论 | `reports/phase3/{reproducible-build,fuzz-inputs}.json` | `reproducible-build.mjs`、CI |
| D7 | 能力面 | CLI 133/133、daemon 164/164、MCP 100 工具 strict 0；策略 4 字段未接协议层 | **矩阵 100% + 4 字段差分等价 + 0 条未解释差异** | `protocol/*.json`、`docs/MCP-PARAM-PARITY.md` | `diff-*-matrix.mjs`、`mcp-surface --strict` |
| D8 | 真实任务 | 26/27 vs 16/27（证据标签是 0.5.0/0.3.1，待修） | **≥40 项、通过 ≥BSK+8、BSK 独有通过 0、总时长 ≤0.8×** | `docs/comparison/runs/<date>/` | `compare/run.mjs` |
| D9 | 跨平台 | 代码可移植；Linux/macOS 未实跑；远端无 `rust-ci` | 三平台 CI 全绿 + 每平台 lifecycle + status/mcp 冒烟 | `reports/surpass/platform-*.json` | CI artifacts |
| D10 | 扩展 | JS 222/222；Rust+JS 11/11；Rust+TS 11/11；TS 78/222 无 artifact | **JS 222/222 保持；TS e2e artifact ≥200/222；Rust+TS 11/11** | `reports/phase3/real-extension-*.json` | `real-extension-e2e.mjs` |
| D11 | 运维可诊断 | doctor 类能力分散在 `release-check`/`update-state`/handover | **doctor 聚合（版本 skew/升级状态/遗留文件/扩展连接）+ 升级演练 10/10** | `reports/release-readiness.json` | `drill-switches.mjs` |
| D12 | 证据可信度（元） | 8 处失真（§2.1） | **头条数字 = verdict 字段、命令全部存在、版本标签一致、生成链无漂移** | `reports/surpass/verdict.json` | `evidence-integrity.mjs` |

**L2 计数**：D1/D2/D3/D4/D5/D6/D7/D8/D9/D10/D11/D12 共 12 个候选，门槛 ≥6；未达 6 项即判定"未超越"。

## 2. 现状纠偏（先做，否则方向错）

### 2.1 九条需要修正/推翻的对照结论

| # | 对照文档说法 | 复核证据（2026-12-02） | 影响 | 处理 |
| --- | --- | --- | --- | --- |
| C1 | "daemon 完整 scopes/lease 仲裁：scopes 55 KB + lease ~115 KB、lease-arbitration/registry" | `.ref/bsk-0.6.0-src/crates` 全树 `arbitration\|LeaseRegistry` **0 命中**；BSK 控制权在扩展 `apps/extension/src/cooperation/controller.ts`。我方 `crates/bb-daemon/src/tab_control.rs` 已有 priority/preempt/queue/lease/epoch | 把"抄租约仲裁"的预算移到真差距（scope 路由/WAL/设备代际/队列语义） | 对照文档 §7 加更正；规划按真差距重排（§4） |
| C2 | "recipe v2：if/loop/human gate/分支" | `bsk-cli/src/cli/recipe/model.rs:10` `RECIPE_VERSION=1`；struct 只有 `Recipe{segments…}`/`Segment`/`Step`/`Until`/`Interrupt`（`:253/:306/:341/:375/:394`），**无 Block/loop/if 语法** | "落后 BSK"其实不成立；真差距是 **Rust CLI 落后自家 Node 链**（`lib/recipe-blocks.mjs`、`lib/recipe-engine.mjs` 已有块引擎） | 改写为"Rust recipe 对齐自家 Node"，做完即超越 BSK（§5.1） |
| C3 | "100 个 BSK 策略参数刻意不抄" | `tools/migration/mcp-surface.mjs` 的 `bskPolicy=100` 是 **4 个字段名**（`context_id`/`observation_id`/`expect`/`depends_on`）× 32 个 `tool_*_params.json` 的 (tool,param) 对 | 不是 100 个独立字段；协议层补齐 4 字段只要 M 级，且不动 MCP 表面（0 处生成物变化） | 协议层补齐 + 差分证明（§5.2） |
| C4 | "真实任务 26/27 vs 16/27" | `docs/comparison/runs/2026-12-02-bsk-0.6.0/bsk.json` 的 `display` 是 **"BSK 0.5.0"**，`bridge.json` 是 **"BridgeDeck 0.3.1"**，`report.md` 标题同 | 头条数字版本标签不可引用 | 修 `tools/compare/run.mjs`：运行时读 `--version` + sha256 写入；重跑（§6.1） |
| C5 | 复现命令 `node tools/migration/bsk-vs-bridgedeck-tasks.mjs` | **该脚本不存在**；真实 runner 是 `tools/compare/run.mjs`，`verify-all.mjs:258` 直接读 JSON 证据 | 文档命令不可跑 | 更正命令；`evidence-integrity.mjs` 校验命令存在（§6.1） |
| C6 | 头条数字多源冲突 | warm：`reports/phase1/warm-rust.json` p50 13.704 / bsk 15.969（0.86×）vs `reports/gate/warm-rust.json` 11.505 / 16.589（0.693×）；MCP 参数覆盖在 3 份文档分别是 207/221/246；`MIGRATION-ACCEPTANCE.md` §3 仍写"CLI 4 个命令未实现"，而 `crates/bb-cli/src/commands/state_ops/` 下 exec/install_skill/mcp_install/recipe/update 全部已实现 | 验收单与门禁自相矛盾 | 一次性重生成 + 数字只从 verdict 取值（§6.1/§10） |
| C7 | 跨平台"代码可移植（仅 Windows 实测）" | `rust-ci.yml` 在仓库里，但 GitHub API 显示远端 11 个 workflow **没有 rust-ci**（从未运行）；`release-cli.yml` 只打 Node stage；`real-browser-e2e` 仅 Windows | "可移植"零证据 | 推远端 + 三平台任务 + artifacts（§6.2） |
| C8 | "TS 扩展 Node 链 78/222" | `reports/phase3/` 无 `real-extension-ts-e2e.json`，只有文档引用；TS 侧大量方法显式 `E_NOT_IMPLEMENTED`（`apps/extension/src/runtime/commands.ts:467`，`commands.ts` 仅 17 个命名 `add()`） | 该数字不可引用 | 干净机复跑落盘 + 分批补 handler（§7） |
| C9 | 包体"4.02 MB" | `target/release/` 实测 bb-cli 968,192 + bb-daemon 1,766,400 + bb-mcp 1,081,344 + bb-remote 1,087,488 = **4,913,424 B** | 数字过期 | 每次由构建产物直接算（§6.1） |

### 2.2 调研中发现的两个真实缺陷（P0，立即修）

1. **`stop_all` 不释放 tab 控制权**：`crates/bb-daemon/src/bridge.rs:312` 先 `remove_session_record`，
   随后 `:317-322` 才用 `session_record` 取 `tabId` 调 `detach_session` —— 记录已删，取值恒 `None`，
   于是 `detach_session` 永不执行，租约/控制权残留到 TTL 过期。
   修复：先取 `record` 与 `tabId` 再删记录；补集成测试 `stop → control_status 无 holder`。
2. **`bb-core` 与 daemon 双实现并存**：`crates/bb-core`（LeaseArbiter/CommandQueue/SessionMachine）
   未被 `crates/bb-daemon/Cargo.toml` 依赖（只依赖 bb-audit/bb-client），daemon 另有 `tab_control.rs`/`session_queue.rs`。
   两套真理源会随 W2 改动漂移。**已决策：删除 `bb-core`**（2026-12-02），daemon 为唯一真理源；
   W2.6 执行 1 人日（删 crate、清 workspace/CI 引用、测试全绿）。

## 3. W1：单 exe 主线（用户决策）

### 3.1 目标形态

一个 `bb` 可执行文件承担五种角色：CLI、daemon、MCP stdio、remote 客户端、更新器
（与 BSK 同构，但保留我们的验签链）。发布物只有 `bb.exe` / `bb`（各平台一个），
daemon 自拉起 = `current_exe + ["daemon"]`，MCP 配置写 `bb mcp`，远程入口 `bb remote`。

```text
bb [全局选项] <业务子命令…>     # 默认角色：CLI（133 命令不变）
bb daemon start|status|stop|logs  # 角色：daemon（detached，自动拉起用）
bb mcp                            # 角色：MCP stdio 服务
bb remote ...                     # 角色：远程 TLS 客户端（原 bb-remote）
```

### 3.2 设计要点

- **lib 化**：`bb-cli`/`bb-daemon`/`bb-mcp`/`bb-remote` 各暴露 `pub fn run(args) -> ExitCode`，
  `crates/bb` 只做分派；不复制业务代码。
- **冷启动隔离**：角色分派发生在任何重初始化（MCP 100 工具契约、status 模板、ring）之前；
  CLI 快路径不触碰 daemon/MCP 的静态数据，避免 0.47× 冷启动优势被吃掉。
- **daemon 自拉起**：`crates/bb-cli/src/rpc.rs` 的 `daemon_binary` 改为 `current_exe() + "daemon"`；
  `crates/bb-daemon/src/handover.rs` 的替代进程同样用 `current_exe() + "daemon"`。
- **MCP 配置迁移**：`bb mcp-install` 改写已有条目为 `bb mcp`；`bb doctor` 检测指向旧 `bb-mcp.exe` 的失效配置并给修复命令。
  不承诺永久保留旧文件名（阶段性可用 argv[0] 别名兼容，但不进发布物）。
- **更新为单文件事务**：清单按平台一个产物（zip 内一个 `bb`），sha256 + hmac-sha256 + ed25519 校验 →
  Windows `rename` 让位 + 写新文件 + `bb --version` 自检 + 20 s handover + 失败回滚；
  `update_install.rs` 从"4 文件备份/替换/回滚"改为"单文件 + 旧布局迁移"。
- **旧布局迁移**：检测 4 文件安装 → 备份 → 安装 `bb` → 停旧 daemon → 新 daemon 接管 → 清理 `old-*`；
  迁移失败保留 4 文件并回滚（一条命令可退）。

### 3.3 工作项

| 项 | 改哪里 | 人日 | 验收 |
| --- | --- | --- | --- |
| W1.1 四个 crate lib 化入口 | `crates/{bb-cli,bb-daemon,bb-mcp,bb-remote}/src` | 3 | 旧二进制行为不变（diff-cli/daemon 矩阵） |
| W1.2 `crates/bb` multicall + 角色分派 | 新 crate `crates/bb` | 2 | `bb --version`/`bb daemon`/`bb mcp`/`bb remote` 四角色冒烟 |
| W1.3 daemon 自拉起 + handover 用 current_exe | `rpc.rs`、`handover.rs`、`update_check.rs` | 2 | autostart_cli、handover 集成测试 |
| W1.4 MCP 配置迁移 + doctor 检测 | `mcp_install.rs`、`doctor`、SDK 文档 | 2 | 30 客户端 dry-run + 真写；旧路径检测用例 |
| W1.5 update 单产物 + 4→1 迁移 + 回滚 | `update_cmd.rs`、`update_install.rs`、`update_state.rs` | 4 | 安装/回滚/迁移真实文件测试；篡改负例 |
| W1.6 打包/发布脚本/可复现/尺寸门禁 | `tools/package-rust.mjs`、`release-cli.yml`、`reproducible-build.mjs` | 2 | 两次构建逐字节相同；单 exe ≤8 MB |
| W1.7 单 exe 冷启动/失败回退门禁 | `startup-spike.mjs`、spike 报告 | 2 | `bb --version` p50 ≤0.55× 且 ≤9 ms（n=40 交替） |
| **合计** | | **17** | |

### 3.4 硬门与回退

- **Go/No-Go**：第 1 周 spike 若单 exe 冷启动 >0.60×，先做静态数据延迟加载再复测；两轮仍不过则
  **缩范围**为"保持 4 文件构建、发布物打单文件包"（该回退不改变能力面，只放弃"真单 exe"宣传）。
- 单 exe 不得让 CLI 命令面/协议/验收任何一项退化（`verify-all` 全绿是前提）。

## 4. W2：daemon 深度（真差距，关键路径）

### 4.1 能力面与落点

| 组 | 内容 | 我方落点 | 人日 | 验收 |
| --- | --- | --- | --- | --- |
| W2.1 scope 路由 | 5 类宿主 env + `--scope`/session 解析；`default` 多会话时拒绝静默劫持（`AmbiguousImplicitSession`）；tombstone LRU 256；每 scope 启动锁；`c1..c32`/`o1..o32` 短别名；隐式 target context 注入 + 切 tab 失效；浏览器代际守卫 | 新 `scope_registry.rs` + `bridge.rs` 前置 | 10 | 单测（env×scope/别名 cap/代际）+ 双会话集成 + 回放 |
| W2.2 会话/租约生命周期 | 修 §2.2 的 `stop_all`；活动租约 RAII + 空闲回收；teardown 12 张表对账 | `bridge.rs`、`state.rs`、`tab_control.rs` | 3 | `stop → control_status` 无 holder；reaper 单测；长稳句柄不涨 |
| W2.3 队列 | 同会话并发**快速失败** `E_SESSION_BUSY` + `activity/wait` 数据；`debug(activity/wait)` + `wait_idle`；取消/超时四类终态补偿；queued→forwarded 原子提升；**队列指标**（wait P50/P95、各优先级服务数、饥饿上界） | `session_queue.rs`、`bridge.rs`、`rpc.rs` | 9 | 4 分支单测；并发双 CLI；`queue.metrics` 报告 |
| W2.4 WAL | 四态 `Dispatched→Settled/Unknown/Reconciled`；重启把残留 Dispatched 提升 UNKNOWN；**变更前 UNKNOWN 闸门**；结果分类（effect/dispatched/press_sent/reason/码）；fsync 原子 compact、0600、512 KB 上限；session 结束结算；sync 自动 reconcile；目标摘要脱敏；**崩溃点矩阵**（append 前/后、forward 前/后、finish 前/后、fsync 前/后） | `intent_wal.rs`、`bridge.rs`、`policy.rs` | 9 | 12 分支单测；强杀重启矩阵报告；敏感值不落盘断言 |
| W2.5 设备代际事务 | 设备 `gen/pending(txn,gen,key)/replaces/status`；`stage(expected_gen,txn)`→`commit` 原子换钥 + 同事务吊销 replaces；激活身份闸（`AlreadyPaired`/`ReplaceMismatch`）；吊销等连接关闭；模式 `warn/required/trust_local`；写成功才发布内存 + fsync 原子替换；预认证读限额 | `pairing.rs`、`local_auth.rs`、`ws.rs` | 8 | 迁移/代际跳变/写失败不发布单测；双浏览器换绑集成（daemon 侧） |
| W2.6 删除 bb-core（已决策） | 删 crate + 清 workspace/CI/文档引用，daemon 为唯一真理源 | `crates/bb-core`、`Cargo.toml`、`ci/` | 1 | 引用 0 命中 + 测试全绿 |
| **合计** | | | **40** | |

### 4.2 超越项（与 W2 同批做，进 L3）

- 队列公平性可观测：`queue.metrics` + 1000 次回放曲线 + 饥饿上界断言（BSK grep 无 priority/fairness/metrics）。
- 租约不变量检查器 + 确定性压力回放（holder 唯一、epoch 单调、waiter 不重复、租约 ≤30 min、history 链完整；
  N=32 会话 × 1000 操作、固定种子可复现、失败 dump）。
- 三链对账 `audit ↔ WAL ↔ run_log`：operation 互证 + 哈希链校验 + 孤儿报告（`ledger.reconcile` 孤儿=0）。

> 扩展侧 `control_policy`/人类接管属于扩展红线范围，不纳入 W2 工时；daemon 只保证协议面。

## 5. W3：编排与工作流层

### 5.1 recipe blocks（Rust 对齐自家 Node，做即超越 BSK）

Node 链已有块引擎（`lib/recipe-blocks.mjs`、`lib/recipe-engine.mjs`：human→request-help、loop times≤50+until/breakOn、
if/then/else、url*/selector/expression/negate 条件），Rust `recipe_cmd.rs` 仍只有扁平 method+params 步骤。
补：`project_blocks()`、`eval_block_condition()`、`run_human_gate()`（走 `request-help` RPC）、递归块风险审批、
`validate_steps` 扩展。**10 人日**，验收 `cargo test -p bb-cli --test recipe_cli` + `tests/unit/recipe-engine.test.mjs` 双跑一致。

超越点（BSK 线性 recipe 做不到）：loop 预算（`E_RECIPE_BUDGET`）、人审 gate 审计留痕（approver/gate id/stepsHash）、
dry-run 全路径模拟（if 取两分支、loop 只 plan）、确定性回放（固定 seed/clock，两次 report 哈希相等）。

### 5.2 策略四字段（协议层 + 差分证明）

`context_id`（已部分实现，补 target 复用/一次性消耗语义）、`observation_id`（一次性基线令牌）、
`expect`（≤16，输入前校验 `text/value/checked/attribute/exists`）、`depends_on`（≤16 决策区域）。
经 `policy.rs`/`control_context.rs` 接入，**MCP 表面不扩**（`protocol/*.json` 参数级增量，schemaHash 变更可控）。
**5 人日**。验收：`node tools/migration/mcp-surface.mjs --strict` exit 0 + BSK fixture 双跑差分报告
（逐用例：同输入 → 我方拒绝=B SK 拒绝 或 我方更严且给出理由）。

### 5.3 plan→ref 绑定 + `E_STALE_REF`

执行前用 `plan` 预检 + `refs.negotiate` + VOM diff；ref 漂移即停、**零发送**并返回 `E_STALE_REF`。
**1.5 人日**（BSK 是"先解析再发送"，plan 不参与 ref 解析 —— 做完即超越）。

### 5.4 小计

| 项 | 人日 |
| --- | --- |
| 5.1 recipe blocks | 10 |
| 5.2 策略四字段 + 差分 | 5 |
| 5.3 plan→ref | 1.5 |
| 5.4 超越项收尾（预算/留痕/回放用例） | 1.5 |
| **合计** | **18** |

## 6. W4：证据与长稳（超越的地基）

### 6.1 证据完整性（先于一切判决）

- 修 `tools/compare/run.mjs`：运行时读双方 `--version` + 二进制 sha256，写进 run JSON；报告标题同源。
- 更正所有虚构命令（如 `bsk-vs-bridgedeck-tasks.mjs` → `tools/compare/run.mjs`）。
- `acceptance.mjs`/`final-evidence.mjs` 由 `reports/` 一次性重生成；删除"CLI 4 命令未实现"等过期结论。
- 新增 `tools/migration/evidence-integrity.mjs`：解析文档里的 `node tools/...` / `cargo ...` 命令 → 断言脚本存在；
  断言 headline 数字等于 `reports/surpass/verdict.json`；断言运行报告 `display` 版本与二进制 `--version` 一致。
- 包体/参数面/验收项数等易漂移数字改为生成物（不再手写）。
- **4 人日**，验收 `node tools/migration/evidence-integrity.mjs` exit 0 + `verify-all` 全绿。

### 6.2 跨平台三平台实测

- 把 `rust-ci.yml` 推上远端并跑起来：`fmt/clippy/test` + daemon 冒烟（启动→`bb daemon status`→stop）+
  `bb mcp` tools/list + 契约 `--check`；`release-cli.yml` 增加 Rust stage。
- 每平台把结果 JSON 落到 `reports/surpass/platform-{win,linux,mac}.json`（版本、sha256、步骤、耗时）。
- Windows 保留 Edge E2E；Linux/macOS 先做无浏览器冒烟，真浏览器 E2E 另列。
- **4 人日**，验收三平台 job 绿 + artifacts。

### 6.3 72h soak（单 run，移到最终验收）

- **已决策：开发期不挂机。** 全部工作项（B1–B5）完成、`surpass.mjs` 除 D5 外全绿后，才进入 B6 终验阶段，
  在干净机 / 白名单（存证排除项）跑 `--seconds=259200 --max-rps=50 --sample-every-sec=600`。
- 开发期只保留 90 min 短稳（`daemon-soak.mjs --seconds=5400`）作为回归，不宣称 72h。
- 通过标准：连续 ≥259200 s 且 pid/uptime 不变；0 失败（排除注入 404）；handles Δ≤48；RSS 斜率 <1 MiB/24h；
  末小时 p99 ≤1.5×首小时；报告含二进制 sha256、版本、机器/AV 状态、审计连续性、进度检查点。
- 分段/重启再计时**只能标 partial**，不计入 D5。
- **3 人日**（含 3 天挂机窗口），B6 阶段执行；失败即回到对应工作流修复后重跑，不对外宣称超越。

### 6.4 性能口径修正

- warm 保留为观测项（≤0.6×），主指标改为 RPC（p50 ≤1 ms / p99 ≤5 ms）+ 40 任务端到端总时长（≤0.8×）。
- 并发只认 daemon RPC 32 路（wall ≤50 ms、失败 0）；CLI 进程并发 0.96× 作为事实记录。
- 冷启动按 D1 门禁；单 exe 后重测。
- **3 人日**，验收 acceptance 重生成且与 gate 一致。

### 6.5 BSK 能力探针

新增 `tools/migration/bsk-capability-probe.mjs`：对 `.ref/bsk-0.6.0-src` grep + `bsk.exe` strings 断言能力
（如 `arbitration|LeaseRegistry|priority|fairness`、recipe 语法元素、验签算法），输出 `reports/surpass/bsk-capability.json`。
对照文档里每条"BSK 有/没有 X"都改为引用该文件，避免再次靠人读源码下结论。
**2 人日**。

### 6.6 `surpass.mjs`

见 §10。**4 人日**。

| 项 | 人日 |
| --- | --- |
| 6.1 证据完整性 | 4 |
| 6.2 跨平台 | 4 |
| 6.3 72h soak | 3 |
| 6.4 性能口径 | 3 |
| 6.5 能力探针 | 2 |
| 6.6 surpass.mjs | 4 |
| **合计** | **20** |

## 7. W5：扩展与真实站点

- **7.1 TS 扩展干净机复验**：`node tools/migration/real-extension-e2e.mjs --ext-dir apps/extension/.output/chrome-mv3`
  落盘 `reports/phase3/real-extension-ts-e2e.json`；锁 WXT 版本、产物入档。**2 人日**。
- **7.2 真实站点 13 项 TODO**：BFCache overlay 对账、迟到 `RECORD_QUERY`/`HELP_QUERY`、toast `timedOut`、
  VOM 负 z-index、ProseMirror caret 接受规则、file chooser fencing、upload drop 遮挡夹具、press 每步 abort、
  exFAT 无硬链接落盘、captureVisibleTab 兜底等（见 `docs/REAL-SITE-REGRESSION.md`）。**5 人日**，验收：每项有夹具/单测，关 ≥10 项。
- **7.3 TS handler 补齐（已决策）**：发布扩展为 JS；TS 只补到 **≥200/222**，剩余方法显式 `E_NOT_IMPLEMENTED` 登记。
  **7 人日**。若日后要 TS 成默认发布扩展，另立 +10 人日、总期 +1.5 周的变更单，不在本规划内。
- **合计 14 人日**（默认方案）。

## 8. 严格超越清单（L3，≥10 项，BSK 结构上无法复现）

| # | 超越能力 | 验收证据 | 为什么 BSK 做不到 |
| --- | --- | --- | --- |
| L1 | 单 exe ≤8 MB + 更强信任根（sha256+hmac+ed25519） | `reports/surpass/single-exe.json`、verify 负例 | BSK 26.26 MB、仅 sha256 |
| L2 | 冷启动 ≤0.55× 且同步单文件 | `startup-spike` 交替 40 次 | BSK 单文件 23 ms 量级 |
| L3 | 队列公平性指标 + 饥饿上界 | `queue.metrics` 报告 + 1000 次回放 | BSK 无 priority/fairness/metrics（探针 0 命中） |
| L4 | 租约不变量检查器 + 确定性回放 | N=32×1000 回放报告 | BSK daemon 无租约仲裁 |
| L5 | WAL 崩溃点矩阵（8 点 × 四态） | 强杀矩阵表 | BSK 只有重启提升 UNKNOWN 的单测 |
| L6 | 设备代际事务线性化证明 + 按 token 吊销 | stage↔commit 崩溃矩阵 + 双浏览器换绑 | BSK 无崩溃矩阵/性质断言 |
| L7 | 三链对账 audit↔WAL↔run_log（孤儿=0） | `ledger.reconcile` 报告 | BSK 三模块互不引用 |
| L8 | recipe blocks + 预算 + 人审留痕 + 确定性回放 | `recipe_cli` 集成 + 两次 report 哈希相等 | BSK recipe 线性（无 if/loop） |
| L9 | plan→ref 绑定、`E_STALE_REF` 零发送 | 漂移用例：非只读 RPC 计数=0 | BSK 先解析后发送 |
| L10 | 40 任务 ≥BSK+8、BSK 独有通过 0 | `compare/run.mjs` 报告 | 当前 26/27 vs 16/27，扩到 40 项后差距更大 |
| L11 | 证据可复跑体系（verdict + 负向注入 + 命令存在校验） | `surpass.mjs --inject-regression` 变红 | BSK 无公开证据体系 |
| L12 | 三平台 CI 证据（构建+lifecycle+冒烟） | 三份 platform JSON | BSK 发布物未提供可复跑三平台证据 |

## 9. 排期与批次

| 批次 | 周 | 内容 | 出口门禁 |
| --- | --- | --- | --- |
| **B0 纠偏止血** | 第 1 周 | §2.2 缺陷、证据纠偏（6.1 首批）、单 exe spike、删除 `bb-core`、rust-ci 推远端 | `verify-all` 全绿；spike 冷启动 ≤0.60×；`bb-core` 引用 0 命中 |
| **B1 交付形态** | 第 2–4 周 | W1 全量 + 跨平台 CI + 72h 前置准备（白名单/脚本/报告字段） | 单 exe ≤8 MB、冷启动 ≤0.55×、升级演练 10/10、三平台绿 |
| **B2 daemon 深度** | 第 2–5 周（双人） | W2 全量（scope→队列→WAL→设备代际） | 新方法进矩阵 100%、崩溃矩阵 100%、回放 0 失败、bench 不退化 |
| **B3 编排层** | 第 3–6 周 | W3 全量 | recipe 双链一致、策略差分报告、`E_STALE_REF` 零发送 |
| **B4 扩展与站点** | 第 5–7 周 | W5 全量 | JS 222/222、TS artifact ≥200/222、13 项关 ≥10 |
| **B5 判决收口** | 第 7–8 周 | `surpass.mjs` 除 D5 外全绿、对比文档全部数字由 verdict 生成、发布就绪（不打 tag） | `surpass.mjs` 12 维中 11 维 pass + 负向注入变红 |
| **B6 最终验收（72h）** | 第 8 周后 +3 天 | 全部工作项完成后，干净机跑 72h soak，回填 D5，出总判定 | `surpass.mjs` **12/12 exit 0**；D5 报告达标 |

资源与关键路径：

| 工作流 | 人日 | 建议配置 |
| --- | --- | --- |
| W1 单 exe | 17 | 1 人（Rust/发布） |
| W2 daemon 深度 | 40 | 2 人（scope+队列 / WAL+auth），关键路径 |
| W3 编排层 | 18 | 1 人（recipe/策略） |
| W4 证据与长稳 | 20 | 1 人（工具链/CI/证据） |
| W5 扩展 | 14 | 1 人（扩展 TS/WXT） |
| B5 判决 | 6 | 主控 + 1 人复核 |
| **小计** | **115** | 3–4 人并行 ≈8 周；单人串行 ≈25 周 |
| 缓冲（10%） | 12 | 吸收估算误差，不占关键路径 |
| **计划总量** | **127** | 排期按 127 排，缓冲在各轨末周吸收 |

## 10. 门禁 `tools/migration/surpass.mjs` 规格

输入：`reports/**/*.json`、`protocol/*.json`、`docs/comparison/runs/<latest>/`、`target/release/` 实际产物。
输出：`reports/surpass/verdict.json`（每维 `{status, ratio|delta, evidence, command}` + 顶层 `surpass`）。

硬门（全部通过才 exit 0）：

1. D1 冷启动：`ratio ≤0.55` 且 `rustP50 ≤9 ms`；
2. D2 RPC：`p50 ≤1 ms`、`p99 ≤5 ms`；任务 `totalMs ≤0.8×bsk`；
3. D3 并发：32 路 `wall ≤50 ms`、`failures = 0`；
4. D4 单文件：发布物恰好 1 个可执行、`size ≤8 MB` 且 `≤0.3×bsk`；
5. D5 soak：单 run `≥259200 s`、`continuity=true`、`failures=0`、RSS/句柄/p99 三项达标；
6. D6 安全：sha256+hmac+ed25519 三验、可复现逐字节、CI deny/audit 非 SKIP；
7. D7 表面：CLI/daemon 矩阵 100%、`mcp-surface --strict` 0、策略 4 字段差分报告 `equivalence=true`；
8. D8 任务：`tasks ≥40`、`ours ≥bsk+8`、`bskOnly=0`、`totalMs ≤0.8×bsk`、版本标签一致；
9. D9 平台：三份 platform JSON 全 `ok`；
10. D10 扩展：JS 222/222、TS `≥200/222`、Rust+TS 11/11；
11. D11 运维：`drill-switches` 10/10、doctor 聚合项齐全；
12. D12 证据：`evidence-integrity` 0 问题、命令全部存在、头条数字 = verdict。

负向自检：`--inject-regression=<dim>` 必须让对应项 fail、总判定 `false`；CI 每次跑一次注入用例。
接入：`verify-all.mjs` 增加 `surpass-verdict` 检查；`gate.mjs` 末步跑 `surpass.mjs`（无证据时 fail，不 skip）。

## 11. 不做清单（non-goals）与红线

| 不做 | 理由 |
| --- | --- |
| 全量复刻 100 个策略字段到 MCP 表面 | 只有 4 个字段名；扩表面触发 5 处生成物 + 23 条跨表面不变量，收益低 |
| 命名管道/UDS 替换或并列 HTTP | 先花 1–2 人日做同机基准，>0.5 ms 才立项；当前 RPC 0.95/2.36 ms |
| 自解压 stub 单文件 | 杀软误报/公证/维护成本高；真单 exe 用 multicall |
| CLI 进程并发 ≥2× | 受 Windows 进程创建地板限制，不可达；改 daemon RPC 口径 |
| cargo-fuzz 覆盖率引导 | 离线装不上；先保持黑盒 fuzz，CI 能装后另评 |
| 扩展改 Rust | 红线 |
| TS 扩展 165/165 全量 | 已决策：发布扩展是 JS；TS 做到 ≥200/222 + 显式登记即可 |
| 跨平台远程 TLS 全矩阵 | 先三平台 daemon/mcp 冒烟，远程 TLS 另列后续 |

红线沿用：不打 tag、不发商店、不改默认发布路径、不出现参考实现名（`product-name-check` 保持 0 命中）、不伪造证据。

## 12. 风险登记

| # | 风险 | 概率/影响 | 缓解 |
| --- | --- | --- | --- |
| 1 | 单 exe 冷启动回退 | 中/高 | spike 门禁 ≤0.60×；静态数据延迟加载；两轮不过则回退"4 文件 + 单发行包" |
| 2 | MCP 客户端旧路径断裂 | 中/高 | `doctor` 检测 + `mcp-install` 重写 + 发布说明；不建永久 shim |
| 3 | daemon 改动与扩展契约冲突 | 中/中 | daemon-only 契约，扩展端只加字段；回归 11/11 真扩展 E2E |
| 4 | WAL/设备代际需强杀 + fsync 验证 | 中/中 | 干净机 + 崩溃注入脚本；矩阵用例化 |
| 5 | 72h 被安全软件终结 | 白名单后低 | B6 阶段跑；白名单存证 + 预留重跑窗口；失败只记 partial 并回到对应工作流修复 |
| 6 | 证据修复触碰既有门禁 | 低/中 | 先改生成器再改文档；每步跑 `verify-all` |
| 7 | TS 扩展构建环境（WXT） | 中/中 | 锁版本 + 产物入档 + 干净机复验 |
| 8 | 并行度不足拖长关键路径 | 中/高 | W2 双人拆包；W1 先行 spike 去风险 |

## 13. 决策记录（2026-12-02 已拍板）

| # | 决策 | 结论 | 落地 |
| --- | --- | --- | --- |
| 1 | `bb-core` 去留 | **删除**，daemon 为唯一真理源 | W2.6（1 人日）+ B0 清引用 |
| 2 | TS 扩展定位 | **JS 为发布扩展，TS ≥200/222 + 显式登记**；不做 165/165 | W5.3（7 人日默认） |
| 3 | MCP 旧路径迁移 | **安装器自动重写 + `doctor --fix`**，不承诺旧 `bb-mcp.exe` 永久可用（回复与第 2 项重复，按推荐落库） | W1.4 |
| 4 | 72h 窗口 | **全部工作项完成后再排**（B6 终验阶段，+3 天），开发期只跑 90 min 短稳 | §6.3、§9 |
| 5 | warm 口径 | **主指标改 RPC + 端到端**，warm ≤0.6× 作观测项；`acceptance.mjs` 统一重生成 | W4.4 + B0 |

> 以上决策若后续变更，直接改本表并同步对应工作项，不允许"口头决定、文档不跟"。

## 14. 未来 10 个工作日（可执行）

| 日 | 任务 | 产出 |
| --- | --- | --- |
| D1 | 修 `bridge.rs` `stop_all` 缺陷 + 集成测试；重生成 `acceptance`/`final-evidence` | 代码 + 测试 + 两份文档 |
| D2 | `compare/run.mjs` 读 `--version`/sha256；更正虚构命令；修对比文档更正节 | 证据脚本 + 文档 |
| D3–D4 | 单 exe spike：`crates/bb` 原型 + 角色分派 + `bb --version` p50 交替实测 | `reports/surpass/single-exe-spike.json`（≤0.60× 才继续） |
| D5 | 删除 `bb-core`（已决策）：删 crate + 清 workspace/CI/文档引用 | 代码 + 引用 0 命中 |
| D6–D7 | `scope_registry.rs` 设计 + 骨架（5 类 env/`default` 防劫持/别名单测） | 代码 + 单测 |
| D8 | `rust-ci` 推远端并跑通 ubuntu 冒烟 | 远端 job + 证据 |
| D9 | `bsk-capability-probe.mjs` v1（grep/strings 断言） | `reports/surpass/bsk-capability.json` |
| D10 | B0 出口检查 + W2 双人拆包 + B1 启动（单 exe lib 化第一步） | 检查报告 + 分工表 |

---

**判定语**：本规划完成的标志不是"BSK 有的我们都有"，而是 `surpass.mjs` 在 12 维硬门上全绿、
其中 ≥6 维严格更优、≥10 项 BSK 结构上无法复现、且文档与证据零冲突。达不到就停在对应批次，不对外宣称"全面超越"。
