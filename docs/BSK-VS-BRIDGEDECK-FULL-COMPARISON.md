# BSK 0.6.0 与 BridgeDeck 完整差异对照

> 更新：2026-12-02。对比基准：BSK 0.6.0 vs BridgeDeck（Node 产品链 + Rust 迁移链，以 Rust 链为主）。
> 证据：`docs/BSK-0.6.0-FULL-PARITY-AUDIT.md`（29 项）、`docs/PERF-CONCURRENCY-ANALYSIS.md`、
> `docs/SOAK-72H-STATUS.md`、`docs/MCP-PARAM-PARITY.md`、`docs/comparison/`、`reports/`。

## 一、总览

| 维度 | BSK 0.6.0 | BridgeDeck | 判定 |
|---|---|---|---|
| 交付形态 | 单 exe 26.26MB（CLI/daemon/MCP/更新器一体） | 4 二进制 4.02MB（另扩展） | 各有取舍 |
| CLI 命令面 | 56 个顶层命令 | 133 命令全实现，矩阵 133/133 | 覆盖更全 |
| daemon 方法面 | 165 wire 方法 | 164/164 对齐（矩阵 100%） | ✅ |
| MCP 工具 | 11 个官方工具 | 100 个（Node/Rust 逐字一致） | 超集 |
| MCP 参数面 | 384 参数 | 工具级 missing 0、参数 gap 0；100 个策略字段刻意不抄 | ✅ |
| 冷启动 p50 | 23.44ms | 11.06ms（0.472×，目标 ≤0.5×） | 更快 |
| 真实任务（27 项） | 16/27（167.3s） | 26/27（161.4s）；BSK 独有通过 0 | 明显更强 |
| 生命周期 17 步 | 16/16 | Node 17/17；Rust 18/18 | 持平/略优 |
| 长稳证据 | — | 90 分钟 / 6,504,133 请求 / 0 失败 | 更实 |
| 72h soak | — | 本机被安全软件杀 daemon，未完成 | ❌ 未达成 |

## 二、架构与交付形态

| 项 | BSK | 我们 |
|---|---|---|
| 进程模型 | 单二进制，CLI/daemon/MCP/更新器/技能安装器同文件 | `bb-cli` / `bb-daemon` / `bb-mcp` / `bb-remote` 拆分 |
| CLI→daemon | 同 exe spawn 自身，3s 内 probe | ✅ 自动拉起（≤3s 轮询；Windows 显式句柄列表避免管道继承） |
| 单实例 | 文件锁 + Windows 命名管道首实例 | ✅ 文件锁 + 自动拉起竞态下后到者退出 |
| IPC | 命名管道 / UDS JSON-line | HTTP `/rpc`（行为对齐，传输形态不同） |
| 远程 | 内建 TLS + 配对/限流 | ✅ rustls TLS + 配对令牌 + TOFU 指纹 + 限流；`bb-remote` 已跨平台化（仅 Windows 实测） |
| 协议协商 | daemon.json `protocol_version` / 能力位 | ✅ `protocolVersion:"2.0"` + features；CLI 拒绝非 2.x |
| 升级 | 单文件替换 + handover/回滚 | ✅ 4 文件事务：状态机、sha256+hmac+ed25519、20s handover 校验、失败回滚；daemon 30min 检查与资格判断 |
| 跨平台 | Windows/Linux/macOS | 代码可移植（rustls），Linux/macOS 未实跑 |

## 三、能力面逐项

| 能力 | BSK | 我们 | 状态 |
|---|---|---|---|
| 策略（deadline/outcome/超时取消） | 编译期 MethodSpec 派生 | `policy.rs` 显式表 + 参数派生 | ✅ 基本对齐 |
| 严格策略校验（expect/observation_id/context_id/depends_on） | daemon/扩展强制执行 | 刻意不抄，由 cooperate/context/lease 承担 | 🟡 语义差异（产品决策） |
| 队列 | 84.8KB，策略/公平/诊断 | `session_queue`：串行+FIFO+priority+背压 `E_QUEUE_FULL` | 🟡 核心面已有 |
| in-flight/cancel | ✅ | ✅ | ✅ |
| 会话/租约/scope | scopes 55KB + lease ~115KB | `tab_control` 28.7KB + context 校验 | 🟡 核心仲裁已有，完整 scope 仲裁未复刻 |
| WAL/对账 | 72.2KB，恢复矩阵 | 8KB：append-only + 对账 + compact + 损坏行容错 + 崩溃恢复测试 | 🟡 可用但边界较少 |
| run_log | 36.2KB | 4.6KB：kind/target/revision + 失败记录 + 容量 env | 🟡 简化 |
| probe | 8.6KB | ✅ 扩展/remote/pid/home | ✅ |
| handover | 20s 确认 + 回滚 | ✅ 同类语义（bind 重试/等待/回滚） | ✅ |
| local_auth | 设备代际/轮换事务/吊销/生命周期 | token 轮换 + 配对 create/list/redeem/renew/revoke/prune（持久化、按 token 吊销） | 🟡 简化，无完整设备代际状态机 |
| 审计/限流 | ✅ | audit + 读限流（opt-in） | ✅ |

## 四、CLI / MCP / 扩展 / 行为

| 项 | BSK | 我们 |
|---|---|---|
| CLI 命令 | 56 顶层 | 133；`exec`/`mcp-install`/`update`/`install-skill` 均已实现 |
| MCP 工具 | 11 | 100；`record_await` 用 `record.status` 轮询等价实现 |
| MCP 参数 | 384 参数、严格策略字段 | gap 0；100 个策略字段刻意不抄；`mcp-surface --strict` exit 0 |
| 我方独有工具 | — | 39 个（pdf/video/debug/trace/recipe/plan 等） |
| 扩展 | 自家 TS 扩展 | 0.4.5 JS：Node+JS 222/222；Rust+TS 11/11；Node+TS 历史 78/222（环境阻断未复验） |
| 方法矩阵 | 165 | daemon 164/164、CLI 133/133 |
| 参数校验顺序 | 必填参数优先 | ✅ 已统一 |
| 错误码/恢复建议 | 161 码 | ✅ 对齐 |
| 契约冻结 | — | protocol 5/5、MCP schemaHash 一致、SBOM 一致 |

## 五、性能/包体

| 指标 | BSK 0.6.0 | 我们 | 备注 |
|---|---|---|---|
| 冷启动 p50 | 23.44ms | 11.06ms（0.472×） | 目标 ≤0.5×，达标 |
| 包体 | 26.26MB | 4.02MB | 远优于 20MB 目标 |
| CLI 进程并发 N=32 | 162.5ms | 155.8ms（0.959×） | 受 Windows 进程创建限制；2× 不可达 |
| daemon RPC 并发 N=32 | — | wall 43.6–44.4ms、p50 33–35ms、0 失败 | daemon 非瓶颈 |
| warm status | 旧测约 0.86×（未达 0.5×） | 13.78ms；对 Node 0.151× | 缺当前 BSK warm 数据 |
| MCP 启动/RSS | — | 14.49ms / 7.64MiB（对 Node 0.11×/0.13×） | 优势明显 |

## 六、可靠性与真实任务

| 项 | BSK | 我们 |
|---|---|---|
| 真实任务 27 项 | 16/27，167.3s | 26/27，161.4s；BSK 独有通过 0；共同失败仅 Y4 |
| 生命周期 | 16/16 | Node 17/17；Rust 18/18 |
| 长稳 | — | 90 分钟 / 6,504,133 请求 / 0 失败；句柄 78 稳定、RSS 约 7MiB |
| 72h soak | — | ❌ 本机安全软件杀 daemon（空载 113 秒）；需白名单/干净机器 |
| 崩溃恢复 | WAL 对账 | ✅ pending→kill→重启→ledger 查询→resolve 真实测试 |

## 七、剩余差距与优先级

### 真实差距
1. **单文件交付/升级**：BSK 单 exe 替换；我们 4 文件事务（有备份/回滚，原子性弱于单文件）。
2. **daemon 深度**：完整 scopes/lease 仲裁、队列策略/诊断/公平轮转、WAL 边界案例、local_auth 设备代际事务。
3. **编排策略层**：BSK 的 expect/observation_id/context_id/depends_on 等 100 个策略参数；我们刻意不抄。
4. **recipe v2**：if/loop/human gate/分支；plan 结果参与 ref 解析。我们已有 segment+plan 预检、expect/when/onError/漂移重试。
5. **跨平台验证**：代码可移植，但只有 Windows 实测。
6. **TS 扩展整栈**：Node+TS 历史 78/222，需干净机器复验并补处理器。
7. **IPC**：命名管道/UDS 与 HTTP `/rpc` 的形态差异。
8. **72h soak**：受本机环境阻断。

### 我们领先
- MCP 工具 100 vs 11、参数 gap 0、39 个独有工具。
- 真实任务 26/27 vs 16/27。
- 冷启动 0.472×、包体 4.02MB vs 26.26MB。
- 更新验签更严：sha256 + hmac + ed25519（BSK 仅 sha256）。
- 验证体系：557 Rust 测试、24/24 验收、164/164 + 133/133 矩阵、MCP strict 全绿、发布命名检查。

### 建议优先级
1. daemon 深度：完整 scopes/lease 仲裁、队列策略/诊断。
2. 单文件/多文件交付取舍（可选单 exe 打包变体）。
3. recipe v2（if/loop/human gate、plan 结果利用）。
4. TS 扩展整栈。
5. 72h soak 与跨平台 CI 实测。

## 八、2026-12-02 复核更正（以 `docs/BSK-0.6.0-SURPASS-PLAN.md` §2 为准）

本节记录对本文件前七章若干结论的源码级复核结果；**前文保留历史，不再作为排期依据**。

| 原结论 | 复核结果 | 依据 |
| --- | --- | --- |
| §七「daemon 深度：完整 scopes/lease 仲裁」 | **不成立**：BSK daemon 无租约仲裁；控制权策略在扩展侧，daemon 侧是 scope 路由/sessions/browsers | `.ref/bsk-0.6.0-src/crates` 全树 `arbitration\|LeaseRegistry` 0 命中；我方 `tab_control.rs` 已含优先级/抢占/排队/租约 |
| §七「recipe v2：if/loop/human gate/分支」 | **不成立**：BSK recipe 是线性 segments/steps/interrupts，无 if/loop 语法；真差距是 Rust CLI 落后自家 Node 块引擎 | `bsk-cli/src/cli/recipe/model.rs:10,253-394` |
| §三/§四「100 个策略参数刻意不抄」 | **口径有误**：是 4 个字段名（context_id/observation_id/expect/depends_on）× 32 个工具参数文件的 100 个 (tool,param) 对 | `tools/migration/mcp-surface.mjs` 的 `bskPolicy=100` |
| §六「真实任务 26/27 vs 16/27」 | **标签待修**：证据 JSON 的 display 仍是 "BSK 0.5.0"/"BridgeDeck 0.3.1"；需重跑并写版本+sha256 | `docs/comparison/runs/2026-12-02-bsk-0.6.0/{bsk,bridge}.json` |
| §三 复现命令 `bsk-vs-bridgedeck-tasks.mjs` | **脚本不存在**：真实 runner 是 `tools/compare/run.mjs`，`verify-all` 直接读 JSON | `tools/migration/verify-all.mjs:258` |
| §五 包体 4.02MB | **已过期**：`target/release/` 现测合计 4,913,424 B | `target/release/*` |
| §二 跨平台「代码可移植」 | **无证据**：远端 11 个 workflow 无 `rust-ci`，Linux/macOS 从未实跑 | GitHub Actions 列表（2026-12-02） |

另：`crates/bb-daemon/src/bridge.rs:312` 的 `stop_all` 先删会话记录再读 `tabId`，导致 `detach_session` 永不执行
（租约残留至 TTL），已列入超越规划 §2.2 的 P0 修复。
