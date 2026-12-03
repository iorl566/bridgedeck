# BridgeDeck Rust 化迁移方案（正式版 v1.0）

> ⛔ **【已作废 / VOID】** 本方案已作废（2026-12-03）。方向改为：**不 Rust 化**，继续以 BSK 0.6.0 为参照提升 0.4.5。本文件仅保留作为决策历史，不再作为执行依据。

> 目标：把 BridgeDeck 核心（CLI / daemon / MCP / 协议 / IPC）迁移为原生 Rust，扩展保持 TypeScript；在性能、协议正确性、可靠性、安全、可观测性、发布体验上**全面超过 BSK 0.6.0**，而不是照搬 BSK。
>
> 执行方式：**新开一个对话**，用本文作为启动契约；由 lead 编排多个智能体并行推进。本文件是计划，不在当前对话执行迁移。

---

## 0. 结论先行

- **做**：Rust 化 CLI、daemon、MCP server、协议/错误码、IPC、传输、配置、审计、更新器。
- **不做**：Rust 化浏览器扩展。MV3 content script / DOM / CDP 注入仍用 TypeScript；BSK 也是这个形态。
- **不照搬**：BSK 的单体文件、破坏式 2.0 切换、粗粒度工具取舍、复杂 cancel/queue 语义。我们逐项做差异化。
- **可回退**：每个阶段都有 `BB_CORE=node|rust` 开关、独立二进制、独立端口/Home、双跑影子模式。

---

## 1. 为什么 Rust（以及不为什么）

### 真收益

1. **严格零运行时依赖**：用户不装 Node，原生二进制直接启动。
2. **启动/warm 下限**：exec + IPC，目标冷启动 ≤ BSK 的 50%，warm ≤ BSK 的 50%。
3. **包体**：去掉内置 Node，core 目标 ≤ 20MB（压缩后），显著小于当前 50.4MB。
4. **并发/资源**：tokio + 每会话 actor + RAII，避免 Node 单线程头阻塞。
5. **编译期协议一致性**：schema 生成 Rust enum/struct，穷举 match，错误码不会漂移。
6. **安全/分发**：内存安全、签名、SBOM、可复现构建。

### 不把 Rust 当银弹

- 浏览器扩展仍是 TS，页面/CDP 的复杂度不会消失。
- Rust 学习/编译/交叉编译成本真实存在。
- 如果目标只是 warm 延迟，Rust 小前端即可；全核心 Rust 化是为“零运行时 + 包体 + 长期 daemon 稳定性”。

---

## 2. 目标与非目标

### 目标（必须可度量）

| 维度 | 目标 |
| --- | --- |
| 启动 | 冷启动 p50 ≤ BSK 0.6 实测的 50%；warm p50 ≤ BSK 的 50% |
| 包体 | core 压缩后 ≤ 20MB（不含浏览器扩展） |
| 延迟 | 本地 RPC p99 ≤ 10ms；daemon 空闲内存 ≤ 50MB |
| 并发 | ≥ 2× BSK 0.6 实测的并发会话/RPC 吞吐 |
| 协议 | 100% 通过差分回放；错误码/参数/顺序与 Node 版一致 |
| 可靠性 | 72h soak、10k 会话无泄漏；pass@5 ≥ BSK + 5pp；flaky ≤ 0.5% |
| 安全 | 签名/公证、SBOM、cargo-audit、fuzz、IPC 认证 |
| 分发 | 单二进制安装/升级/回滚；无 Node 依赖 |
| 兼容 | 现有 1.9/2.0 数据与配置可迁移；扩展协议保持 2.0 |

### 非目标

- 不重写浏览器扩展为 Rust。
- 不为了“像 BSK”而复制其内部模块划分。
- 不在迁移期改变用户可见的 CLI 语义（除明确版本化的新能力）。

---

## 3. 目标架构

```text
bridge (Rust, tiny CLI)
  ├─ bb-cli        参数/输出/错误映射
  ├─ bb-client     IPC/HTTP/WS 客户端
  └─ bb-schema     生成代码

bb-daemon (Rust)
  ├─ bb-ipc        UDS/named pipe/WS
  ├─ bb-core       session/lease/queue/ledger
  ├─ bb-browser    扩展协议/CDP 消息路由
  ├─ bb-transfer   文件传输/下载暂存
  ├─ bb-audit      审计 JSONL
  ├─ bb-security   token/pairing/签名校验
  └─ bb-update     自更新

bb-mcp (Rust, stdio)
  └─ 复用 bb-client/bb-schema

extension/ (TypeScript, 不变)
```

### 关键设计

- **协议单一源**：JSON Schema + method catalog 放在 `protocol/`，生成 Rust、TS、Python、文档。
- **daemon 每会话 actor**：命令串行、跨会话并行；取消用 CancellationToken + RAII guard。
- **无全局锁**：审计/传输/ledger 各自 writer task，bounded channel，背压可见。
- **IPC**：Windows named pipe + Unix domain socket；远程用 WSS；本地零拷贝/小 JSON。
- **错误模型**：Rust enum `ErrorCode` + 结构化 data；CLI/MCP 双 hint。
- **配置**：TOML/JSON + 环境变量；迁移 Node 的 `daemon.json`/`sessions.json`。
- **扩展协议**：保持 2.0，扩展仍是权威页面执行器；daemon 只做路由/状态。

---

## 4. 分阶段迁移（可回退）

每个阶段独立分支/PR，合并前必须通过门禁；任何阶段失败可切回上一版。

### Phase 0：基线与契约冻结（1–2 周）

- 采集 BSK 0.6 与 BridgeDeck 0.4.5 的基线：启动、warm、包体、内存、并发、E2E、flaky。
- 冻结 `protocol/` schema 与 172 方法/95 工具映射。
- 建 Rust workspace 骨架、CI（cargo fmt/clippy/test/audit）、交叉编译缓存。
- 产出：基线报告、协议契约、迁移风险清单。

**回退**：纯新增目录，不影响现有发布。

### Phase 1：Rust CLI 前端（2–3 周）

- `bridge-rs` 只做：参数解析、读 daemon.json、IPC/HTTP、输出/错误映射。
- 与 Node CLI 共用协议；`BB_CORE=node|rust` 选择二进制。
- 目标：CLI 冷/warm 达标，行为差分 100%。

**回退**：发布包 bin 指回 Node；`bridge-rs` 仅实验。

### Phase 2：Rust MCP server（2 周）

- `bb-mcp` 复用 `bb-client`，实现 95 工具/参数/审批/分页。
- 与 Node MCP 做逐工具差分（schema、错误、hints、审批分级）。
- 目标：MCP 启动、工具调用延迟、内存全面优于 Node/BSK。

**回退**：`BB_MCP_BIN=node|rust`。

### Phase 3：Rust daemon 影子模式（4–6 周）

- 实现核心会话/lease/queue/ledger/extension 路由/transfer/audit。
- 与 Node daemon 双跑：同一输入回放，比较 normalized 输出/事件/审计。
- 仅内部/CI 使用，不接真实用户；独立 `BB_HOME_RS`/端口。

**回退**：停用 Rust daemon，数据目录独立。

### Phase 4：Canary（4 周）

- 小比例用户/内部 dogfood 用 Rust daemon；Node 作为 fallback。
- 指标：错误率、延迟、泄漏、扩展兼容、数据迁移。
- 自动回滚：错误率/延迟阈值触发切回 Node。

**回退**：`BB_CORE=node` 一键切回，配置/数据双向兼容。

### Phase 5：GA 与 Node 退场（2–3 周）

- Rust 默认；Node 保留一个版本作为 fallback。
- 打包/签名/公证/自动更新；删除内置 Node。
- 完成迁移文档、升级路径、回滚手册。

**回退**：保留 Node 发行物与旧数据恢复工具至少一个 LTS 周期。

---

## 5. 质量与“超过 BSK”的验证

### 差分测试

- Node 0.4.5 与 Rust 同输入回放：RPC 响应、事件顺序、错误码、审计、ledger。
- 归一化时间戳/pid/端口；差异必须显式 allowlist。

### 性能门禁

- CI 每次跑：cold/warm p50/p95、RPC p99、内存、包体、扩展注入成本。
- 回归超过 5% 阻断合并。

### 可靠性

- 72h soak：随机命令、取消、断连、重连、会话崩溃、daemon kill -9。
- 10k 会话/租约/传输；检查 fd/线程/内存/临时文件。
- pass@k 与 flaky 统计，nightly 多轮；目标超过 BSK 0.6 报告值。

### 安全

- cargo-audit/deny、SBOM、可复现构建、签名/公证。
- IPC 认证、pairing、TLS 测试、fuzz schema/parser。
- 依赖最小化；禁止隐式网络。

### 功能“超过”清单

- MCP 参数面是 BSK 0.6 的超集（含 read context、extract sidecar、sync waits/filters、compact 工具面）。
- 错误模型：保留 `E_*` 兼容 + compat 形状，不强制破坏。
- 可观测性：结构化 trace/metrics/audit 比 BSK 更细。
- 升级：1.9/2.0 数据迁移、回滚；不学 BSK 直接切断旧版。
- 扩展：bootstrap 零税 + 按需注入；Shadow DOM/iframe 回归。
- 文档/安装：中英、单二进制、无 Node、签名校验。

---

## 6. 明确不照搬 BSK 的问题

| BSK 风险 | 我们的做法 |
| --- | --- |
| 大文件/大模块后期拆分 | 一开始按 crate/actor 边界，单文件上限 + review |
| 2.0 破坏式升级 | 保留 1.9 兼容窗口与迁移器，再收口 |
| 粗粒度工具牺牲细粒度 | `compact` 默认 + `granular`/toolbox 保留 |
| 复杂 cancel/queue 语义 | 明确状态机 + 单测矩阵，不做隐式重试 |
| 过度依赖编译期宏 | schema 生成 + 运行时校验双保险 |
| Rust 重写拖慢交付 | 每阶段可回退、默认 Node 直到 canary 通过 |

---

## 7. 多智能体执行编排

### 角色

| 角色 | 职责 | 写入范围 |
| --- | --- | --- |
| lead/architect | 契约、拆分、集成、合并门禁 | `protocol/`, `docs/` |
| protocol-agent | schema/codegen/差分 | `protocol/`, `bb-schema/` |
| daemon-agent | 会话/lease/queue/ledger | `crates/bb-daemon/` |
| cli-agent | CLI/输出/错误 | `crates/bb-cli/` |
| mcp-agent | MCP 工具/审批 | `crates/bb-mcp/` |
| browser-agent | 扩展协议/注入/兼容 | `extension/`（谨慎） |
| test-agent | 差分/soak/pass@k/性能 | `tests/`, `tools/` |
| security-agent | 审计/SBOM/签名/fuzz | `ci/`, `release/` |

### 规则

- 一个文件同一时间只有一个 writer；跨 crate 改动走契约 PR。
- 每个 agent 独立 worktree/分支；lead 只通过 merge queue 合并。
- 每个 PR 两个 review：领域 + 集成；CI 差分/性能门禁必须绿。
- 失败自动回退：不合并、不切换默认二进制。

### Workflow 脚本建议（新对话使用）

- Phase 0：并行采集基线（Node/BSK/扩展）。
- Phase 1：CLI/协议/MCP/测试四路并行，lead 集成。
- Phase 3：daemon 按子系统 fan-out（session/lease/queue/transfer/audit），每路自带差分夹具。
- 每日 gate：性能/差分/soak 报告；未达标不进入下一阶段。

---

## 8. 决策门禁

| Gate | 条件 | 不通过 |
| --- | --- | --- |
| G0 | 基线/契约/CI 就绪 | 不写代码 |
| G1 | CLI 差分 100%，冷/warm 达标 | 保留 Node bin |
| G2 | MCP 95 工具差分 100% | 保留 Node MCP |
| G3 | daemon 影子 72h 无差异/泄漏 | 不 canary |
| G4 | canary 错误率/延迟/回滚演练通过 | 回退 Node |
| G5 | 签名/包体/文档/GA 清单完成 | 不 GA |

---

## 9. 风险与缓解

| 风险 | 缓解 |
| --- | --- |
| Rust 团队不足 | 先 CLI/MCP，daemon 分阶段；外部 review |
| 行为漂移 | 差分回放 + 冻结契约 + 每 PR 对比 |
| 扩展协议变化 | 扩展 2.0 冻结；daemon 只做路由 |
| 数据迁移损坏 | 双写/备份/回滚演练；只读影子 |
| 包体/启动不达标 | Phase 1 先验证；不达标停止 daemon 重写 |
| 过度设计 | 每 crate 单职责、文件上限、性能门禁 |
| 发布风险 | canary + 一键 `BB_CORE=node` |

---

## 10. 新对话启动提示（复制到新会话）

```text
在 D:\浏览器桥 执行 BridgeDeck Rust 化迁移，计划见 docs/RUST-MIGRATION-PLAN.md。

要求：
- 先读计划与 docs/BSK-0.6-ALIGNMENT.md、docs/REAL-SITE-REGRESSION.md、docs/PERFORMANCE-0.4.5.md。
- 用 workflow/多智能体编排：lead + protocol/daemon/cli/mcp/browser/test/security 分工；一个文件一个 writer；每阶段可回退。
- 目标是全面超过 BSK 0.6.0（启动、包体、RPC、并发、可靠性、安全、MCP 参数面、文档/发布），但不照搬 BSK 的问题。
- 从 Phase 0 开始：基线、契约冻结、Rust workspace/CI；不要直接改默认发布路径。
- 每个 Gate 必须给证据（命令/报告/对比），未达标停在当前阶段。
- 不自动打 tag、不发布商店、不改扩展为 Rust。
- 先输出 Phase 0 计划与任务拆分，再开始执行。
```

---

## 11. 第一批任务（新对话可直接开工）

1. 采集 Node 0.4.5 与 BSK 0.6 的 cold/warm/包体/内存/并发基线。
2. 冻结 `protocol/` JSON Schema + 172 方法/95 工具映射。
3. 建 Rust workspace 与 CI（fmt/clippy/test/audit/cross）。
4. 实现 `bb-schema` 生成器（Rust/TS/Python/文档）。
5. 实现 `bb-client` + `bridge-rs` 最小 CLI，跑通 status/read/click。
6. 差分回放工具：Node vs Rust 同输入。
7. 性能门禁脚本与 CI job。
8. Phase 0 报告 + G0 评审。
