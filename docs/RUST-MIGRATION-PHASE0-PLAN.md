# Phase 0 执行计划与任务拆分（Rust 化迁移）

> 上游契约：`docs/RUST-MIGRATION-PLAN.md`（v1.0 正式版）。
> 本文件是 Phase 0（基线与契约冻结）的执行计划，由 lead 编写；执行中只做**新增**，不改默认发布路径、不打 tag、不发商店、不把扩展改为 Rust。

---

## 0. 本文件的作用

1. 用**实测事实**校正上游计划里已经漂移的数字（方法数、工具数、协议版本、错误码数、工具链状态）。
2. 冻结 Phase 0 的目录布局与**文件所有权矩阵**（一个文件同一时间只有一个 writer）。
3. 把 Phase 0 拆成可并行、可验收、可回退的工作包（WP），每包给 owner、产出、证据命令。
4. 定义 Gate **G0** 的可执行判定，未达标停在 Phase 0。

---

## 1. 现状核验（本机实测，2026-12-01）

### 1.1 与文档不一致的地方（必须先对齐，否则契约冻结无意义）

| 项 | 文档声称 | 实测 | 影响 |
| --- | --- | --- | --- |
| 协议方法数 | `172`（RUST-MIGRATION-PLAN §Phase 0、§11） | **165**（`METHOD_COUNT` = `METHOD_NAMES.length` = `CATALOG_BY_METHOD` 键数 = 165） | 契约冻结口径必须以 165 为准；`172` 疑为含 alias/legacy 的旧口径 |
| 协议 wire 版本 | `1.9`（BSK-0.6-ALIGNMENT §协议 2.0："当前 wire version 为 1.9"） | **2.0**（`PROTOCOL_CURRENT` = `MIN_COMPATIBLE_PROTOCOL` = `"2.0"`） | BSK-0.6-ALIGNMENT 的"未 bump"结论已过期；兼容矩阵要重算 |
| MCP 工具数 | `95` | **95** ✅（`TOOL_METHODS` 95 键，大小写/别名均无重复） | 一致，可直接冻结 |
| 错误码数 | Rust crate README：`158 码 + 48 条恢复建议` | **161 码 / 27 alias / 51 条恢复建议**（`ERROR_CODE_LIST` 161，`ERROR_CODE_ALIASES` 27，`ERROR_RECOVERY` 51） | `crates/bridge-cli/src/generated/error_codes.rs` 为旧快照，需重新生成 |
| feature floor 数 | Rust crate README：`9 floors` | **15**（`FEATURE_NAMES` = `FEATURE_FLOORS` = 15，其中 6 个为 0.5.0 兼容对齐门） | README 计数过期 |
| 扩展静态注入 | 仅 `content/bootstrap.js`，约几百字节 | **1 个文件 / 392 字节** ✅ | MV3 注入面零税已达成，Phase 0 只需登记为基线 |

> 说明：`172`、`158`、`1.9` 三个数字在文档里同时出现，说明**文档比代码滞后**。Phase 0 的契约冻结要一次性收口，并加漂移门禁（`--check` 失败即阻断），不允许再靠人肉记数。

### 1.2 代码与测试规模（BridgeDeck 0.4.5）

| 维度 | 实测 |
| --- | --- |
| 版本 | `package.json` = 0.4.5 |
| 单元测试文件 | 641（`tests/unit/*.test.mjs`） |
| `lib/` 模块 | 94 |
| `daemon/` 模块 | 50 |
| `cli/commands/` | 37 |
| `tools/` 脚本 | 62 |
| owner 分布 | local 39 / session 109 / instance 17（合计 165） |
| 幂等方法 | 99 / 165 |
| 特性门 | 15 个 feature（`FEATURE_NAMES`） |

### 1.3 BSK 0.6.0 参考物（本地可得性）

| 参考物 | 路径 | 状态 |
| --- | --- | --- |
| 0.6.0 源码快照 | `.ref/bsk-0.6.0-src/`（由 `.ref/repo-0.6.0.tgz` 解出，1444 项） | ✅ 可用（`workspace.version = 0.6.0`，`edition 2024`，`rust-version 1.89.0`） |
| 0.6.0 可执行文件 | — | ❌ 本地没有；GitHub 下载被墙（`raw.githubusercontent.com` 超时） |
| 0.5.0 可执行文件 | `ref/bsk-0.5.0-bin/bsk.exe` | ✅ 可用于"上一版"对照 |
| 0.4.2 可执行文件 | `.ref/cli/bsk.exe`（`bsk 0.4.2`） | ✅ 可用于趋势对照 |
| 0.6.0 JSON Schema | `.ref/bsk-0.6.0-src/crates/bsk-protocol/schema/` | ✅ 实测 173 个 schema 文件，含 55 个 `tool_*_params.json`、54 个 `tool_*_result.json` |

**BSK 0.6.0 静态事实（用于差异化论证，不用于行为差分）**

| 维度 | BSK 0.6.0 |
| --- | --- |
| Rust 文件数 | 222 |
| Rust 代码行数 | 119,182（非空行）／126,344（物理行） |
| 单文件最大 | `crates/bsk-cli/src/cli/mcp/tools.rs` = **208,371 字节**（单文件 MCP 工具面） |
| 第二大 | `tests/integration/wave3a_lifecycle_envelope_and_cache.rs` = 145,424 字节 |
| `method.rs` | 92,416 字节 |
| wire 方法数 | 77（其中 `tool.*` 53 个），工具参数 schema 55 个 |
| 自己的 MCP 工具面 | **11 个 action 工具**（`BASE_TOOL_NAMES`）+ 1 个 recipe 工具 |
| 协议常量 | `PROTOCOL_VERSION = "2.0"`、`MIN_COMPATIBLE_PROTOCOL = "2.0"`（**破坏式**，与上游计划 §6 的批评一致） |
| 默认端口 | 52800 |
| 清单密码学签名 | **无**（Rust 源码 `ed25519`/`signature` 0 命中，只有 sha256 校验） |

> 结论：上游计划 §6 说的"大文件/大模块后期拆分"在 0.6.0 里**依然成立**（208KB 单文件）。我们的 crate 边界一开始就要落地，这是可验证的差异化点。

### 1.4 本机工具链现状（关键阻塞）

| 工具 | 状态 |
| --- | --- |
| `git` | PATH 上**没有**；实测可用 `D:\tools\PortableGit\cmd\git.exe`（仓库在 `main`，工作树干净，HEAD `37a4f64`） |
| `node` | `C:\Users\CFT\AppData\Local\BridgeDeck\bin\node.exe`，v24.22.3 ✅ |
| `cargo` / `rustc` / `rustup` | **全部缺失**；`C:\Users\CFT\.cargo` 不存在 |
| C 链接器（`link.exe`/`gcc`） | **全部缺失** |
| 网络 | `static.rust-lang.org`、`index.crates.io`、`static.crates.io` 可达（约 900 KB/s）；`raw.githubusercontent.com` 超时 |
| 既有 Rust 代码 | `crates/bridge-cli/`（std-only，30 个受版本控制文件，~500KB 源码，含 `target/` 构建残留） |

处置：工具链装到**仓库内** `.toolchains/`（`RUSTUP_HOME`/`CARGO_HOME`），不污染用户 profile，且可整目录删除回退。
原因：向 `C:\Users\CFT\.cargo` 安装被拒（`os error 5`），profile 目录写入受策略拦截。

> 这一条是 Phase 0 的**真实阻塞**：没有 `cargo` 就无法产出 `cargo fmt/clippy/test` 证据。装在仓库内不改变交付物，也不影响发布路径。

---

## 2. Phase 0 目标与非目标

### 目标

| # | 目标 | 验收物 |
| --- | --- | --- |
| G0-1 | 基线可复现 | `tools/migration/baseline.mjs` + `reports/phase0/baseline.json` |
| G0-2 | 契约冻结 | `protocol/`（methods/tools/errors/features + hash manifest）+ `--check` 漂移门禁 |
| G0-3 | Rust workspace 可编译 | 根 `Cargo.toml` + `crates/bb-*` 骨架，`cargo check` / `cargo test` 通过 |
| G0-4 | CI 门禁在位 | `.github/workflows/rust-ci.yml`（fmt/clippy/test/deny/audit） |
| G0-5 | 差异化有证据 | BSK 0.6.0 静态对比 + 我们的指标口径表 |
| G0-6 | 风险与回退成文 | 本文件 §6/§7 + `docs/PHASE0-REPORT.md` |

### 非目标（Phase 0 明确不做）

- 不改 `package.json` 的 `bin`、不改 `tools/package-portable.mjs`、不动 `dist/` 发布路径。
- 不实现 CLI/MCP/daemon 业务逻辑（那是 Phase 1–3）。
- 不改 `extension/`（扩展保持 TypeScript；Phase 0 只登记基线）。
- 不删除 `crates/bridge-cli`（保留为 Phase 1 复用评估的输入）。
- 不 bump 版本号、不打 tag、不发商店。

---

## 3. 冻结的目录布局与所有权矩阵

Phase 0 只**新增**下列路径：

```text
protocol/                      # 契约单一源（冻结产物，机器可读）
  manifest.json                # 版本 + 计数 + 各文件 sha256
  methods.json                 # 165 方法：name/owner/effect/feature/idempotent/state
  tools.json                   # 95 MCP 工具：name→method/参数/审批级
  errors.json                  # 161 码 + 27 alias + 恢复建议
  features.json                # 15 feature + floor
  README.md                    # 冻结口径、再生成命令、漂移策略
  bsk0.6/                      # BSK 0.6.0 参考快照（派生数据，不落地其源码）
    meta.json                  #   协议常量/端口/工具面计数
    catalog.json               #   方法/工具清单（用于超集比对）

crates/                        # Rust workspace（Phase 0 只骨架）
  bb-schema/ bb-client/ bb-ipc/ bb-core/ bb-browser/
  bb-transfer/ bb-audit/ bb-security/ bb-update/ bb-cli/ bb-mcp/ bb-daemon/

tools/migration/               # 迁移期工具（不计入发布物）
  baseline.mjs                 #   基线与对比采集
  bsk-extract.mjs             #   BSK 0.6.0 静态事实提取
  mcp-surface.mjs             #   MCP 工具面冻结校验
  extension-baseline.mjs      #   扩展注入面基线

ci/rust/                       # Rust CI 辅助脚本（本地/CI 同源）
reports/phase0/                # 证据产物（JSON + 摘要）
```

### 所有权矩阵（一个文件一个 writer）

| Writer | 独占写入范围 | 禁止写入 |
| --- | --- | --- |
| **lead** | `docs/RUST-MIGRATION-PHASE0-PLAN.md`、`docs/PHASE0-REPORT.md`、`.gitignore` | 其余全部 |
| protocol-agent | `protocol/`（除 `protocol/bsk0.6/`）、`tools/protocol-freeze.mjs` | `crates/`、`ci/` |
| daemon-agent | `protocol/bsk0.6/`、`tools/migration/bsk-extract.mjs` | `protocol/*.json` 顶层 |
| cli-agent | `Cargo.toml`、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`.cargo/config.toml`、`crates/bb-*/**` | `ci/`、`protocol/` |
| mcp-agent | `tools/migration/mcp-surface.mjs`、`docs/analysis/MCP-SURFACE.md` | `mcp/*.mjs`（运行时代码 Phase 2 才动） |
| browser-agent | `tools/migration/extension-baseline.mjs`、`docs/analysis/EXTENSION-BASELINE.md` | `extension/**` |
| test-agent | `tools/migration/baseline.mjs`、`reports/phase0/**` | `tests/**`（Phase 0 只读） |
| security-agent | `deny.toml`、`.github/workflows/rust-ci.yml`、`ci/rust/**`、`docs/analysis/SECURITY-BASELINE.md` | `Cargo.toml`（依赖清单走 cli-agent） |

跨范围改动 = 先改本文件的矩阵，再动文件。`crates/bridge-cli/**` 在 Phase 0 对所有人**只读**。

---

## 4. 任务拆分（WP）

> 每个 WP 的"证据"必须是**跑出来的命令 + 输出片段**，不接受"已实现"式自述。

### WP0.1 基线与对比采集（owner: test-agent）
- 产出：`tools/migration/baseline.mjs`、`reports/phase0/baseline.json`、`reports/phase0/baseline.md`
- 采集项：CLI 冷启动 p50/p95（n≥15）、`status --json` warm p50/p95、纯 CLI 无 daemon 场景、daemon RSS、包体（`--no-node` 与内置 Node 两种口径）、单测通过数/耗时、E2E 通过数、重复跑 flaky 率（n=3）
- 对照：`bsk 0.5.0` 二进制（本地可得）同口径 cold/warm；`bsk 0.6.0` 只做静态事实
- 证据：`node tools/migration/baseline.mjs --json` 的原始输出入库到 `reports/phase0/`
- 回退：纯新增文件，删目录即回退

### WP0.2 契约冻结（owner: protocol-agent）
- 产出：`protocol/{manifest,methods,tools,errors,features}.json`、`protocol/README.md`、`tools/protocol-freeze.mjs`
- 单一源：从 `lib/method-catalog.mjs`、`mcp/tool-methods.mjs`、`lib/error-codes.mjs` **生成**，禁止手写
- 门禁：`node tools/protocol-freeze.mjs --check`（漂移 exit 1）
- 必须解决的漂移：165 vs 172 口径、`PROTOCOL_CURRENT=2.0` 与文档 1.9 的冲突写进 `manifest.json` 的 `documentedDrift` 字段
- 回退：`protocol/` 为新增目录，`--check` 不接入 CI 即可完全旁路

### WP0.3 Rust workspace 骨架（owner: cli-agent）
- 产出：根 `Cargo.toml`（workspace，resolver=2）、`rust-toolchain.toml`、`rustfmt.toml`、`clippy.toml`、`.cargo/config.toml`、`crates/bb-*/{Cargo.toml,src/lib.rs}`
- 约束：每个 crate 单职责，`src/` 单文件上限 400 行（Phase 0 骨架应远低于此）；依赖最小化，Phase 0 只允许 `serde`/`serde_json`/`thiserror`
- **明确排除** `crates/bridge-cli`（保持独立、只读；Phase 1 再决定合并方式，避免动 500KB 既有代码）
- 证据：`cargo check --workspace`、`cargo test --workspace`、`cargo fmt --check`、`cargo clippy -- -D warnings` 的实际输出
- 回退：删除根 `Cargo.toml` + `crates/bb-*` 即回到现状

### WP0.4 BSK 0.6.0 参考提取（owner: daemon-agent）
- 产出：`protocol/bsk0.6/{meta,catalog}.json`、`tools/migration/bsk-extract.mjs`
- 输入：`.ref/bsk-0.6.0-src/`（只读）
- 产出内容：协议常量、方法清单、工具面清单（55 个 `tool_*_params.json` 对应）、模块规模（文件数/LOC/最大文件）
- **红线**：只提取事实数据，不复制 BSK 源码进仓库；`protocol/bsk0.6/` 只放派生 JSON
- 证据：`node tools/migration/bsk-extract.mjs --json` 输出
- 回退：删 `protocol/bsk0.6/` 即回退

### WP0.5 MCP 工具面冻结（owner: mcp-agent）
- 产出：`tools/migration/mcp-surface.mjs`、`docs/analysis/MCP-SURFACE.md`
- 内容：95 工具的 name→method→参数 schema 摘要、审批分级、与 BSK 0.6.0 的 55 个参数 schema 做**超集比对**
- 证据：脚本输出 `ours=95 / bsk=55 / missing_in_ours=[] / extra_in_ours=[...]`
- 回退：纯新增

### WP0.6 扩展注入面基线（owner: browser-agent）
- 产出：`tools/migration/extension-baseline.mjs`、`docs/analysis/EXTENSION-BASELINE.md`
- 内容：静态 content scripts 字节数（392B / 1 文件）、`manifest_version`、按需注入模块清单、与 BSK 0.6.0 "按需 `chrome.scripting`" 的差距
- **红线**：不修改 `extension/**`；`REAL-SITE-REGRESSION.md` 里的 TODO 项只登记不改
- 证据：脚本输出 + manifest 解析结果
- 回退：纯新增

### WP0.7 CI 与安全基线（owner: security-agent）
- 产出：`.github/workflows/rust-ci.yml`、`ci/rust/*`、`deny.toml`、`docs/analysis/SECURITY-BASELINE.md`
- CI 内容：`fmt --check` / `clippy -D warnings` / `test` / `cargo-deny`（license+advisories）/ `cargo-audit` / 交叉编译矩阵占位
- 本地等价：`ci/rust/local-gate.ps1`（无 cargo 时打印 `SKIP` 并给原因，不假装通过）
- 证据：YAML 解析通过 + 本地 gate 脚本实际运行输出
- 回退：删 workflow 即回退（不触碰既有 `ci.yml`）

### WP0.8 指标口径表（owner: lead）
- 产出：`docs/PHASE0-REPORT.md` 中的"超过 BSK"指标表：每项给目标值、测量方法、当前值、判定
- 覆盖：启动、包体、RPC p99、内存、并发、可靠性、安全、MCP 参数面、文档/发布

### WP0.9 G0 评审（owner: lead）
- 汇总全部证据，逐条判定；任一硬项未过则 Phase 0 不关闭

---

## 5. Gate G0 判定（可执行证据）

| # | 条件 | 证据命令 | 硬/软 |
| --- | --- | --- | --- |
| G0-1 | 基线报告可用 | `node tools/migration/baseline.mjs --json` | 硬 |
| G0-2 | 契约无漂移 | `node tools/protocol-freeze.mjs --check` | 硬 |
| G0-3 | workspace 能编译 | `cargo check --workspace` | 硬 |
| G0-4 | fmt/clippy/test 绿 | `cargo fmt --check`、`cargo clippy --workspace -- -D warnings`、`cargo test --workspace` | 硬 |
| G0-5 | CI 就位 | `.github/workflows/rust-ci.yml` 存在且可被解析；`ci/rust/local-gate.ps1` 有真实输出 | 硬 |
| G0-6 | BSK 0.6.0 对比有据 | `node tools/migration/bsk-extract.mjs --json` | 软 |
| G0-7 | 无发布路径改动 | `git diff --name-only` 不含 `package.json`/`tools/package-portable.mjs`/`extension/**`/`dist/**` | 硬 |
| G0-8 | 风险与回退成文 | 本文件 §6/§7 | 软 |

**未达标处理**：停在 Phase 0，把未达项写进 `docs/PHASE0-REPORT.md` 的 Blockers，不进入 Phase 1。
**G0-3/G0-4 的特殊说明**：若工具链在本机装不上，G0-3/4 记为 BLOCKED（附错误原文），G0-1/2/5/6/7 仍必须绿——**不允许用"没工具链"掩盖契约或基线缺失**。

---

## 6. 回退策略

| 层级 | 回退动作 | 影响面 |
| --- | --- | --- |
| 单个 WP | 删除该 WP 新增目录/文件 | 零（全部是新增路径） |
| 契约冻结 | 不把 `--check` 接入 CI | 零 |
| Rust workspace | 删除根 `Cargo.toml` + `crates/bb-*` | 零（`crates/bridge-cli` 不受影响） |
| 工具链 | 删除 `.toolchains/` | 零（仓库内，无 profile 污染） |
| 整体 | `git checkout -- . && git clean -fd`（仅清理未跟踪新增路径） | 回到 HEAD `37a4f64` |

Phase 0 全程不改默认发布路径，因此**发布回退 = 不发布**，无需额外动作。

---

## 7. 风险清单

| # | 风险 | 概率 | 影响 | 缓解 |
| --- | --- | --- | --- | --- |
| R1 | 本机无 `cargo`/链接器，Rust 证据无法产出 | 高 | G0-3/4 BLOCKED | 工具链装仓库内 `.toolchains/`；同时把 CI 作为权威编译环境；本地缺失如实登记 |
| R2 | Windows 无 MSVC/MinGW 链接器 | 高 | 链接失败 | 用 `x86_64-pc-windows-gnu` + Rust 自带 `rust-lld`；失败则改 `cargo check`（不链接）为 Phase 0 通过线 |
| R3 | 文档数字漂移（172/158/1.9）扩散到新契约 | 中 | 契约错 | WP0.2 的 `documentedDrift` 字段 + `--check` 门禁 |
| R4 | BSK 0.6.0 无本地可执行文件，行为差分无法在 Phase 0 做 | 高 | 基线不完整 | Phase 0 只做静态事实；行为差分推到 Phase 1（届时用 0.6.0 源码本地构建或 CI 下载） |
| R5 | 违反 MIT 许可把 BSK 源码搬进仓库 | 低 | 合规 | `protocol/bsk0.6/` 只放派生 JSON；`.ref/` 已在 `.gitignore` |
| R6 | 契约冻结把生成逻辑写进运行时 | 中 | 耦合 | 生成器只读单一源，单向依赖（`method-catalog → protocol/`），不得反向 import |
| R7 | 多 agent 并发写同一文件 | 中 | 冲突 | §3 所有权矩阵 + 每个 WP 独占目录 |
| R8 | 网络受限导致 crates.io 依赖拉不下来 | 中 | 编译失败 | 依赖最小化（Phase 0 只要 serde/thiserror）；先验证 `cargo fetch` 再扩依赖 |
| R9 | `crates/bridge-cli` 与 workspace 冲突（自带 `Cargo.lock`/`target/`） | 中 | 构建污染 | Phase 0 明确排除该目录；Phase 1 再决定处置 |

---

## 8. 执行顺序

```text
Wave A（并行，无依赖）
  ├─ WP0.4 BSK 参考提取 (daemon)   ─┐
  ├─ WP0.6 扩展基线 (browser)      ─┤ 都是只读分析 + 新增 JSON
  ├─ WP0.1 基线采集 (test)         ─┤
  ├─ WP0.5 MCP 工具面 (mcp)        ─┘
  ├─ WP0.2 契约冻结 (protocol)      ← 依赖 lib/ 只读，可与上并行
  └─ WP0.3 workspace 骨架 (cli)     ← 依赖工具链就绪

Wave B（Wave A 产出后）
  ├─ WP0.7 CI/安全基线 (security)   ← 需要 workspace 的 crate 名
  └─ WP0.8/0.9 指标表 + G0 评审 (lead)
```

---

## 9. 红线（本阶段不可触碰）

1. 不改 `package.json` 的 `bin`/`scripts`，不改 `tools/package-portable.mjs`，不动 `dist/`。
2. 不打 tag、不发商店、不改扩展为 Rust、不改 `extension/**`。
3. 不删除/不重构 `crates/bridge-cli`、`lib/**`、`daemon/**`、`mcp/**`。
4. 不把 BSK 0.6.0 源码复制进仓库。
5. 不为了让门禁变绿而放宽门禁；未达标就停在 Phase 0 并写 Blockers。
