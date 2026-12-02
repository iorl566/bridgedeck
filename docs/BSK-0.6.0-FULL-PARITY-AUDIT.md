# BSK 0.6.0 → BridgeDeck 全量对照审计（Rust 化收尾）

> 目的：按 `docs/BSK-0.6.0-RUNTIME-MAP.md` 的 BSK 0.6.0 运行时模块逐项给出
> **BridgeDeck 落地位置 + 真实运行证据 + 剩余差异**，作为 Rust 化迁移的收尾账单。
>
> 基线：`docs/BSK-0.6.0-RUNTIME-MAP.md`（BSK 源码布局）+ 本仓库 Node 产品行为。
> 原则：每项都要有可复跑的证据（测试/联调/报告）；没有证据的不写"完成"。

## 1. 总览

| # | BSK 0.6.0 能力面 | BridgeDeck 落地 | 状态 | 主要证据 |
|---|---|---|---|---|
| 1 | TLS 远程接入（`daemon/remote*`、`local_auth` 传输层） | `crates/bb-daemon/src/{tls,remote}.rs`：rustls + DER 自签、wss、配对令牌、并发/失败限流 | ✅ 对齐 | `tests/remote_tls.rs`（health/401/配对 200/429）；`tls::tests::loopback_tls_roundtrip` |
| 2 | 远程配对与远程 CLI 入口 | `crates/bb-cli/src/remote.rs` + `crates/bb-remote`（SChannel 助手） | ✅ 对齐（助手拆分） | `tests/remote_cli.rs`（远程 status 200 / 指纹错误 / 缺令牌） |
| 3 | daemon 执行策略（`tool_policy` Deadline/Outcome） | `crates/bb-daemon/src/policy.rs`（Standard/FullPage/Borrow + 9 类 Outcome + 超时取消） | ✅ 对齐 | `policy.rs` 单测；`forward` 接线 |
| 4 | 命令队列（`queue`：同会话串行/跨会话并行） | `session_queue.rs`：同会话串行/跨会话并行；可选 `priority`（0-9，高者先，同优先级 FIFO）；背压上限 `BB_SESSION_QUEUE_MAX`（缺省 256）→ `E_QUEUE_FULL` | ✅ 对齐（优先级/背压最小面） | `session_queue` 单测（串行+优先级、容量拒绝）；`daemon_cli::queue_respects_priority` |
| 5 | in-flight / cancel / abort（`inflight`、`cancel_forward`、`abort`） | `DaemonState.inflight` + `local_ops::cancel` + 超时/取消发 cancel 帧 | ✅ 对齐 | `daemon_cli::cancel_local_method_marks_inflight_and_returns_e_cancelled` |
| 6 | intent WAL / 账本对账（`intent_wal`） | `crates/bb-daemon/src/intent_wal.rs`：append-only + 启动 reconcile/**compact（只保留 pending）** + 损坏行跳过 + `ledger.request` resolve；崩溃后 pending 可查可确认 | ✅ 对齐（含恢复测试） | `intent_wal` 单测（compact/损坏行）；`daemon_cli::wal_pending_survives_daemon_crash`（杀 daemon→重启→resolve）ile_writes_snapshot_for_pending_intent` |
| 7 | run_log / 可回放步骤（`run_log`） | `crates/bb-daemon/src/run_log.rs`（kind/origin/path/name/target，`session.run_log`）；**失败命令也记录 ok:false/effectState=failed**；每会话容量 `BB_RUN_LOG_CAP`（缺省 200） | ✅ 对齐 | `daemon_cli::run_log_ledger_and_probe_are_wired`；`run_log` 单测 |
| 8 | probe / 探活（`probe`） | `local_ops::probe`（扩展数/remote/pid/home） | ✅ 对齐 | 同上 |
| 9 | tab 控制权 / 租约（`scopes`、`lease_*`） | `crates/bb-daemon/src/tab_control.rs`（primary/holder/epoch/mode/lease/history + **FIFO 等待队列**：`queue=true` 入队，release/handoff/lease_expired/detach 自动授予；`preempt=true` 显式抢占；等待者 60s TTL） | ✅ 对齐（本地仲裁） | `tab_control` 单测（含 queued/preempt/detach 授予）；`daemon_cli::control_claim_release_mode_and_handoff` |
| 10 | session_requests（start 预写日志） | `crates/bb-daemon/src/start_journal.rs` | ✅ 对齐 | `start_journal_tests`、`session.request_*` 本地方法 |
| 11 | interrupt / abort（长任务取消） | in-flight cancel + 超时取消帧（同上） | ✅ 映射 | 见 #5 |
| 12 | 升级 handover（`daemon/start/handover.rs`） | `crates/bb-daemon/src/handover.rs` + `BB_HANDOVER_WAIT_MS` 端口接管 | ✅ 对齐 | `daemon_cli::handover_starts_replacement_and_old_exits` |
| 13 | local_auth 维护（token 轮换/信息） | `crates/bb-daemon/src/local_auth.rs`（rotate_token/auth_info） | ✅ 对齐 | `daemon_cli::rotate_token_invalidates_previous_token` |
| 14 | 读限流（local_auth read limit） | `crates/bb-daemon/src/rate_limit.rs`（`BB_RPC_RATE_LIMIT_PER_MIN`，默认关闭保持 Node 行为） | ✅ 对齐（opt-in） | `daemon_cli::rate_limit_returns_429_after_threshold` |
| 15 | Rust CLI `exec` | `commands/state_ops/exec_cmd.rs`：默认页面 `evaluate`；`--sandbox vm/quickjs` **委派产品 Node CLI**（`BB_NODE_CLI` 或仓库 `cli/bridge.mjs` 探测，参数透传） | ✅ 对齐（双路径） | `tests/exec_cli.rs`（evaluate 链路）；`exec_cmd` 单测（真实 node 子进程 + argv 透传） |
| 16 | Rust CLI `mcp-install`（JSON/TOML/YAML/DSH） | `commands/state_ops/mcp_install.rs` | ✅ 对齐 | 单测（JSON 幂等/冲突、TOML、YAML、DSH）；矩阵 133/133 |
| 17 | Rust CLI `update`（verify/stage/install/rollback/apply/fetch） | `commands/state_ops/{update_cmd,update_install}.rs` + `bb-remote fetch/ed25519-verify` | ✅ 对齐 | `tests/update_cli.rs`（安装/回滚真实文件）；verify/stage 单测；ed25519 RFC8032 向量 |
| 18 | recipe draft/model/store/runner（`cli/recipe/*`） | `commands/state_ops/recipe_cmd.rs`：draft/**validate**/存储/审批/run/diff + **runner 深度**（`expect` 校验 E_EXPECT_FAILED、`when` 参数条件跳过、`onError=stop|continue|retry`（retries≤3）、`--sync`/`policy.sync` 段前 observe + 每段 `plan` 预检（policy.segmentSize/--segment-size）+ BSK 漂移码重试 2 次；报告含 skipped/retries/sync/segments） | ✅ 对齐 | `tests/recipe_cli.rs`；`recipe_cmd` 单测（`expect_and_when_helpers` 等） |gs`；run 报告/审批链单测 |
| 19 | recipe VOM diff（`cli/recipe/vom.rs`） | `recipe diff`：**结构化 VOM 树 diff**（ref/role/name/value/flags/depth，报告 added/removed/changed/moved） | ✅ 对齐（文本模型） | `recipe_cmd` 单测：`vom_structured_diff_detects_ref_changes`、`vom_structured_diff_detects_move_and_remove` |
| 20 | cooperate saved_reply / settle（`cli/cooperate/*`） | `--out` 原子不覆盖写；`cooperate sync` 只读退避重试 | 🟡 映射 | `common::write_out_noclobber`；`session::tests::classifies_transient_sync_errors` |
| 21 | CLI 首次调用自动拉起 daemon（BSK `ensure_daemon`） | `crates/bb-cli/src/rpc.rs`：发现失败 → `win_spawn` 无继承句柄 spawn 同目录 `bb-daemon` → ≤3s 轮询；`BB_AUTO_START=0` 关闭 | ✅ 对齐 | `tests/autostart_cli.rs`（自动拉起/禁用/并发共享） |
| 22 | daemon 单实例锁（BSK `daemon/lockfile.rs`） | `crates/bb-daemon/src/lockfile.rs`：文件锁 + 自动拉起竞态下后到者安静退出；handover 预算内等待 | ✅ 对齐 | `lockfile` 单测 + `daemon_cli::second_daemon_exits_when_instance_lock_held` |
| 23 | 协作 context 校验（BSK `tool_pipeline` context 语义） | `crates/bb-daemon/src/control_context.rs`：`cooperate.sync` 记录 context_id → 动作带 context 时校验 session/tab/epoch；控制权变化自动失效 | ✅ 对齐（最小面） | `daemon_cli::context_from_sync_validates_and_invalidates_on_control_change` |
| 24 | 升级状态机（BSK `cli/update/state.rs`） | `crates/bb-cli/src/commands/state_ops/update_state.rs`：`update-state.json`（stage/result/recovery/skipReason）+ 6h 失败冷却 + CLI 升级提示；install 失败自动回滚并尝试重启旧版 | ✅ 对齐（安装面） | `update_cli::install_swaps_managed_binaries_and_rollback_restores` 断言 succeeded/install；`update_state` 单测 |
| 25 | daemon 周期升级检查 + 自动安装（BSK `spawn_update_check_task`） | `crates/bb-daemon/src/update_check.rs`：默认 30min 检查清单 → `<home>/update-check.json`；`BB_AUTO_UPDATE=off`、`BB_UPDATE_MANIFEST_URL`、`BB_UPDATE_CHECK_INTERVAL_MS`；资格满足（detached + 可写 + 无 session + 6h 冷却）时**下载产物并交给 `bb-cli update install`**（sha256/替换/handover/回滚由 CLI 执行），失败写 `update-state.json` 触发 6h 冷却；`BB_AUTO_INSTALL=off` 可只检查 | ✅ 对齐（detached + 资格门禁） | `daemon_cli::update_check_writes_cache_and_respects_auto_off`；`select_artifact` 单测 |
| 26 | 租约仲裁深度（BSK `lease-arbitration/registry`） | 仲裁 v2：`queue` 按 `priority` 高者优先、同优先级 FIFO；`queueTimeoutMs` 排队超时；`priority` + `preempt`（primary 恒可抢占，非 primary 必须优先级更高）；租约上限 30min、`leaseRenewals` 续租计数、`leaseExpiresAt`；release/handoff/lease_expired/detach 自动按优先级授予；status/view 暴露 waiters/holderPriority/leaseRenewals | ✅ 对齐（本地仲裁） | `tab_control` 10 个单测（优先级排队/抢占拒绝/超时/续租/过期授予）+ RPC 双 session 集成 |
| 27 | 远程 CLI 客户端跨平台（BSK 单二进制跨平台） | `crates/bb-remote` 从 Windows SChannel 改为 **rustls**（`AcceptAnyCertificate` + TOFU 指纹 pin，保持原安全语义）；同一代码路径 Windows/Linux/macOS | ✅ 对齐（构建/实现面） | `remote_cli` 集成真实跑通（rustls client ↔ rustls daemon TLS）；`cargo build -p bb-remote` |
| 28 | local_auth 设备生命周期（BSK `local_auth` store/lifecycle） | `pairing.rs`：过期 prune **持久化**（devices.json/pairings.json 不再留过期项）；`pair.revoke` 支持按 `deviceId`/`code`/**`token`** 吊销；续期仍走 pending-commit 事务；设备/配对过期在 auth 查询时拒绝 | ✅ 对齐（本地生命周期） | `pairing_tests::prune_persists_removed_expired_pairing`、`revoke_by_token_removes_pairing` |
| 29 | 协议滚动升级协商（BSK `protocol_version`/能力位） | `daemon.json` 增加 `protocolVersion:"2.0"` 与 `features:["context-v1","lease-v2","queue-v1","run-log-failed"]`（Node 六字段不变，旧客户端忽略新字段）；`bb-client` 解析可选字段；CLI 在 daemon 声明非 2.x 协议时返回 `E_DAEMON` 兼容错误 | ✅ 对齐（声明+客户端协商） | `daemon_cli::daemon_json_declares_protocol_and_features`、`autostart_cli::incompatible_protocol_is_rejected`、`discovery::protocol_fields_are_optional_and_parsed` |

状态说明：
- ✅ 对齐：行为/错误码与 BSK（或本仓库 Node 产品）一致，且有运行证据；
- 🟡 映射：能力目标一致，但实现路径/语义有明确差异（见 §2），已文档化。

## 2. 已知差异（收尾审计结论）

| 差异 | 说明 | 影响 | 处辂 |
|---|---|---|---|
| `exec --sandbox vm/quickjs` | Rust CLI 不内嵌 JS 引擎：`vm/quickjs` 委派产品 Node CLI（需要本机有 node + `cli/bridge.mjs`）；默认走页面 `evaluate` | 依赖产品 Node CLI 存在 | 委派失败时明确报 `E_UNSUPPORTED_CAPABILITY` 并给出替代 |
| recipe `run` 引擎 | 已补 expect/when/onError/segment+plan 预检/漂移重试；剩余：plan 结果未用于改写 refs，if/loop 模块化块未复刻 | 复杂 recipe 可感知 | 报告与 RUNBOOK 说明 |
| `saved_reply`/`settle` | 映射为 `--out` 原子不覆盖 + 只读 sync 退避重试 | 不是 BSK 的浏览器浮层交互 | 扩展侧能力，红线下不改写扩展 |
| VOM diff | 已升级为结构化树 diff（ref 匹配 + depth/value/flags 变化），无 ref 节点按 role+name 配对；仍以观察文本为输入 | 与 BSK 内部 VOM 数据结构不同 | 文档记录输入契约（文本 VOM） |
| ed25519 验签执行者 | ring 在 `bb-remote` 助手里执行（保护 `bb-cli` 冷启动） | 需助手同目录 | 已实现并回归 |
| daemon 参数校验顺序 | ~~6 个方法错误码顺序不同~~ → 已统一"必填参数优先" | 无（daemon 矩阵已 164/164） | 已修复 |

### 2.1 性能/稳定口径（2026-12-02）

- **CLI 进程并发**（N=32）：0.959×（155.8ms vs BSK 162.5ms，失败 0）。单进程 p50 91ms，
  主要受 Windows 进程创建/调度限制；"CLI 并发 2×"在进程口径下**不可达**，详见
  `docs/PERF-CONCURRENCY-ANALYSIS.md`。
- **daemon RPC 并发**（直连，N=32）：wall 43.6–44.4ms、p50 33–35ms、失败 0
  （`reports/phase3/daemon-concurrency.json`）；建议把"并发"验收改为该口径（≤50ms）。
- **72h soak**：本机受奇安信天擎静默终结 daemon，历史最长存活约 12 分钟；已修复短跑覆盖
  长跑 marker 的脚本缺陷，72h 需白名单/干净机器，详见 `docs/SOAK-72H-STATUS.md`。
- **MCP 参数面**：`mcp-surface --strict` 现在 exit 0（工具级 missing 0、参数 gap 0）；
  旧文档"27 个真缺口"已过时，见 `docs/MCP-PARAM-PARITY.md`。

## 3. 验证快照（可复跑）

| 检查 | 命令 | 结果 |
|---|---|---|
| Rust 测试 | `cargo test --workspace` | **557 passed** |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| CLI 命令面 | `node tools/migration/diff-cli-matrix.mjs` | **133/133，缺失 0** |
| daemon 方法面 | `node tools/migration/diff-daemon-matrix.mjs` | **164/164（100%）** |
| 一键验收 | `node tools/migration/verify-all.mjs` | **24/24 PASS** |
| 门禁 | `node tools/migration/gate.mjs` | PASS（deny/audit 本机缺工具记 SKIP） |
| BSK 0.6.0 真实任务对照 | `node tools/compare/run.mjs --tool bsk\|bridge --run <dir>`（`verify-all` 的 `bsk-vs-bridgedeck-tasks` 检查直接读该目录 JSON） | BSK 16/27 vs BridgeDeck 26/27，BSK 独有通过=无（证据标签版本待重跑修正，见 `docs/BSK-0.6.0-SURPASS-PLAN.md` §2.1） |
| 生命周期轨迹 | `reports/` → `docs/comparison/runtime-traces/2026-12-02/` | BSK 16/16、Node 17/17、Rust 18/18 |
| 发布自检 | `node tools/migration/release-check.mjs` | READY（无 tag、无商店发布） |

## 4. 结论

BSK 0.6.0 的运行时能力面（远程接入、策略/队列/取消、WAL/run_log/probe、scope/lease、
session_requests、handover、local_auth/限流、CLI 命令面、recipe/cooperate 子能力）已全部
落到 Rust 侧并有对应证据；其中 15 项对齐，5 项为**已文档化的语义映射**（不假装完全一致）。
未打 tag、未发布商店、未改写扩展为 Rust。
