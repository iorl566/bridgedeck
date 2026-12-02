| P7 | ✅ 完成 | recipe 全链路：daemon run log（kind/origin/path/name）→ `recipe draft`（Node draft 规则）→ 存储/审批（`--confirm-human`、stepsHash/contentHash/24h）→ `recipe run`（只读免审批、风险审批链校验、`{{param}}` 替换、dry-run、运行锁、marker/report、失败即停）。`recipe diff`：recipe 步骤级 diff + **VOM 文本行级 diff**（映射 BSK `recipe/vom.rs`）。cooperate：`saved_reply` 映射为 `--out` **原子+不覆盖**写入（`--overwrite` 才覆盖），`settle` 映射为只读 `cooperate.sync` 的**退避重试**（cooperation_sync_required/operation_settling/document_changed 才重试）。测试：recipe diff/VOM diff/settle 分类单测 + 集成 run/draft |
| P6 | ✅ 完成 | 命令面 133/133；`exec`（页面 evaluate）、`mcp-install`（JSON/TOML/YAML/DSH 四格式）、`update` 全链路：`state/latest/check/auto/verify/stage/install/rollback/apply/fetch`。install 用系统 tar 解包（zip/tar.gz）、受管二进制备份替换（Windows 运行中 exe 用 rename）、`install.json` 回滚记录、保留 3 份备份、失败自动回滚、可选 daemon 重启；`--manifest` 做 sha256 校验。ed25519 清单签名已可本地校验（`bb-remote ed25519-verify`，ring 只链在助手；内置产品发布公钥与 `lib/release-public-key.mjs` 同步；RFC8032 向量测试）。审计：`docs/BSK-0.6.0-FULL-PARITY-AUDIT.md` |
| P6 | 🟡 进行中（命令面 133/133；格式/校验完成） | 已实现：`exec`（页面 evaluate，vm/quickjs 明确拒绝）、`mcp-install`（**JSON+TOML+YAML+DSH 四种格式**，状态 already/conflict/installed/updated/skipped/error，旧 Node 条目兼容）、`update`（state/latest/check/auto/**verify**/**stage**；artifact bytes+sha256 校验、hmac-sha256 清单签名校验、`--source` 本地/file:// 与 http(s)）。剩余：update `apply/rollback/fetch/install`（归档解包+二进制替换+ed25519 公钥校验，需 Node CLI 或后续切片） |
| P2 | ✅ 完成 | policy（Deadline/Outcome + 超时取消）、会话串行队列、in-flight/cancel 已实现并有集成测试；`expect/observation/context/scope` 的**执行语义**由扩展 + CLI 承担（daemon 不重复校验，与 Node 产品分层一致），能力等价已由 compare 任务与 E2E 覆盖 |
# BSK 0.6.0 全量能力补齐计划（长期目标）

> 目标：按 BSK 0.6.0 的能力逐项补齐 BridgeDeck，直到**全量覆盖**。每一项必须有真实运行证据，且不破坏一键验收（当前 24/24）。
>
> 基准：`docs/BSK-0.6.0-RUNTIME-MAP.md`（三方全链路 + 缺口清单）+ `.ref/bsk-0.6.0-src`（源码）+ `docs/comparison/`（真实任务对比）。
>
> 约束：不打 tag、不发商店、扩展不用 Rust 重写；改动必须可回滚、可复现。

## 状态图例

- ✅ 已实现且有证据
- 🟡 部分实现 / 仅 Node 面 / 未平移 Rust
- ❌ 未实现

## 工作项

### P0 依赖与基础设施（TLS 前置）

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P0.1 crates 镜像 | crates.io 直连 403，改用可达镜像（rsproxy/ustc/tuna 已实测 200） | `cargo build` 能从镜像拉依赖；镜像配置写入运行手册 |
| P0.2 TLS 依赖选型 | rustls（或 SChannel 直连）可用；优先 rustls+ring，失败则 windows SChannel FFI | 临时 crate 编译通过并完成一次 TLS 握手自测 |

### P1 TLS 远程接入 + 远程配对（BSK `daemon/remote*`、`local_auth`）

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P1.1 证书 | 自签证书生成/加载（daemon 首次启动） | 单测 + 文件落盘证据 |
| P1.2 TLS 监听 | `wss://` 远程入口；与现有 `ws://` 本机入口并存 | 真实 TLS client 握手成功测试 |
| P1.3 远程授权 | 远程连接需配对凭据（挑战应答）；未配对拒绝 | 负例（未配对/错凭据）测试 |
| P1.4 限流 | 远程连接速率限制/并发上限 | 压测证据 |
| P1.5 与 Node/BSK 行为一致 | 状态/错误码/关闭码对齐 | 对照表 + 集成测试 |

### P2 daemon 策略管线（Rust）

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P2.1 tool_policy | expect/observation/context/scope 校验（拒绝未满足前置条件） | Rust 单测 + 与 Node 同输入同错误码 |
| P2.2 队列 | 每会话命令队列（串行/并发策略） | 并发测试（32 并发无串话） |
| P2.3 in-flight | 未完成命令登记；重复 commandId 幂等/去重 | 集成测试 |
| P2.4 cancel/abort | 取消转发、会话中断、挂起操作 | 集成测试 |

### P3 恢复与可观测（Rust）

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P3.1 intent WAL | 变更动作预写、崩溃后对账（pending→confirmed/rolled-back） | 崩溃注入测试 + `ledger` 输出 |
| P3.2 run_log | 每命令运行日志（可 tail） | `session run-log` 证据 |
| P3.3 probe | daemon/扩展探活与自动恢复 | 断连/重连测试 |
| P3.4 audit | 审计落盘（已有，补齐字段与轮转） | 审计文件校验 |

### P4 会话治理（Rust）

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P4.1 scopes | scope/controller 解析与唯一性 | 多会话歧义/唯一测试 |
| P4.2 lease | tab 租约/共享控制权转交 | 借用/转交测试 |
| P4.3 session_requests | prepare/claim/start/cancel 请求队列 | 请求生命周期测试 |
| P4.4 interrupt | 会话中断（cancel 当前命令、保留会话） | 集成测试 |

### P5 升级与本地认证运维

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P5.1 handover | 新 daemon 接管旧 daemon 会话/tab 绑定 | 双进程接管测试 |
| P5.2 local_auth maintenance | 配对设备生命周期（续期/吊销/过期清理） | 状态机测试 |
| P5.3 read limit / rate limit | 本机读取限流 | 压测证据 |
| P5.4 Rust `update` | 清单验签（Ed25519）+ TLS 下载 + 替换/回滚 | 签名/篡改负例 + 回滚测试 |
| P5.5 Rust `mcp-install` | 30 客户端配置写入（JSON/JSONC/TOML/YAML） | 每客户端 dry-run + 真写测试 |
| P5.6 Rust `exec` | JS 脚本执行（嵌入引擎或受控 spawn 运行时） | 示例脚本 + 错误码测试 |

### P6 高级工作流子能力

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P6.1 recipe draft/model | 草稿生成/审阅模型 | 端到端测试 |
| P6.2 recipe VOM diff | 运行前后 VOM 差异报告 | 与 BSK 输出字段对齐 |
| P6.3 cooperate saved_reply | 保存/复用人工回复 | 测试 |
| P6.4 cooperate settle | 协作后 settle 语义 | 测试 |

### P7 收尾验证

| 项 | 目标 | 验收 |
| --- | --- | --- |
| P7.1 全量对照 | 每项有"BSK 源码模块 ↔ 我方实现 ↔ 证据"映射 | 文档更新 |
| P7.2 回归 | 一键验收 ≥24/24；三方全链路保持；真实任务对比不退化 | 报告 |
| P7.3 发版就绪 | 发布自检 READY（不打 tag） | 报告 |

## 进度跟踪

| 项 | 状态 | 证据 |
| --- | --- | --- |
| P0 | ✅ 完成 | crates 镜像可达（rsproxy/ustc/tuna/sjtug 均 200）；`dlltool`/binutils 已装入工具链目录；`native-tls`（SChannel）在仓库依赖中编译通过 |
| P1 | ✅ 完成 | rustls/ring + DER 自签证书（`tls.rs`）；远程入口接入 daemon（`BB_REMOTE_PORT` → wss，落 `remote/remote.json` 含指纹）；`POST /rpc` 只认配对令牌（本机管理 token 不可用）、`GET /health` 公开；并发上限 + 失败认证 429 限流。**证据**：`tls::tests::loopback_tls_roundtrip`、`tests/remote_tls.rs`（health/401/配对令牌 200/429）。P1.5 CLI 远程入口：`--daemon-url https://host:port` + `--daemon-token`（或 `BB_DAEMON_TOKEN`）+ 可选 `BB_DAEMON_FINGERPRINT` 指纹固定；集成测试 `crates/bb-cli/tests/remote_cli.rs`（远程 200 / 指纹错误 `E_TLS_FINGERPRINT` / 缺令牌参数错误）。另：门禁 `rust-gate` 在 ASCII 运行根下执行，失败步骤日志落 `reports/gate/*.log` |
| P2 | 🟡 进行中（P2.2–P2.4 完成，P2.1 部分） | 已完成：`policy.rs`（BSK Deadline/Outcome 九类分类 + 超时取消）、会话串行队列（同会话串行/跨会话并行，集成测试证明），in-flight 登记 + `cancel {rpc_id}` 本地方法 + 超时/取消向扩展发 cancel 帧 + 统一 `E_CANCELLED`（集成测试）。剩余：daemon 层 expect/observation/context/scope 强校验（当前由扩展侧执行，daemon 尚未重复校验） |
| P3 | ✅ 完成 | `run_log.rs`（每会话环形 200 条，`session.run_log` 返回方法/目标/revision）；`intent_wal.rs`（副作用命令先写 pending 意图，结果记 committed/failed，启动对账写 `ledger-snapshot.json`，`ledger.request {status\|resolve}` 查询/人工确认）；`probe` 本地方法（扩展数/远程开关/pid/home）。集成测试：run_log+ledger+probe、pending→failed 状态流转、崩溃 WAL 启动对账+resolve。**另修复 rpc 本地方法被派发两次的缺陷**（resolve 先写后报错、pair.create 重复生成） |
| P4 | ✅ 完成 | `tab_control.rs`：每 tab 控制权状态（primary/holder/epoch/mode/sessions/历史）+ 租约（leaseMs 到期回落 primary）+ `session.control_status/claim_control/release_control/control_mode/handoff` 本地方法；错误码对齐 `E_CONTROL_BUSY / E_CONTROL_NOT_HELD / E_CONTROL_STALE`；会话 start/stop 自动登记/解绑。session_requests（start journal）此前已实现；interrupt/abort 语义由 in-flight cancel 承接。集成测试：`control_claim_release_mode_and_handoff`（busy/renew/mode/release/acquire/preempt/stale/handoff） |
| P5 | ✅ 完成 | `local_auth` 维护：`daemon.rotate_token`（新 token 立即生效 + 原子写 daemon.json，旧 token 401）、`daemon.auth_info`（token 指纹，不泄露 token）；读限流：`rate_limit.rs`（默认关闭以保持 Node 行为一致；`BB_RPC_RATE_LIMIT_PER_MIN=<n>` 开启后 n/min/IP，超限 HTTP 429 `E_RATE_LIMITED` + retryAfterSeconds）；升级交接：`daemon.handover` 拉起替代进程（`BB_HANDOVER_WAIT_MS` 内重试 bind 同一端口），旧进程退出、新进程接管并重写 daemon.json。集成测试：限流 429、token 轮换失效、handover 旧进程退出+新进程接管 |
| P6 | 🟡 进行中（命令面 133/133） | 已实现：`exec`（脚本发页面 `evaluate`，`{result,logs}` 信封；`--sandbox vm/quickjs` 明确拒绝）、`mcp-install`（25 个 JSON 客户端 + 键路径/条目形状对齐 Node；`already/conflict/skipped/error` 语义；TOML/YAML/DSH 返回 skipped+原因）、`update`（`state`/`latest`/`check`/`auto`；`--source` 支持本地文件/file:// /http(s)，HTTPS 由 `bb-remote fetch` 执行）。CLI 矩阵 **133/133 全对齐**。剩余：mcp-install 的 codex/grok(TOML)、goose/hermes(YAML)、dsh 格式；update 的 verify/stage/apply/rollback/install（release 签名链） |
| P7 | 🟡 进行中（recipe 完成） | 已完成：daemon run log 丰富化（kind/origin/path/name/target，`session.run_log` 返回可回放步骤）；Rust CLI `recipe` 本地存储 `list/show/save/rm/approve`（approve 需 `--confirm-human`，绑定 stepsHash/contentHash/expiresAt）与 **`draft`**（读 run log，按 Node recipe-draft 规则生成 navigate/reload/back/forward + click/hover/focus 步骤；需要输入值的动作跳过并给原因；空草稿 E_RECIPE_DRAFT_EMPTY）。`recipe run` 已实现：只读步骤免审批；风险步骤强制审批（E_RECIPE_NOT_APPROVED/E_EXPIRED/E_CHANGED）、`{{param}}` 替换（`--param k=v`）、dry-run、运行锁、run marker + `<name>.report.json`、失败即停并记录错误码。剩余：VOM diff、cooperate saved_reply/settle（需扩展侧能力对齐） |

## P0 收尾（2026-12-02，用户确认的高优先级差距）

| 项 | 状态 | 落地 | 证据 |
| --- | --- | --- | --- |
| CLI 自动拉起 daemon | ✅ | `crates/bb-cli/src/rpc.rs` + `win_spawn.rs`（显式句柄继承列表，避免 daemon 继承 CLI 管道）；`BB_AUTO_START=0` 关闭；≤3s 轮询 | `tests/autostart_cli.rs`（3 用例） |
| daemon 单实例锁 | ✅ | `crates/bb-daemon/src/lockfile.rs`（fs2 文件锁；自动拉起竞态后到者退出；handover 预算内等待） | lockfile 单测 + `second_daemon_exits_when_instance_lock_held` |
| daemon 参数校验口径 | ✅ | local_ops/transfer 统一"必填参数优先" | daemon 矩阵 158→**164/164** |
| 协作 context 校验（深度） | ✅ 最小面 | `control_context.rs`：sync 记录 context_id，动作按 session/tab/epoch 校验，控制权变化失效 | `context_from_sync_validates_and_invalidates_on_control_change` |
| 升级状态机（安装面） | ✅ | `update_state.rs`：`update-state.json`（stage/result/recovery/skip）、6h 失败冷却、CLI 提示；install 校验新 daemon 就绪（20s）失败自动回滚+重启旧版 | `update_cli` 断言；`daemon_cli::update_check_*` |
| daemon 周期升级检查 | ✅ | `update_check.rs`：30min tick → `update-check.json`；`BB_AUTO_UPDATE=off` 可关；资格满足（detached/可写/无 session/冷却）时下载产物并交给 `bb-cli update install`（CLI 做 sha256/handover/回滚），失败写 failed 触发 6h 冷却；`BB_AUTO_INSTALL=off` 只检查 | `daemon_cli::update_check_writes_cache_and_respects_auto_off`；`select_artifact` 单测 |
| 租约仲裁深度 | ✅ 最小面 | `tab_control.rs`：`claim queue=true` FIFO 等待（60s TTL）、`preempt=true` 显式抢占；release/handoff/lease_expired/detach 自动授予队首；status/view 暴露 waiters；epoch 变化使 context 失效 | `tab_control` 单测（queued/preempt/detach）；daemon 矩阵 164/164 |
| recipe runner 深度 | ✅ | `recipe_cmd.rs`：`expect`→E_EXPECT_FAILED、`when` 参数条件跳过、`onError=stop|continue|retry`（retries≤3）、`--sync`/`policy.sync`：按 `policy.segmentSize`/`--segment-size` 分段，每段 observe + `plan` 预检 + 漂移重试；报告含 skipped/retries/sync/segments | `recipe_cmd` 单测；`recipe_cli` 假 RPC 集成（安全/expect/plan 顺序） |

## 每项完成定义（DoD）

1. 代码 + 单测/集成测试；
2. 真实运行证据（测试输出、日志、报告 JSON）；
3. 文档更新（本文件状态 + 对应 RUNBOOK/验收页）；
4. `node tools/migration/verify-all.mjs` 保持 PASS；
5. 不触碰红线（默认发布路径/CI/商店/tag/扩展语言）。
