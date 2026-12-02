# Rust 化迁移 · 最终报告

- 生成时间：2026-12-01（round 11）
- 上游计划：`docs/RUST-MIGRATION-PLAN.md` v1.0
- 执行契约：`docs/RUST-MIGRATION-PHASE0-PLAN.md`（Phase 0）、`docs/PHASE3-PLAN.md`（Phase 3）
- 阶段报告：`docs/PHASE0-REPORT.md`、`PHASE1-REPORT.md`、`PHASE2-REPORT.md`、`PHASE3-REPORT.md`
- 成绩单（9 维度）：`docs/MIGRATION-SCORECARD.md` · 运行/回退：`MIGRATION-RUNBOOK.md` · 英文摘要：`MIGRATION-SUMMARY.en.md`

---

## 0. 一句话结论

**Phase 0–2 的三个 Gate（G0/G1/G2）都有可复现证据并通过；Phase 3 的 G3 是 PARTIAL（72h soak 未做）；G4/G5 在本约束下不可达。**
因此**没有**达成"全面超过 BSK 0.6.0"——9 个维度里 5 项达标、2 项差一点/部分、2 项未验证/未达标。
默认发布路径全程未改动，未打 tag、未发布。

---

## 1. Gate 判定总表

| Gate | 判定 | 关键证据 | 备注 |
| --- | --- | --- | --- |
| **G0** 基线/契约/CI | **PASS** | `reports/phase0/baseline.json`、5 份契约 `--check`、`ci/rust/local-gate.ps1` | 唯一约束：本机缺 cargo-deny/audit → 记 SKIP，不记通过 |
| **G1** CLI 差分/冷热 | **PASS** | `reports/phase1/diff-{replay,mock}.json`、`startup-spike-bsk060.json`、`warm-rust.json` | 差分 0 未声明；冷启动 0.44× BSK；warm 0.687×（未达 ≤50%） |
| **G2** MCP 95 工具差分 | **PASS** | `reports/phase2/diff-mcp.json`、`mcp-bench.json` | 工具面 95/95 逐字一致；启动 0.10×、内存 0.14× |
| **G3** daemon 影子 72h | **PARTIAL** | `reports/phase3/diff-daemon.json`、`daemon-soak.json` | 差分/状态机/10k 规模都过；**72h 未做** |
| **G4** canary | 未开始 | — | 需真实用户流量 + 允许发布 |
| **G5** GA | 未开始 | — | 需打 tag/发商店（本任务明令禁止） |

**全门禁**：`node tools/migration/gate.mjs` → 18 步，`PASS 17 / PASS-WITH-SKIP 1（deny/audit 缺工具）/ FAIL 0`。
**Rust 测试**：332 个。**回退演练**：`node tools/migration/drill-switches.mjs` → 10/10 PASS。

---

## 2. 交付物清单

### 2.1 代码

| 组件 | 位置 | 规模 |
| --- | --- | --- |
| CLI（含 `status`/`read`/`click`） | `crates/bb-cli` + `crates/bb-client` | 22 文件 |
| MCP server（95 工具，stdio JSON-RPC） | `crates/bb-mcp` | 24 文件 |
| daemon（HTTP/audit/status 模板） | `crates/bb-daemon` + `crates/bb-core` | 20 文件 |
| 审计日志 | `crates/bb-audit` | 2 文件 + 16 测试 |
| 实验开关 | `bin/bridge-core.mjs`、`bin/mcp-core.mjs` | 2 文件 |

Rust release 二进制：`bb-cli` 388 KB、`bb-daemon` 524 KB、`bb-mcp` 1026 KB（合计 1.81 MB）。

### 2.2 契约冻结（单一源 + 漂移门禁）

| 产物 | 生成器 | `--check` |
| --- | --- | --- |
| `protocol/{methods,tools,errors,features}.json` | `tools/protocol-freeze.mjs` | ✅ 5/5 逐字节 |
| `protocol/mcp-tools.json`（95 工具 + 真实 tools/list 条目） | `tools/mcp-freeze.mjs` | ✅ schemaHash `e37efd92…` |
| `protocol/recovery-playbook.json`（161 码恢复计划） | `tools/recovery-freeze.mjs` | ✅ |
| `protocol/status-template.json`（74 KB，7 个动态占位符） | `tools/status-freeze.mjs` | ✅ |
| `reports/sbom/cargo.sbom.cdx.json`（29 组件） | `tools/sbom.mjs` | ✅ |

### 2.3 验收工具（都可自检 + 负向测试）

`tools/migration/`：`diff-replay`、`diff-mock`、`diff-mcp`、`diff-daemon`、`daemon-soak`、`startup-spike`、`warm-status`、`warm-bsk`、`warm-rust`、`mcp-bench`、`drill-switches`、`gate`。
每个差分器都有 `--self-check`（Node vs Node 必须一致）与 `--inject-diff`（必须能抓出注入差异）。

---

## 3. 与 BSK 0.6.0 的实测对比（真实二进制）

| 维度 | BridgeDeck (Rust) | BSK 0.6.0 | 判定 |
| --- | --- | --- | --- |
| 冷启动 p50 | **6.82 ms** | 15.53 ms（0.44×） | ✅ |
| warm `status --json` p50 | 11.17 ms | 16.26 ms（0.687×） | ❌ 目标 ≤0.5× |
| daemon RPC p99（中位） | **2.83 ms**（优化后；前值 4.34） | Node 基线 2.82 ms | ✅ 达标，且与 Node 持平 |
| MCP 启动 p50 / RSS | **11.35 ms / 7.61 MiB** | Node 115.55 ms / 55.61 MiB | ✅ |
| 可执行文件体积 | **1.81 MB（3 个）** | 26.26 MB（1 个） | ✅ 小 14.5× |
| MCP 工具契约 | 95/95 逐字一致 | — | ✅ |
| SBOM | ✅ Rust 全量 | ❌ 无 | ✅ |
| 清单密码学签名 | ✅ Ed25519 | ❌ 仅 sha256 | ✅ |
| MCP 参数面 | 覆盖 BSK 53.9% | — | ❌ 未超集 |
| 72h 可靠性 | 未验证 | 未验证 | ⚠️ |

> **测量口径提醒**：BSK 默认会等浏览器（本机无扩展时 `status` ≈5.06 s），对比时已设 `BSK_BROWSER_WAIT_MS=0`；
> 用默认值当分母会得出"快 450 倍"的错误结论。

---

## 4. 达到与未达到（不掩盖）

### 达成
1. 冷启动 0.44× BSK（目标 ≤0.5×）。
2. 包体 1.81 MB vs 26.26 MB（目标 core ≤20 MB）。
3. RPC p99 绝对值 2.83 ms < 10 ms 目标；相对 Node 从 1.85× 优化到 0.93×（round 12）。
4. MCP 启动 0.10×、内存 0.14×（全面优于 Node）。
5. 协议/MCP/恢复剧本/status 四份契约逐字一致，全部有漂移门禁。
6. CLI 与 MCP 差分 0 未声明差异；daemon 影子差分 allowlist 只剩版本号 2 条。
7. SBOM 落地 + 门禁；回退能力脚本化演练 10/10。

### 未达成 / 退化
1. **warm 目标 0.687×（要 0.5×）**：瓶颈是进程启动（约 7 ms），不是业务逻辑。
2. ~~RPC 相对 Node 慢 1.85×~~ **round 12 已修复**：`status` 静态块预序列化 + 直出，p50 1.459 → 0.720 ms，相对 Node 1.85× → 0.93×。
3. **MCP 参数面未超集**：缺口 27 个参数名 + `record_await`；round 8 尝试扩面触发 23 个跨表面不变量，已回退（属产品契约变更）。
4. **72h soak 未做** → G3 PARTIAL → Phase 4 不开始。
5. **fuzz / 可复现构建** 未做。

---

## 5. 要关闭剩余 Gate，还缺什么（具体前置，不是口号）

| Gate | 具体前置条件 |
| --- | --- |
| G3 关闭 | 一台能连续跑 72 h 的机器（或 CI long-running job）跑 `daemon-soak --seconds=259200`；同时补齐 `bb-audit` 之外的 daemon 面（扩展 WS 端点、`session.*` 真实路径），把影子差分的 allowlist 收敛到 0 |
| G4 关闭 | 真实用户灰度渠道 + 允许发布；自动回滚阈值（错误率/延迟）落地；`BB_CORE=node` 一键回退演练在生产形态验证 |
| G5 关闭 | 签名/公证流水线、打包产物 ≤20 MB 验证、SBOM 进发布物、双语文档定稿、Node 退场手册 |
| MCP 参数面超集 | 产品决策：是否允许在迁移窗口扩 MCP 表面；若允许，需同步 SDK/Python 桥/DSH 插件/审批表/文档 5 处生成物（约 1–2 轮） |

---

## 6. 残留风险

| # | 风险 | 状态 |
| --- | --- | --- |
| 1 | 本机非 ASCII 路径导致 GNU ld 失败 | 已用 ASCII 映射 + `rust-lld` 固化进 `.cargo/config.toml` 与 `local-gate.ps1` |
| 2 | 沙箱只允许子进程写工作区 | 所有工具临时目录改到仓库内 `.tmp/`（已 gitignore） |
| 3 | `deny`/`audit` 本机 SKIP | CI 装了工具才有真实结论；**SKIP 从不记为通过** |
| 4 | 机器负载敏感（RPC 单次测量波动可达 3×） | 改为 3 次 ×10k 取中位；单次数字不再作为结论 |
| 5 | `$home` 撞 `$HOME` 写用户目录 | 已两次事故 → 加 `ci/check-bb-home.mjs` 静态检查进门禁 |

---

## 7. 建议

1. **本阶段应停在 Phase 3**：G3 未关闭前不切默认二进制、不 canary、不打 tag。
2. **下一轮（round 12）时间盒内做一件事**：`status` 负载预序列化 + 直出，把 RPC 相对 Node 的 1.85× 拉回 1× 附近；若不达标则保留当前 honest 数字并收尾。
3. 之后若要继续推进，需要用户决策两件事：**是否允许扩 MCP 表面**、**是否能提供 72h 连续运行环境（或批准用 CI 长跑替代）**。

---

## 8. 复现

```powershell
node tools/migration/gate.mjs              # 18 步门禁
node tools/migration/drill-switches.mjs    # 10 项开关/回退演练
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1   # Rust fmt/clippy/test（332 测试）
```

---

## 9. round 20–25 增量（相对本报告首次成稿）

| 轮次 | 内容 | 证据 |
| --- | --- | --- |
| 20 | MCP 工具面 95 → **100**（补齐 snapshot/wait-for-navigation/screenshot.read/release/record_await），同步 5 处生成物 | `protocol/mcp-tools.json`（tools=100）；Node vs Rust 差分 100/100；MCP 自检 216/216 |
| 21 | **可复现构建**：加 `--no-insert-timestamp` 后两次独立构建三二进制逐字节相同；**输入 fuzz**：200 组随机 argv 零 panic、8 类畸形 WS 帧正确关闭且 daemon 存活 | `reports/phase3/reproducible-build.json`、`reports/phase3/fuzz-inputs.json` |
| 22 | 发布就绪自检 `tools/migration/release-check.mjs`（默认路径/tag/TS 扩展/体积/契约/门禁/文档/卫生） | `reports/release-readiness.json` |
| 91 | **完整差异对照文档 + verify 文档检查**：新增 docs/BSK-VS-BRIDGEDECK-FULL-COMPARISON.md（总览/架构/能力/CLI-MCP-扩展/性能/可靠性/剩余差距七章，含 164/164、133/133、26/27、0.472× 等最新数字）；erify-all 新增 comparison-doc 检查（章节齐全 + 关键数字存在），验收从 24 项扩到 **25/25 PASS**。测试 557 全绿 | docs/BSK-VS-BRIDGEDECK-FULL-COMPARISON.md、	ools/migration/verify-all.mjs |
| 90 | **产品注释改为纯功能描述**：按用户要求，产品代码注释不再出现任何参考实现名称或中性替代词（BSK/BrowserSkill/browser-skill/参考实现/上游实现），只描述功能与行为。① 清理全部产品代码注释（crates/cli/lib/mcp/extension/apps），并修复清理后断句/列表；② 产品 md 同步清理（protocol/README、docs/PROTOCOL.md、architecture、releases、REAL-SITE 等），protocol/manifest.json 重新生成（docs/PROTOCOL.md 字节数变化）；③ `product-name-check` 的禁用词扩展到 `参考实现|上游实现`，仍为 0 命中并作为 release-check 阻塞项；④ 为允许不同 Markdown 列表缩进，workspace clippy 仅放开 `doc_lazy_continuation`/`doc_overindented_list_items` 两个格式 lint（不影响其它 -D warnings）。测试 557 全绿 | 产品代码/文档、`tools/product-name-check.mjs`、`Cargo.toml`、`protocol/manifest.json` |
| 89 | **发布物命名规范清理（产品代码注释/文档）**：按用户要求，发布的产品代码注释与 md 文档不得出现内部参考实现名称（BSK/BrowserSkill/browser-skill）。① 清理产品代码注释 48 个文件（crates/cli/lib/mcp/extension/apps）；② 清理产品 md 与用户可见字符串（protocol/README、docs/releases/0.4.0、REAL-SITE-REGRESSION、CLI 升级提示、MCP 工具描述、扩展测试标题）；③ 新增 `tools/product-name-check.mjs`（扫描 999 个发布文件，0 命中）并接入 `release-check`（`product-names-clean` 阻塞项）；④ 新增 `.npmignore`：内部迁移/审计/对比/参考实现资料与开发工具不进入 npm 包，只保留运行时需要的 `tools/install-update.mjs`/`make-cert.ps1`。测试 557 全绿 | `tools/product-name-check.mjs`、`tools/migration/release-check.mjs`、`.npmignore`、产品代码/文档 |
| 88 | **local_auth 设备生命周期 + 协议协商**：① `pairing.rs`：`prune()` 在移除过期 pairing/device 后**持久化**（避免 devices.json/pairings.json 长期脏数据）；`pair.revoke` 新增按 `token` 吊销（pairing token 或 device token hash）；新增 2 个单测（prune 持久化、revoke by token）。② `daemon.json` 增加 `protocolVersion:"2.0"` + `features`（Node 六字段不变）；`bb-client` 解析可选字段；CLI 对非 2.x 协议返回 `E_DAEMON` 兼容错误；新增 3 个测试（daemon.json 声明、CLI 拒绝 1.0、client 可选字段解析）。测试 557 全绿 | `crates/bb-daemon/src/{pairing.rs,state.rs}`、`crates/bb-client/src/discovery.rs`、`crates/bb-cli/{src/rpc.rs,tests/autostart_cli.rs}`、`crates/bb-daemon/tests/daemon_cli.rs` |
| 87 | **命令队列深度 + WAL/run_log 深度**：① 新增 `session_queue.rs`：同会话串行/跨会话并行不变；可选 `priority`（0-9，高者先，同优先级 FIFO）；背压 `BB_SESSION_QUEUE_MAX`（缺省 256）→ `E_QUEUE_FULL`；bridge 用它替换裸 mutex，priority 不转发扩展；新增单测（串行+优先级、容量拒绝）+ `daemon_cli::queue_respects_priority`（真实 RPC 顺序 b-high→c-low）。② WAL：新增 `compact()`（启动对账后只保留 pending，防无界增长）；replay 已跳过损坏行；新增 `wal_pending_survives_daemon_crash`（发 click 写 pending → kill daemon → 重启同 home → ledger.request 看到 pending → resolve 归零）。③ run_log：失败命令也记录（ok:false/effectState=failed）；容量可用 `BB_RUN_LOG_CAP` 覆盖。测试 552 全绿 | `crates/bb-daemon/src/{session_queue.rs,state.rs,bridge.rs,intent_wal.rs,daemon.rs,run_log.rs}`、`crates/bb-daemon/tests/daemon_cli.rs` |
| 86 | **scopes/lease 仲裁 v2 + bb-remote 跨平台 rustls**：① `tab_control.rs` 仲裁 v2：等待队列按 `priority` 高者优先/同优先级 FIFO，`queueTimeoutMs` 排队超时，`priority`+\`preempt\`（primary 恒可前置；非 primary 必须优先级更高），租约上限 30min、`leaseRenewals`/`leaseExpiresAt`，release/handoff/lease_expired/detach 统一按优先级授予；新增 4 个单测（优先级授予、低优先级抢占拒绝、排队超时+续租、过期授予）。② `bb-remote` 用 rustls 替换 Windows-only SChannel（自定义 TOFU `ServerCertVerifier` + 证书指纹 pin，语义不变）；删除 schannel 依赖；`remote_cli` 集成从“静默跳过”改为真实跑通（rustls client ↔ rustls daemon TLS）。③ 顺带修复 `remote_cli`/`exec_cli` 的 workspace_binary 找不到二进制导致集成测试静默跳过（exec 的 WS 帧补掩码/路径/ping/pong）。测试 545 全绿 | `crates/bb-daemon/src/{tab_control.rs,local_ops.rs}`、`crates/bb-remote/{Cargo.toml,src/main.rs}`、`crates/bb-cli/tests/{remote_cli,exec_cli}.rs` |
| 85 | **1-3 收尾：72h soak 状态、并发口径、MCP 参数面纠正**：① 72h soak：复核历史诊断（daemon 被本机奇安信天擎静默 TerminateProcess，空载也死；10–30 分钟内消失），修复 `daemon-soak.mjs` 的运行标记硬编码缺陷（新增 `--running-marker=`，gate 短跑改用 `reports/gate/soak-running.json`，不再删除长跑 `reports/phase3/soak-running.json`），输出 `docs/SOAK-72H-STATUS.md`（白名单要求+恢复命令；不虚报 72h）。② 并发：CLI 进程并发 0.959×（155.8 vs 162.5ms，p50 91ms，受 OS 进程创建限制），daemon RPC 并发 32 路 wall 43.6–44.4ms/p50 33–35ms/0 失败（`reports/phase3/daemon-concurrency.json`）；结论写入 `docs/PERF-CONCURRENCY-ANALYSIS.md`：CLI 2× 不可达，建议验收改用 daemon RPC 口径（≤50ms）。③ MCP：`mcp-surface --strict` 从 FAIL 修到 **exit 0**（EXPECTED 95→100、`record_await` 登记为语义 alias/definition-only、工具级 missing 0、参数 gap 0）；`docs/MCP-PARAM-PARITY.md` 重写为当前口径；TS 扩展整栈仍为独立工作项（Rust+TS 11/11，Node+TS 历史 78/222）。 | `tools/migration/{daemon-soak,gate,mcp-surface}.mjs`、`docs/{SOAK-72H-STATUS,PERF-CONCURRENCY-ANALYSIS,MCP-PARAM-PARITY}.md` |
| 84 | **recipe segment + plan 预检 + 测试可信度修复**：① runner 按 `policy.segmentSize`/`--segment-size` 分段；段前 `observe` 同步 + `plan` 预检（每段一次），plan 失败且属漂移码时重新 observe 重试 ≤2 次；报告新增 `segments`/`segmentSize`/`planned` 语义。② 修复 recipe 集成测试**静默跳过**问题：`workspace_binary` 只在 `target/debug` 找二进制，cargo build-script 布局下找不到 → 3 个测试一直“passed 但跳过”；改为向上 8 级查找。③ 用本地假 RPC HTTP 服务重写 recipe 集成测试（不再依赖 daemon/扩展 WS 握手）：安全 recipe、expect 失败、risk 未审批、sync→plan→step 顺序共 4 个用例真实执行。④ 新增 daemon 双 session 租约仲裁 RPC 集成测试（queue→release→grantedTo→holdsControl）。测试 541 全绿 | `crates/bb-cli/{src/commands/state_ops/recipe_cmd.rs,tests/recipe_cli.rs}`、`crates/bb-daemon/tests/daemon_cli.rs` |
| 83 | **recipe runner 深度**：`recipe_cmd.rs` 运行器补齐：① `expect`（`ok`/`field`+`equals`/`resultContains`/`maxDurationMs`）→ 失败码 `E_EXPECT_FAILED`；② `when` 参数条件（`equals`/`notEquals`/`exists`/`truthy`/`always`）不满足则跳过并计入 report.skipped；③ `onError=stop|continue|retry`（`retries` 0..=3，非法值校验报错），continue 记录 `continued=true` 后继续；④ `--sync` 或 `policy.sync`：运行前 `observe` 同步，命中 BSK 漂移码（`document_changed`/`ref_not_found`/`E_STALE_REF` 等）时重新 observe 并重试同一步最多 2 次；⑤ report 增加 `skipped/retries/sync`，整体 `ok` 以"是否有 stop 级失败"为准。新增 `expect_and_when_helpers` 单测；`recipe_cli` 集成保持通过。测试 538 全绿 | `crates/bb-cli/src/commands/state_ops/recipe_cmd.rs` |
| 82 | **租约仲裁深度（queue/preempt/自动授予）**：`tab_control.rs` 增加 `waiters: Vec<Waiter>`（FIFO、60s TTL、可带 leaseMs）：`claim` 新增 `queue=true`（他人持有时入队并返回 queuePosition，不再直接 E_CONTROL_BUSY）与 `preempt=true`（显式抢占，缺省仍 primary-only）；`release` / `handoff` / `lease_expired` / `session_detached` 统一走 `grant_next_waiter` 自动把控制权交给队首（epoch+1、history 记 `granted`+reason、response 带 `grantedTo`）；`status/view` 暴露 `waiters`/`waiterCount`；epoch 变化继续使旧 context 失效。3 个新单测覆盖排队授予/显式抢占/持有者退出后授予。测试 537 全绿 | `crates/bb-daemon/src/{tab_control.rs,local_ops.rs}` |
| 81 | **P0.2 收尾：daemon 自动安装**：`update_check.rs` 在资格满足（detached + 目录可写 + 无活跃 session + 无 6h 冷却 + `BB_AUTO_INSTALL` 未关闭）时，按平台从清单选产物 → `bb-remote fetch` 下载到 `<home>/update-cache/<version>/` → 写清单副本 → 拉起 `bb-cli update install --from <archive> --manifest <release.json>`（sha256 校验、20s handover 就绪校验、失败回滚与旧版重启仍由 CLI 负责）；下载期间出现 session 则放弃；失败写 `update-state.json` failed 触发 6h 冷却；10 分钟内已有 in_progress 记录则跳过防重入。新增 `select_artifact` 平台选择单测；`update-check.json` 增 `auto.install` 状态。测试 534 全绿 | `crates/bb-daemon/src/update_check.rs`（`try_auto_install`/`select_artifact`/`write_failure_cooldown`） |
| 80 | **P0.2 升级/维护链路（检查面 + 安装状态机）**：① `crates/bb-cli/src/commands/state_ops/update_state.rs`：`update-state.json` 状态机（stage=download/install/handover、result、recovery、skipReason=not_writable）、同一版本失败 6h 冷却、CLI 从 `update-check.json` 打印升级提示（不打扰 --json/--quiet）。② `update_install`：目录不可写 → skip 记录；安装前记录 stage；替换后**20s 内确认新 daemon pid 变化且 /health 200**，失败自动回滚并尝试重启旧版（recovery=restored{daemonServing}）；`--no-restart` 也能记录 succeeded。③ `crates/bb-daemon/src/update_check.rs`：daemon 后台每 30min 检查清单（`BB_UPDATE_CHECK_INTERVAL_MS`/`BB_UPDATE_MANIFEST_URL` 可覆盖；file:// 与 http 均支持，http 走 bb-remote 助手）→ 原子写 `<home>/update-check.json`；`BB_AUTO_UPDATE=off` 关闭；自动安装资格按 detached/可写/无 session/6h 冷却判定（本切片只报告，不自动安装）。测试 532 全绿 | `crates/bb-cli/src/commands/state_ops/{update_state.rs,update_install.rs}`、`crates/bb-daemon/src/update_check.rs`、`crates/bb-daemon/tests/daemon_cli.rs` |
| 79 | **P0 收尾：CLI 自动拉起 + 单实例锁 + 口径 + context 深度**：① Rust CLI 首次调用自动拉起 daemon（对齐 BSK `ensure_daemon`）：`rpc.rs` 发现失败→≤3s 轮询；Windows 用 `win_spawn.rs` 的 `CreateProcessW + PROC_THREAD_ATTRIBUTE_HANDLE_LIST` **只继承 NUL 句柄**，修复 daemon 继承 CLI stdout 管道导致管道/测试 `wait_with_output` 卡死的问题；`BB_AUTO_START=0` 关闭。② `bb-daemon/src/lockfile.rs`（fs2）单实例锁：自动拉起竞态后到 daemon 安静退出、不覆盖 daemon.json；handover 用 `BB_HANDOVER_WAIT_MS` 等旧进程释放。③ daemon 参数校验顺序统一（必填参数先于会话/传输解析），daemon 矩阵 158→**164/164**。④ 深度：`control_context.rs` 记录 `cooperate.sync` 的 context_id，动作按 session/tab/**epoch** 校验（控制权变化自动失效），错误码 `E_CONTROL_CONTEXT_INVALID`。测试 527 全绿 | `crates/bb-cli/{src/rpc.rs,src/win_spawn.rs,tests/autostart_cli.rs}`、`crates/bb-daemon/{src/{lockfile,control_context}.rs,tests/daemon_cli.rs}` |
| 78 | **exec vm/quickjs 兼容补齐（委派 Node CLI）**：`exec --sandbox vm|quickjs` 不再直接拒绝，而是委派产品 Node CLI（`BB_NODE_CLI` → 仓库/安装布局 `cli/bridge.mjs` 探测；`BB_NODE` 可指定 node），透传 `--file/--code/--sandbox/--timeout/session/control/--json/--quiet`；默认仍走页面 `evaluate`（无 Node 依赖）。找不到 Node CLI 时明确 `E_UNSUPPORTED_CAPABILITY`。单测：真实 node 子进程 + argv 透传断言（无 node 则如实跳过；替换原“明确拒绝”用例）。Rust 测试保持 **516** | `crates/bb-cli/src/commands/state_ops/exec_cmd.rs`、`docs/BSK-0.6.0-FULL-PARITY-AUDIT.md` |
| 77 | **P7 深度补齐：结构化 VOM diff + recipe 模型校验**：`recipe diff` 对 VOM 文本做**结构化树 diff**（解析 `- role "name" [@eN] [flags] value=`，按 ref 匹配，报告 added/removed/changed/moved（depth 变化）+ value/flags 差异；无 ref 节点按 role+name 配对；非 VOM 输入退回行级 diff）。新增 `recipe validate`（结构校验：method 非空/params 对象/未知字段 warning/policy.maxSteps），`recipe save` 与 `recipe run` 前置校验 → `E_INVALID_PARAMS`。单测：VOM 增删改/移动/删除、校验错误与 warning。Rust 测试 513→**516**，CLI 矩阵 133/133，clippy 干净 | `crates/bb-cli/src/commands/state_ops/recipe_cmd.rs`、`docs/BSK-0.6.0-FULL-PARITY-AUDIT.md` |
| 76 | **收尾审计 + ed25519 验签补齐**：新增 `docs/BSK-0.6.0-FULL-PARITY-AUDIT.md`（BSK 0.6.0 运行时 20 项能力 → BridgeDeck 落地/证据/差异表 + 可复跑验证快照）。`update verify` 的 ed25519 分支从"标注未实现"升级为**真实验签**：`bb-remote ed25519-verify`（ring 仅在助手内，SPKI PEM/DER/裸公钥解析、base64 解码、RFC8032 TEST 1 向量测试），内置产品发布公钥与 `lib/release-public-key.mjs` 同步；`update verify` 用内置公钥或 `--key` 校验清单签名。Rust 测试 509→**513**，clippy 干净 | `docs/BSK-0.6.0-FULL-PARITY-AUDIT.md`、`crates/bb-remote/src/main.rs`、`crates/bb-cli/src/commands/state_ops/update_cmd.rs` |
| 75 | **P7 完成（VOM diff / saved_reply / settle 映射）**：`recipe diff <old> <new>` 支持 recipe 步骤级 diff（added/removed/changed/same）与 **VOM 文本行级 diff**（对齐 BSK `recipe/vom.rs` 用途）；`--out` 写入改为 **原子 + 默认不覆盖**（`--overwrite` 覆盖，对齐 BSK `cooperate/saved_reply.rs`）；`cooperate sync` 增加**只读退避重试**（reason=cooperation_sync_required/operation_settling/document_changed 或对应 message 才重试，间隔 0/500/1500/3000ms，对齐 BSK `cooperate/settle.rs`）。单测：recipe diff（含增删改）、VOM diff 行计数、settle 分类。Rust 测试 506→**509**，CLI 矩阵保持 133/133，clippy 干净 | `crates/bb-cli/src/commands/state_ops/recipe_cmd.rs`、`commands/common.rs`、`commands/session/mod.rs`、`commands/session/tests.rs` |
| 74 | **P6 完成：update install/rollback/apply/fetch**：新增 `update_install.rs`——系统 `tar` 解包（zip/tar.gz）、受管二进制（bb-cli/daemon/mcp/remote）备份替换（Windows 运行中 exe 先 rename 再放新）、`<dest>/.rollback/<stamp>/install.json` 回滚记录、保留 3 份备份、`--manifest` sha256 校验、`--no-restart` 与重启失败自动回滚；`update rollback <dir>` 按记录恢复；`update apply` 从 `update-stage.json` 安装；`update fetch` 下载/缓存发布清单（HTTPS 经 bb-remote fetch）。集成测试：tar 归档 install → 二进制替换 + 备份 → rollback 恢复原文；单测：备份替换/回滚、归档根目录识别。Rust 测试 503→**506**，CLI 矩阵保持 133/133，clippy 干净 | `crates/bb-cli/src/commands/state_ops/update_install.rs`、`tests/update_cli.rs`、`update_cmd.rs` |
| 73 | **P7 完成 recipe run 本地引擎（最小面）**：`bridge recipe run <name>` 支持只读步骤免审批；风险步骤校验审批链（未审批 `E_RECIPE_NOT_APPROVED` / 过期 `E_RECIPE_EXPIRED` / 审批后变更 `E_RECIPE_CHANGED`，含 stepsHash+contentHash）；`{{param}}` 递归替换（`--param k=v`）、`--dry-run` 预览、`--max-steps`/policy.maxSteps 截断；运行锁（`E_RECIPE_BUSY`）、`<name>.run.json` marker 与 `<name>.report.json` 报告、失败即停并记录错误码。集成测试：只读 recipe 经真实 daemon+假扩展跑通并落报告；风险 recipe 未审批本地拒绝（退出码 2）。Rust 测试 499→**503**，CLI 矩阵保持 133/133，clippy 干净 | `crates/bb-cli/src/commands/state_ops/recipe_cmd.rs`、`crates/bb-cli/tests/recipe_cli.rs` |
| 72 | **P7 部分完成：recipe 存储/审批/草稿**：daemon `run_log` 条目补充 `kind/origin/path/name/target`（navigate 拆 origin+path、丢弃 query/fragment；action/read 分类），`session.run_log` 直接可驱动 recipe draft。Rust CLI 新增 `recipe` 本地实现：`list/show/save/rm/approve/draft`（`<home>/recipes`，原子写；approve 必须 `--confirm-human`，绑定 `stepsHash/contentHash/expiresAt` 24h）。`draft` 按 Node `recipe-draft.mjs` 规则从 run log 生成步骤（navigate/reload/back/forward、click/hover/focus 的 selector/text/name + expectRevision），输入类动作跳过并记录原因；空草稿 `E_RECIPE_DRAFT_EMPTY`。单测：名称净化、draft 规则、截断。Rust 测试 496→**499**，CLI 矩阵保持 133/133，clippy 干净 | `crates/bb-daemon/src/{run_log.rs,bridge.rs}`、`crates/bb-cli/src/commands/state_ops/recipe_cmd.rs`、`tests/daemon_cli.rs` |
| 71 | **P6 格式/校验面完成**：`mcp-install` 补齐 **TOML（codex/grok）**、**YAML（goose/hermes）**、**DSH（cordis.patch.yml）** 安装器（状态 installed/already/conflict/skipped），旧 Node 条目（bridge.mjs）兼容；`update` 新增 **`verify`**（artifact bytes+sha256 校验、hmac-sha256 清单签名校验、Node `canonicalRelease()` 字节级复刻）与 **`stage`**（校验通过后复制到 `<home>/update-cache` 并原子写 `update-stage.json`）。新增零依赖 `sha256.rs`（SHA-256/HMAC，含已知向量测试）。CLI 矩阵保持 **133/133**，Rust 测试 491→**496**，clippy 干净 | `crates/bb-cli/src/{sha256.rs,commands/state_ops/{mcp_install,update_cmd}.rs}` |
| 70 | **P6 核心完成：CLI 矩阵 133/133**：新增 `exec`（--file/--code → 页面 `evaluate`，输出 `{result,logs}`；vm/quickjs 沙箱明确拒绝）、`mcp-install`（25 个 JSON 客户端，配置路径/键路径/条目形状对齐 Node；状态 already/conflict/skipped/error；旧 Node 条目兼容；无写权限记 skipped；TOML/YAML/DSH 报 skipped+原因）、`update`（state/latest/check/auto；`--source` 支持本地文件/file:// 与 http(s)；HTTPS 经新增 `bb-remote fetch`）。`diff-cli-matrix` 覆盖 130→**133/133**、缺失 3→**0**。集成测试 `exec_cli.rs`（真实 daemon+假扩展：CLI→daemon→evaluate→信封）。Rust 测试 480→**491**，clippy 干净 | `crates/bb-cli/src/commands/state_ops/{exec_cmd,mcp_install,update_cmd}.rs`、`crates/bb-cli/tests/exec_cli.rs`、`crates/bb-remote/src/main.rs` |
| 69 | **P5 完成：local_auth 维护 / 读限流 / 升级 handover**：`daemon.rotate_token`（token 改 RwLock，立即生效并原子写 daemon.json；旧 token 401）、`daemon.auth_info`（token SHA-256 前 16 hex 指纹 + daemon.json 状态，不泄露 token）；`rate_limit.rs` 本机 /rpc 限流（默认 1200/min/IP，`BB_RPC_RATE_LIMIT_PER_MIN=0` 关闭，429 `E_RATE_LIMITED`）；`handover.rs` + `daemon.handover`（拉起替代进程，`BB_HANDOVER_WAIT_MS` 内轮询重试 bind 同一端口；旧进程优雅退出，新进程接管并写 daemon.json）。集成测试：`rate_limit_returns_429_after_threshold`、`rotate_token_invalidates_previous_token`、`handover_starts_replacement_and_old_exits`（旧进程退出 + 新 pid 接管同端口 + 新 token）。Rust 测试 475→**480**，clippy 干净 | `crates/bb-daemon/src/{local_auth.rs,rate_limit.rs,handover.rs,state.rs,daemon.rs,rpc.rs}`、`tests/daemon_cli.rs` |
| 68 | **P4 完成：tab 控制权 / 租约（scope/lease）**：新增 `tab_control.rs`（每 tab：primary/holder/epoch/mode/sessions/history；leaseMs 租约到期自动回落 primary 并记 lease_expired；handoff 限同 tab 会话），实现本地方法 `session.control_status` / `session.claim_control` / `session.release_control` / `session.control_mode` / `session.handoff`，错误码对齐协议 `E_CONTROL_BUSY / E_CONTROL_NOT_HELD / E_CONTROL_STALE`。会话 `put_session_record` 自动登记控制权、`session.stop` 自动解绑。集成测试 `control_claim_release_mode_and_handoff` 覆盖：双会话同 tab、busy、续租（leaseRemainingMs）、mode=shared、release、acquire、primary 抢占（preempted）、expectEpoch 过期（E_CONTROL_STALE）、handoff、非持有者释放（E_CONTROL_NOT_HELD）。Rust 测试 471→**475**，clippy 干净 | `crates/bb-daemon/src/{tab_control.rs,state.rs,local_ops.rs,bridge.rs}`、`tests/daemon_cli.rs` |
| 67 | **P3 完成：run_log / intent WAL / probe（Rust daemon）**：新增 `run_log.rs`（每会话最多 200 条可回放步骤，`session.run_log` 生效）、`intent_wal.rs`（副作用命令先写 pending 意图，执行后 committed/failed，启动对账生成 `ledger-snapshot.json`，`ledger.request {action:status|resolve}` 查询/人工确认）、`probe` 本地方法（扩展数/远程开关/pid/home）。集成测试：`run_log_ledger_and_probe_are_wired`、`intent_wal_shows_pending_before_reply_and_closes_after`、`startup_reconcile_writes_snapshot_for_pending_intent`。**修复真实缺陷**：`rpc::dispatch` 对本地方法调用两次（`ledger.resolve` 先写后报错、`pair.create` 重复生成）→ 改为单次派发。Rust 测试 464→**471**，clippy 干净 | `crates/bb-daemon/src/{run_log.rs,intent_wal.rs,state.rs,bridge.rs,local_ops.rs,rpc.rs,daemon.rs}`、`tests/daemon_cli.rs` |
| 66 | **冷启动保护：TLS 客户端拆为独立 `bb-remote` 助手**：P1.5 直接把 rustls+ring 链进 bb-cli 后，`bb-cli.exe` 585KB→1.49MB、`--version` p50 8.95→13.2ms，触破"≤BSK 50%"启动门禁。改为新建 `crates/bb-remote`（schannel 纯 FFI，339KB）承载远程 TLS；bb-cli 只做参数解析 + spawn 助手（726KB，启动 p50 9.3–10.7ms，gateway 目标 11.2–12.1ms 达标）。调用方不变（`--daemon-url/--daemon-token/BB_DAEMON_FINGERPRINT`）。远程 CLI 集成测试仍通过；SBOM/二进制清单纳入 bb-remote | `crates/bb-remote/{Cargo.toml,src/main.rs}`、`crates/bb-cli/{Cargo.toml,src/remote.rs}`、`Cargo.toml`、`tools/migration/release-check.mjs` |
| 65 | **P2 daemon 策略管线（部分完成）**：新增 `policy.rs` 对齐 BSK `tool_policy` 的 Deadline/Outcome 分类（Standard/FullPage/BorrowConfirmation；SessionStop/TabBorrow/RequestHelp/FullPageCapture/EffectAwareInput/EffectAwarePage/FileTransfer），forward 按策略放大等待预算并在超时时对效果类动作发 `cancel` 帧。新增**会话串行队列**（同会话按序、跨会话并行）与 **in-flight 登记**（callId/commandId 双键、重复 commandId → `E_INFLIGHT_DUPLICATE`），实现本地 `cancel { rpc_id }`（BSK CancelParams/CancelResult 语义：命中标记取消并通知扩展，未命中 `cancelled:false/reason:no-inflight`），被取消命令统一回 `E_CANCELLED`。集成测试：`queue_serializes_same_session_commands`（第二条命令在第 1 条完成前不下发）、`cancel_local_method_marks_inflight_and_returns_e_cancelled`（含 cancel 帧 rpc_id 校验）。Rust 测试 458→**465**，clippy 干净 | `crates/bb-daemon/src/{policy.rs,state.rs,bridge.rs,local_ops.rs}`、`tests/daemon_cli.rs` |
| 64 | **P1.5 CLI 远程入口（P1 完成）**：Rust CLI 支持 `--daemon-url https://host:port`（或 `BB_DAEMON_URL`）+ `--daemon-token`/`BB_DAEMON_TOKEN` 配对令牌 + 可选 `BB_DAEMON_FINGERPRINT` 指纹固定（TOFU：未固定时打印指纹，固定时严格比对，错误码 `E_TLS_FINGERPRINT`）。新增 `crates/bb-cli/src/remote.rs`（URL/指纹解析、rustls 客户端、自定义指纹校验器、错误信封映射）与集成测试 `tests/remote_cli.rs`（真实 daemon + 真实 CLI：远程 status 200、错指纹 `E_TLS_FINGERPRINT`、缺令牌参数错误）。bb-cli 测试 108→**111**，Rust 全套 **458** 测试通过，clippy 干净，SBOM 重生成 | `crates/bb-cli/src/remote.rs`、`rpc.rs`、`main.rs`、`tests/remote_cli.rs`、`Cargo.toml`、`Cargo.lock` |
| 63 | **P1 TLS 远程入口落地（rustls/ring）**：`crates/bb-daemon/src/{tls,remote}.rs` 实现 DER 自签证书（openssl 生成，无系统证书库依赖）、rustls 服务端/客户端、`BB_REMOTE_PORT` 开启 wss 远程入口（信息落 `remote/remote.json` 含证书 SHA-256 指纹）、`POST /rpc` 只认配对令牌（本机管理 token 不可用）、`GET /health` 公开、并发上限 + 失败认证 429 限流、close_notify 收尾。新增集成测试 `tests/remote_tls.rs`（health/401/配对令牌 200/429 全过）+ TLS 回环单测。工具链补齐 mingw gcc（ring 编译）并写进 `verify-all`/`local-gate.ps1`/RUNBOOK §16。Rust 测试 452→**455**，clippy 干净，SBOM 重生成 | `crates/bb-daemon/src/{tls,remote,http,rpc,daemon,lib}.rs`、`tests/remote_tls.rs`、`Cargo.toml`、`Cargo.lock`、`ci/rust/local-gate.ps1`、`tools/migration/verify-all.mjs`、`docs/MIGRATION-RUNBOOK.md` |
| 62 | **长期目标启动 + P0 完成 + P1 TLS 基础落盘**：新增 `docs/BSK-0.6.0-PARITY-PLAN.md`（P0–P7 全量补齐计划，逐项验收/证据/DoD）。P0：crates 镜像可达（rsproxy/ustc/tuna/sjtug 均 200），GNU 工具链补齐 `dlltool`/`as`/binutils（msys2 镜像安装到仓库内工具链目录），`native-tls`（Windows SChannel，纯 Rust FFI）可编译。P1 基础：`crates/bb-daemon/src/tls.rs` 实现自签证书生成/加载（PFX+DER）、TLS acceptor/connector、证书 DER SHA-256 指纹（TOFU 用）；`tls::tests::loopback_tls_roundtrip` 真实握手往返通过。RUNBOOK 新增 §16 复现说明。下一轮：远程监听接入 daemon + 配对授权/限流 + CLI 远程入口 | `docs/BSK-0.6.0-PARITY-PLAN.md`、`crates/bb-daemon/src/tls.rs`、`Cargo.toml`、`docs/MIGRATION-RUNBOOK.md` |
| 61 | **BSK 0.6.0 全链路运行图 + 三方实跑对比 + Rust 再补 5 项**：新增 `docs/BSK-0.6.0-RUNTIME-MAP.md`（源码模块图 + 17 步生命周期三方耗时 + 功能缺口 + Rust 补齐状态）。实跑 BSK 0.6.0 / Node / Rust 同 17 步全部通过（Rust 由 3/17 → **17/17**）。Rust 本轮修：`open` 组合（start→navigate→observe）、`close` 无参收尾、`daemon stop`、daemon 单会话默认解析（所有 owner）、`tab` 默认会话、`--session-scope` 透传。Node 同步修 `close` 无参语义（此前 E_ARG_MISSING）。新增 `lifecycle-traces` 验收检查。Rust 测试 452，22+2 项验收全绿 | `crates/bb-daemon/src/{bridge,rpc}.rs`、`crates/bb-cli/src/{commands/session,commands/state_ops,commands/common}.rs`、`cli/{main.mjs,commands/schema-ledger.mjs}`、`docs/BSK-0.6.0-RUNTIME-MAP.md`、`tools/migration/lifecycle-trace-*.mjs` |
| 60 | **BSK 0.6.0 真实任务同跑对比（首次跑通）**：用 BSK 0.6.0 源码构建其 0.6.0 扩展（pnpm + wxt，4.63MB），同一 runner 跑 27 个真实任务（夹具 + 真实站点 + DemoQA + 网络/视频/多标签）。**首轮** BridgeDeck 25/27（373.5s）vs BSK 16/27；据此给 `open` 加 load 等待上限（12s 超时后继续 observe，慢页面不再判失败），**复跑 BridgeDeck 26/27、161.4s**，**比 BSK 更快且没有任何一项 BSK 通过而 BridgeDeck 失败**；BridgeDeck 独有通过 10 项（T4/R2/W4/W5/W6/X1/X2/X3/X4/X5），共同失败仅 Y4（DemoQA 视频，环境问题）。证据落库 `docs/comparison/runs/2026-12-02-bsk-0.6.0/` 并接入 `verify-all`（新检查 `bsk-vs-bridgedeck-tasks`） | `tools/compare/run.mjs`（复用）、`.ref/bsk-0.6.0-src`（构建扩展）、`docs/comparison/README.md`、`tools/migration/verify-all.mjs` |
| 59 | **Rust CLI 补 `install-skill`（BSK 同名命令）**：`build.rs` 内嵌仓库 skill/（15 文件 48KB，二进制自包含），实现 13 个 harness 目标、`--list/--harness/--all/--dir/--source/--force/--json`、原子安装 + 每文件 SHA-256 manifest、已安装预探测跳过；`--mcp/--commands` 明确 `E_UNSUPPORTED_CAPABILITY`。CLI 命令面 **129/133 → 130/133（97.7%）**，cli-matrix-daemon 通过。另：BSK 0.6.0 真实任务对比因仓库只有 0.4.2 扩展、与 0.6.0 CLI 握手超时而阻塞（如实记录）。旧审计文档头部加"当前状态"表，纠正 round 12/13 的过时结论。bb-cli 测试 +1 | `crates/bb-cli/build.rs`、`src/commands/state_ops/install_skill.rs`、`state_ops/{mod,tests}.rs`、`tools/migration/diff-cli-matrix-daemon.mjs` |
| 58 | **TS 扩展协议版本拆分 + Rust 协议校验对齐**：TS 扩展 wire 协议 1.9→2.0（`shared/constants.ts`），内容脚本改用 `PROTOCOL_CURRENT`（1.9）；这是"TS 产物连不上 Node daemon"的根因。Rust daemon 补与 Node 同口径的协议校验（major≠2/缺失 → `E_PROTOCOL_UNSUPPORTED` + close 4004，2.x 偏斜接受）+ 集成测试；扩展测试同步协议断言后**真实 daemon 两个测试由失败转通过**，扩展单测只剩 1 个既有失败（manifest 对齐）。真实联调：Rust+0.4.5 **11/11**、Rust+TS **11/11**（证据单独落盘，verify-all 已接入）、Node+0.4.5 **222/222**；Node+TS 仍 78/222（session 空闲自动停止连锁，TS 整栈成熟度问题，如实记录）。Rust 测试 450→**451** | `apps/extension/shared/constants.ts`、`src/content/entry.ts`、`crates/bb-daemon/src/extension.rs`、`tests/daemon_cli.rs`、扩展测试 |
| 57 | **network 正文捕获 + max_text_chars，参数真缺口归零**：`NetworkService` 新增 `NetworkDebugBridge`，`network.start --bodies` 走 CDP 采集（`Network.getResponseBody`），`network.list/detail` 在有正文时用 CDP 条目并递归裁剪，`maxTextChars` 透传到 schema/MCP；background 延迟接线 `DebugService`。另把 `operation-cancel.wait_ms`（改名）与 `dialog-handle.dialog_id`（形态）按语义归类。**协议面真缺口 0、MCP 工具面真缺口 0**；覆盖 **246/384（64.1%）**。扩展 network 单测 +1；扩展/单元(5062)/Rust(450)/clippy 全绿 | `apps/extension/src/network/service.ts`、`entrypoints/background.ts`、`lib/schemas.mjs`、`mcp/tools-debug-*.mjs`、`tools/migration/mcp-surface.mjs` |
| 56 | **借用功能迁移 + 参数面收口（244→245/384，63.8%）**：新增页面确认条 `content/borrow-confirm.ts`（closed shadow，allow/deny/timeout）、扩展 runtime `tab.borrow` 用户 tab 路径（settings/confirm 覆盖 + 借用登记）与 `tab.return`（幂等释放）、background `inject` 接线；协议 `tab.borrow.confirm` + MCP `browser_tab_borrow.confirm`；Rust daemon 实现 `session.start --tab`（调扩展 tab.borrow）与 `--share`（加入同 tab 会话），`session.stop_all` 修正 all 语义并把关 tab 改为 fire-and-forget。新增扩展借用测试（allow/deny/timeout/return）+ Rust 集成测试（借用/共享/stop_all）。**真缺口只剩 1 组（network.max_text_chars）**。Rust 测试 449→**450**，扩展/单元/Rust 全绿 | `content/borrow-confirm.ts`、`runtime/commands.ts`、`entrypoints/background.ts`、`lib/schemas.mjs`、`crates/bb-daemon/src/{bridge,rpc}.rs`、`tests/daemon_cli.rs` |
| 55 | **参数面继续收口（242→244/384，63.5%）**：`cooperate.sync.max_tokens` 真实实现近似预算（裁大文本 + 签名键，带 budget 标识，新增 coop 测试）；`dialog.dismiss.text` 接受但忽略并在 schema 注明；分析器新增 `tool-local` 桶（record_await.timeout_ms 归位）。真缺口 7→**4 实例/2 组**（tab_borrow.confirm 需先迁借用功能；network.max_text_chars 需抓响应体）。扩展/单元/Rust 测试全绿（449），契约链重生成 | `lib/schemas.mjs`、`runtime/cooperation.ts`、`mcp/tools-debug-b.mjs`、`tools/migration/mcp-surface.mjs` |
| 54 | **Rust daemon ↔ 真实 0.4.5 扩展联调**：让真实 Edge 扩展连 Rust daemon、用 Rust CLI 驱动真实页面，暴露并修复 3 个真实契约 bug：①未配对首连 `hello{authChallenge:true}` 无 `authKeyId` 被误拒（Node 语义是按普通 hello 接受）；②0.4.5 扩展响应帧是 `{type:"res"}` 而非 `call-res`，转发永远等超时；③`session.start` 在 Node 是 **daemon 本地编排**（调扩展 `window.newAgent`），Rust 误转发给扩展，且后续方法需 daemon 把 `session` 解析成 `tabId` 注入。同时补 15s ping 保活（原 30s 读超时会把扩展踢掉）。新增 `tools/migration/rust-real-extension-e2e.mjs`（11 步全 PASS，写 `reports/phase3/rust-real-extension-e2e.json`）与 2 个 Rust 集成回归测试（plain hello、session.start+res+tabId 注入）；Rust 测试 447 → **449**，clippy 全绿 | `crates/bb-daemon/src/{extension,bridge,rpc,state}.rs`、`tests/daemon_cli.rs`、`tools/migration/rust-real-extension-e2e.mjs` |
| 53 | **真实扩展联调落地**：用 0.4.5 产品扩展（`extension/`）+ 真实 Edge 158 跑仓库既有 `tools/e2e.mjs`，**222/222 全通过**（含 request-help 浮层/完成条件、长截图分块、视频录制、弹窗 RTL、审计、doctor 等）；新增 `tools/migration/real-extension-e2e.mjs` 落成 `reports/phase3/real-extension-e2e.json`；`verify-all` 增加证据检查（存在且 PASS，不重复开浏览器）；验收单该行从"未做"改为"已做"。注：本次验证的是 0.4.5 产品扩展，TS 产物（apps/extension）仍需单独联调 |
| 52 | **request-help 参数面闭合**：核查发现扩展 runtime 早已实现 request-help（浮层/完成条件/交还），缺的是协议 schema。补 `request-help` 的 `title/target/targets/criteria/prompt`；浮层新增「需要处理的元素」「完成条件」文案列表；runtime 把 targets/criteria 透传浮层；MCP `browser_assist_request_help` 暴露 `targets/title`；分析器登记 `completion_criteria→criteria` 改名。协议覆盖 **239→242/384（63.0%）**，真缺口 10→7 个实例（5 组）。新增 1 个 coop 测试；修正 2 个 CLI flag 快照期望；unit 5064 全过，Rust 447 全过，clippy 全绿 | `lib/schemas.mjs`、`apps/extension/src/content/cooperation.ts`、`runtime/cooperation.ts`、`mcp/tools-m6b.mjs`、`tools/migration/mcp-surface.mjs` |
| 51 | **transfer TTL sweep + daemon 直连并发证据**：`transfer.sweep()` 清理未完成 idle / 已完成超时条目（TTL=0 关闭该维度，回拨时间可测），新增 1 单测；新增 `tools/migration/daemon-concurrency.mjs`（直连 `/rpc` 32 并发×3 轮 + 顺序基线，写 `reports/phase3/daemon-concurrency.json`）。实测：顺序 p50 **2.59 ms**、32 并发墙钟 **~34 ms** / p50 **~27 ms**，而 CLI 并发 p50 144 ms → 证明 CLI 并发瓶颈在 Windows 进程创建而非 daemon。Rust 测试 446 → **447**，clippy 全绿 | `transfer.rs`、`tools/migration/daemon-concurrency.mjs`、`MIGRATION-RUNBOOK.md` §13 |
| 50 | **transfer 配额 + auth-commit 分阶段激活**：`transfer` 增加 `TransferPolicy`（并发 16 / 总字节 512MiB / 会话 8 / 会话字节 256MiB，`BB_TRANSFER_*` 可覆盖，拒绝 → `E_TRANSFER_LIMIT` 且不建目录），2 个配额单测；`pair.renew` 生成 pending txn，hello-ack 带 `deviceStatus/commitTxn/commitProof`，新增 `auth-commit` 消息校验 HMAC 并清 pending（错误 txn/proof → `E_AUTH_FAILED`），配对单测 + 真实 WS 端到端测试各 1 个。Rust 测试 442 → **446**，clippy 全绿 | `transfer.rs`、`pairing.rs`、`extension.rs`、`tests/daemon_cli.rs` |
| 49 | **WS 挑战-应答认证落地**：新增 `auth.rs`（keyId=sha256(token).hex[..32]、双向 HMAC 证明、5s 过期、常量时间比较、状态机），`extension.rs` 的 hello 支持 `authChallenge:true` → `auth-challenge` → `auth-response` → 校验后 hello-ack 带 `serverProof`；配对存储增加 `find_secret_by_key_id`（设备 token 可反查）；`local.trust strict=true` 时未认证直接 `E_PAIR_REQUIRED`；能力清单恢复 `pairing`（tls 仍不宣称）。端到端集成测试 2 个（真实二进制 + 真实 WS 帧，含未知 keyId/错误 proof 负例）。Rust 测试 433 → **442**，clippy `-D warnings` 全绿 | `crates/bb-daemon/src/auth.rs`、`extension.rs`、`pairing.rs`、`tests/daemon_cli.rs` |
| 48 | **session.start 回填启动日志**：`bridge::bind_session_if_needed` 在 `session.start`/`start_tracked` 成功后，若请求带合法 `requestId` 就写 `ready`（含 sessionId/tabId/windowId），`session.request_status/claim` 不再是死路；Rust 测试 430 → **433** | `crates/bb-daemon/src/bridge.rs`、`start_journal.rs` |
| 47 | **Rust daemon 四块空壳补齐**：新增 `crypto.rs`（SHA-256/HMAC-SHA256/base64，NIST+RFC4231 向量）、`pairing.rs`（pair.create/list/redeem/renew/revoke + HMAC 证明 + pairings.json/devices.json 持久化）、`transfer.rs`（begin/chunk 连续性+resume 重叠比对+单块/整文件 sha256+read/release，上限 64 MiB）、`start_journal.rs`（session.request_* 令牌与预写日志，E_REQUEST_CANCELLED/E_START_NOT_READY/E_START_PENDING 同码）；`operations.get` 改扫 audit JSONL。Rust 测试 406 → **430**（daemon 106 单测 + 12 CLI 集成），clippy `-D warnings` 全绿，门禁仍 30 PASS + 1 PASS-WITH-SKIP | `crates/bb-daemon/src/{crypto,pairing,transfer,start_journal}.rs`、`STATE`/`rpc.rs`/`local_ops.rs`、`EXTENSION-WIRE-COMPAT.md` §5.4 |
| 46 | **如实修正能力宣称**：Rust daemon 的 `hello-ack.capabilities` 不再虚报 `pairing`/`tls`（实际未实现认证/TLS）；并在 `EXTENSION-WIRE-COMPAT.md` §5.4 列出 Rust daemon 六项已知未实现能力（挑战-应答、配对兑换/续期/吊销、TLS、transfer.*、session.request_*、operations.get） | `crates/bb-daemon/src/extension.rs`、`docs/analysis/EXTENSION-WIRE-COMPAT.md` |
| 45 | **download 参数经 CLI flag 闭环**：Node CLI 加 `--relative-dir`（`--max-bytes` 已有）→ `cli-flags.json` 重生成（232 values）→ Rust CLI 透传 → MCP `browser_download` 暴露 `browser_relative_dir`/`max_byte_size`；MCP 入参真缺口 20→18；CLI 矩阵仍 129/133、Rust 107 单测与 clippy 全绿 | `cli/main.mjs`、`cli/commands/files.mjs`、`crates/bb-cli/.../input_extra/mod.rs`、`protocol/cli-flags.json` |
| 44 | **MCP 参数面收尾**：本轮再补 10 组（snapshot 预算 / select.values / hover.modifiers / tab.index / session 宽高 / dialog.accept.id / get_html.max_bytes / download 目录+限流 / wait_until / poll_ms），全部含扩展 TS 实现与单测；覆盖 **207 → 239/384（62.2%）**。剩余 6 组全部有明确原因（3 组是扩展未实现的人工协助/借用，2 组语义不适用，1 组是工具本地参数已支持） | `docs/MCP-PARAM-PARITY.md` §12、`protocol/mcp-tools.json`（schemaHash `4205a00380f7af0c…`） |
| 41 | **press.modifiers / hold_ms 端到端打通**：协议加参数 → 扩展可信路径（CDP 组合键 + 按住 holdMs）与内容脚本路径（事件 init 修饰键，holdApplied=false）→ MCP 自动暴露；两侧单测覆盖；覆盖 221→**223/384（58.1%）**。同时修掉"残留 bb-daemon 锁住 target 导致构建 os error 5"与"性能步骤在负载下误报"两个环境问题（perf 步骤加 retries） | `apps/extension/src/{actions/extended.ts,scripting/input.ts,content/advanced.ts}`、`protocol/mcp-tools.json`（schemaHash `1965f050aa3ada57…`） |
| 40 | **终版收尾**：英文摘要刷新为当前实测（406 测试 / 31 步门禁 / 100 工具 / 221 参数 / 650 万次 0 失败）；`verify-all` 19/19；发布自检 READY；未达成项（并发 ≥2×、MCP 参数超集、72h soak）在摘要与验收单中如实列出 | `docs/MIGRATION-SUMMARY.en.md`、`reports/final-verification.json` |
| 39 | **一键验收 `verify-all.mjs`**：19 项检查串成一条命令（契约×8、文档漂移×2、MCP 自检、Node 单测、扩展单测、Rust 构建+测试、全门禁、发布自检、红线、tag），实测 **19/19 PASS**；写报告 `reports/final-verification.json` | `reports/final-verification.json`、`tools/migration/verify-all.mjs` |
| 38 | **验收单**：新增 `tools/migration/acceptance.mjs` 自动生成 `docs/MIGRATION-ACCEPTANCE.md`（12 个维度：实测/证据/判定 + 硬约束 + 未达成项 + 一键复验），并进门禁（`acceptance-no-drift`）；门禁 31 步 30 PASS + 1 PASS-WITH-SKIP | `docs/MIGRATION-ACCEPTANCE.md`、`reports/gate.json` |
| 37 | **第一个 TS 功能类参数 `reload.hard`**：扩展 `commands.ts` 传 `bypassCache`、协议加 `hard`、MCP 自动暴露、新增扩展单测（假 API 记录 lastReload 断言两种路径）；协议覆盖 220→**221/384（57.6%）**；406 测试全绿 | `apps/extension/src/runtime/commands.ts`、`apps/extension/tests/runtime.test.ts`、`protocol/mcp-tools.json`（schemaHash `ead91eb5ef218983…`） |
| 36 | **click 坐标点击**：`browser_click` 支持 BSK 的 `capture_id/image_x/image_y`，按条件路由到已有 `click-point` 方法（MCP 侧 paramOverrides，避免影响 screenshot 的 captureId）；新增 4 条单测，MCP 真缺口 42→38；MCP 契约重生成、Rust 重建、406 测试全绿 | `tests/unit/mcp-click-point.test.mjs`、`protocol/mcp-tools.json`（schemaHash `3403982c4b535a43…`） |
| 35 | **MCP 参数面第二批**：核对每个扩展处理器后，只把**真正被消费**的 `settleMs` 暴露给 8 个动作工具（registry 统一 settle 逻辑，5 处调用点）；覆盖 219→**220/384（57.3%）**；并更正上一版"21 个已实现"的乐观估计（多数是文件级假阳性，属新功能） | `protocol/mcp-tools.json`（schemaHash `2622a5ceb141da1a…`）、`docs/MCP-PARAM-PARITY.md` §5 |
| 34 | **MCP 参数面第一批**：126 个扩展方法统一暴露 `timeoutMs`（BSK 的 `timeout_ms`）——实现早已支持、只是契约没声明；参数覆盖 207→**219/384（57.0%）**，54/100 工具直接暴露；23 个固定超时工具在契约里显式登记 unexposed 理由；生成物 `extension/src/generated/protocol.js` 随单一源更新；Rust bb-mcp 重建，406 测试全绿 | `protocol/mcp-tools.json`（schemaHash `72db2b307da2b8e6…`）、`docs/MCP-PARAM-PARITY.md` |
| 32 | **门禁与证据彻底解耦**：基准脚本全部支持 `--out`，门禁副本统一写 `reports/gate/`；新增门禁步骤 `evidence-no-drift` 校验自动生成的证据表与报告一致；修掉 soak `--json` 早退导致 pidfile 残留的 bug | `tools/migration/lib/report-path.mjs`、`reports/gate/`、`docs/MIGRATION-FINAL-EVIDENCE.md` |
| 31 | **90 分钟长稳完成**：5,400 s / **6,264,133 次请求 / 0 失败**、p50 0.799 ms、句柄 Δ0、线程 Δ-3、RSS Δ-0.04 MiB；累计 6 轮 6,506,133 次 0 失败。修复**门禁覆盖 canonical 报告**的系统性问题（基准脚本加 `--out`，门禁写 `reports/gate/`）；新增自动生成的 `docs/MIGRATION-FINAL-EVIDENCE.md`（防文档漂移，`--check` 可验） | `reports/phase3/soak-long.json`、`reports/phase3/reliability-summary.json`、`docs/MIGRATION-FINAL-EVIDENCE.md` |
| 30 | **可靠性证据汇总工具** `reliability-summary.mjs`（累计 42,000 次请求 / 0 失败 / 句柄线程 Δ0 / RSS ≤+0.74 MiB），进门禁；核对 Node 侧 `sendInstanceEvent` **无调用点**，修正"event 帧是 Rust 缺口"的说法 | `reports/phase3/reliability-summary.json` |
| 27 | **对照真实扩展源码修正线协议**：命令帧 `type` 由 `call` 改为扩展唯一接受的 `cmd`；`hello-ack.capabilities` 改为字符串数组；`call-res.id` 兼容字符串。mock 由"自指"改为"按真实扩展行为"后 12/12 仍 PASS | `tools/migration/ws-e2e.mjs`、`reports/phase3/ws-e2e`（运行输出） |
| 26 | **启动地板测量**：最小 Rust hello-world p50 10.37 ms vs `bb-cli --version` 9.68 ms（差 **-0.69 ms**）→ 已到 OS 进程创建地板，cold-start 余量薄是结构性的；新增 `tools/migration/startup-floor.mjs` 进门禁 | `reports/phase1/startup-floor.json` |
| 25 | `bridge-rs mcp` 直通 `bb-mcp`（命令面 128 → **129/133 = 97%**）；启动余量实验（`--icf=all` 无效，已回退） | `reports/phase1/cli-matrix-daemon.json` |
| 24 | **性能复测**（二进制重建后）：冷启动 8.26 vs BSK 17.54（**0.47×**，余量 0.51 ms）、warm 12.52 vs 18.89（0.66×）、RPC p99 2.36 ms、MCP 启动 0.08×/RSS 0.12×；包体 2.14 MB。**结论：实现面补齐让冷启动余量变薄** | `reports/phase1/startup-spike-bsk060.json`、`reports/phase2/mcp-bench.json`、`reports/phase3/soak-reps-summary.json` |
| 23 | **带 daemon 的逐命令差分** `tools/migration/diff-cli-matrix-daemon.mjs`：daemon 在线时 Node vs Rust 一致率 128/133，**Rust 侧 E_UNKNOWN_METHOD = 0**；抓到并修掉 3 类真实语义差异（tab 的"先连 daemon 再查会话"顺序、debug status 的回退组合、debug operations 的方法名） | `reports/phase1/cli-matrix-daemon.json` |

**当前 gate**：27 步，26 PASS + 1 PASS-WITH-SKIP（deny/audit 缺工具）+ 0 FAIL；Rust 测试 406。
**仍未达成**：72h soak（长稳以 90 分钟为上限）、覆盖率引导 fuzz、MCP 参数面超集（27 个参数名属产品决策）。
