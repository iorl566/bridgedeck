# 安全基线（Rust 迁移 Phase 0，WP0.7）

> 归属：security-agent 独占写入（`docs/RUST-MIGRATION-PHASE0-PLAN.md` §3 所有权矩阵）。
> 上游要求：`docs/RUST-MIGRATION-PLAN.md` §安全（cargo-audit/deny、SBOM、可复现构建、签名/公证、IPC 认证、fuzz）、§Phase 5（GA 与 Node 退场：打包/签名/公证/自动更新）。
> 实测日期：2026-12-01；工具链：cargo 1.100.1 / rustc 1.100.1 / `stable-x86_64-pc-windows-gnu`（仓库内 `.toolchains/`）。
> 证据口径：本文每条结论都对应一个可执行命令或仓库文件位置；标 **SKIP / BLOCKED** 的项一律不算通过。

---

## 0. 结论摘要（先看这一节）

Phase 0 本次落地的安全门禁（全部为新增文件，删目录即回退）：

| 产出 | 作用 | 状态 |
| --- | --- | --- |
| `deny.toml` | licenses 白名单 / advisories / bans（通配与重复版本）/ sources | 已落地，TOML 解析通过 |
| `.github/workflows/rust-ci.yml` | 5 个 job：fmt / clippy / test / deny / audit；fmt·clippy·test 三平台矩阵 | 已落地，结构核对通过；**未在真实 GitHub Actions 上跑过** |
| `ci/rust/local-gate.ps1` | 本地等价门禁；缺工具链打印 `SKIP`、失败打印 `FAIL` + 原文 | 已落地，本机实测三条路径（默认 / `-SkipTest` / 无 cargo） |
| `ci/rust/README.md` | 脚本用法与语义 | 已落地 |
| `ci/rust/check-workflow.mjs` | workflow 结构核对工具（无 YAML 库时的可重复校验，退出码 0/1） | 已落地，本机实测 `STRUCT-OK` |
| `docs/analysis/SECURITY-BASELINE.md`（本文） | 基线、差距、Phase 5 前补齐项 | 已落地 |

**当前安全基线一句话**：发布与更新链在 **Node 侧**已有"清单 Ed25519 签名 → 客户端验签 → 更新包 sha256 校验 → 回滚"的完整链路，配合 macOS 签名/公证与 Windows Authenticode；**但没有 SBOM、没有 fuzz、没有 Rust 侧实现，也没有把产物验签接进 CI**。本次 Phase 0 补上的是 **Rust 依赖的许可证/漏洞门禁**（deny + audit），且本机缺 cargo-deny/cargo-audit，本地只能记 `SKIP`。

### 0.1 对任务书说法的实测纠正（重要）

任务书里写的"**无 SBOM / 无签名 / 无 fuzz**"中，**"无签名"与实测不符**，不能写进基线：

| 说法 | 实测 | 证据 |
| --- | --- | --- |
| 无签名 | ❌ 不成立：已有 Ed25519/HMAC 清单签名、更新链验签、macOS 签名+公证、Windows Authenticode | `tools/release.mjs:6-7,54-71`、`lib/release-sign.mjs:1-45`、`cli/commands/update-ops.mjs:87-89`、`.github/workflows/sign-release.yml:56-78`、`.github/workflows/publish-cli.yml:91-131`、`.github/workflows/release-cli.yml:123-166`、`.github/workflows/release-extension.yml:45-62` |
| 无 SBOM | ⚠️ **当时成立，已被 §0.2 取代**（round 9 已生成 Rust 全量 CycloneDX SBOM 并接入门禁） | 在自维护路径（`lib/`、`cli/`、`daemon/`、`mcp/`、`tools/`、`.github/`、`crates/`、`protocol/`、`docs/`、`tests/`、`package.json`）检索 `sbom|cyclonedx|spdx|syft` **0 命中**（排除 `.ref/`、`node_modules/` 等忽略目录；唯一命中是本文档自身的文字） |
| 无 fuzz | ✅ 成立 | 全仓检索 `fuzz` 只命中 `tests/unit/replay-*.test.mjs` 里的 `tolerance: 'fuzzy'`（文本比较容差），**没有 cargo-fuzz / libFuzzer target** |

正确的表述是（round 9 更新）：**"有签名，且已有 Rust 全量 SBOM；仍缺 fuzz、缺 Rust 侧签名实现、缺发布链自动验签"**。这与 `docs/RUST-MIGRATION-PLAN.md` §安全 的"签名/公证、SBOM、cargo-audit、fuzz"目标之间的差距，见 §3/§4。

---


## 0.2 SBOM（round 9 新增）

§0.1 里"无 SBOM"的判断**已过期**。现在有：

- 生成器：`tools/sbom.mjs`（零依赖，只用 `node:` 内置模块）；
- 产物：`reports/sbom/cargo.sbom.cdx.json`（CycloneDX 1.5）+ `reports/sbom/SUMMARY.md`；
- 覆盖：**Rust 核心全部依赖**（从 `Cargo.lock` 读，含传递依赖，共 25 包 = 工作区 12 + 第三方 13）；
- 门禁：`node tools/sbom.mjs --check`（依赖变了但 SBOM 没重生成 → exit 1），已接入 `tools/migration/gate.mjs`。

**仍缺的（如实标注）**：
1. 许可证字段未填——`Cargo.lock` 不含许可证，要填需解析每个 crate 的 `Cargo.toml` 或接 `cargo metadata`；当前由 `deny.toml` 白名单在 CI 兜底。
2. npm 侧只有 `package.json` 的声明范围，不是解析后的确切版本（需读 `pnpm-lock.yaml`）。
3. SBOM ≠ 可复现构建：它只说明依赖，不证明"同源码产出同二进制"。

## 1. 当前安全基线（逐项实测）

### 1.1 供应链与构建期

| 维度 | 现状 | 证据（文件 / 命令） | 判定 |
| --- | --- | --- | --- |
| Rust 依赖许可 | 工作区 12 个 crate 全部 `license = "MIT"`，无外部依赖 | `Cargo.toml:32-43`；`Cargo.lock` 共 12 个 `[[package]]`、无第三方条目 | ✅ 干净 |
| Rust 依赖漏洞审计 | Phase 0 之前**没有** cargo-deny / cargo-audit 配置；本次新增 `deny.toml` + CI 两个 job | 本次新增；`cargo deny --version` → `error: no such command: 'deny'`（本机未装） | ⚠️ 门禁在位，本机 SKIP |
| Rust 锁文件入库 | `Cargo.lock`（version 4）已入库，CI 用 `--locked` | `Cargo.lock`；`rust-ci.yml` 的 `--locked` | ✅ |
| 工具链固定 | `rust-toolchain.toml` 固定 `stable` + `rustfmt`/`clippy`；`rustfmt.toml` edition 2021 / LF | `rust-toolchain.toml`、`rustfmt.toml` | ✅（注意：`channel = "stable"` 不锁定具体版本，可复现性见 §4） |
| Node 依赖审计 | `tools/deps-audit.mjs --check` 已在 `quality.yml` 跑 | `.github/workflows/quality.yml:36-37,67-68` | ✅（Node 侧） |
| 依赖更新自动化 | 无 dependabot / renovate | `Test-Path .github/dependabot.yml` = False；`Test-Path .github/renovate.json` = False | ❌ 缺 |
| SBOM | **Rust 全量（CycloneDX 1.5）已生成**：`reports/sbom/cargo.sbom.cdx.json`（29 组件 = Cargo.lock 25 包 + npm 直接声明 4 条），`node tools/sbom.mjs --check` 进门禁防漂移 | 见 §0.2 | ⚠️ 部分（npm 侧只有声明范围，无解析树；许可证字段未填） |
| fuzz | **黑盒输入 fuzz 已做**：`tools/migration/fuzz-inputs.mjs`（随机 argv 200 组 + 8 类畸形 WS 帧，daemon 不崩溃且以正确 close code 关闭） | 见 §0.3 | ⚠️ 部分（非覆盖率引导 fuzz；无 cargo-fuzz） |
| SAST / CodeQL | 无 | `Test-Path .github/workflows/codeql.yml` = False | ❌ 缺（非 Phase 0 硬项） |
| 可复现构建 | 无验证步骤（只有 LF/edition/lock 等基础约束） | 全仓无 `SOURCE_DATE_EPOCH` / repro 检查 | ❌ 缺（上游 §安全 明确要求） |

### 1.2 发布与分发期（Node 侧既有能力，Rust 化后需重做）

| 能力 | 现状 | 证据 |
| --- | --- | --- |
| 发布清单签名 | Ed25519（推荐，公钥随发布）/ HMAC-SHA256 二选一；`keyId = SHA-256(SPKI)[0:16]` | `tools/release.mjs:6-7,54-71`；`lib/release-sign.mjs:9-45`；`.github/workflows/sign-release.yml:56-78`（`--sign-ed25519` + `keyId` 硬校验 `c7b5e21301f91a2d`） |
| 更新链验签 | 拉清单后用内置公钥验签，失败抛 `E_RELEASE_INVALID`（"远程发布清单签名无效"） | `cli/commands/update-ops.mjs:68,85-89`；`daemon/auto-update.js:3`（注入 `verifyReleaseSignature` + `RELEASE_PUBLIC_KEY`） |
| 更新包完整性 | sha256 与清单比对；staging 写后复验；支持回滚（`beforeSha256` + backup） | `tools/install-update.mjs:199-207`；`cli/commands/update-ops.mjs:125-138,174` |
| 自更新 | fetch / install / apply / rollback 四个动作齐备 | `cli/commands/update-ops.mjs:23`、`cli/commands/update.mjs`、`lib/update-source.mjs`、`lib/update-state.mjs`、`daemon/auto-update.js` |
| Windows 代码签名 | Authenticode（`signtool` 优先，回落 `Set-AuthenticodeSignature`），`-RequireTimestamp` | `tools/sign-windows.ps1:20-26,63-95`；`.github/workflows/release-extension.yml:45-62`（签发 setup exe） |
| macOS 签名 + 公证 | `codesign` → `notarytool`（`tools/sign-macos.sh` / `tools/notarize-macos.sh`） | `.github/workflows/publish-cli.yml:91-96,122-131`；`.github/workflows/release-cli.yml:123-128,156-166` |
| 校验和 | 发布产物生成 `SHA256SUMS` + 每文件 `.sha256` | `.github/workflows/sign-release.yml:78`；`.github/workflows/release-extension.yml:64-72`；`tools/release.mjs:24` |
| 产物验签自动化 | `tools/verify-release.ps1` 存在，但**未接入任何 workflow**（`.github` 下检索 `verify-release` 0 命中） | ❌ 缺（Phase 5 补，见 §4） |
| 密钥存放 | GitHub Secrets：`RELEASE_SIGNING_PRIVATE_KEY`、`RELEASE_SIGNING_KEY`、`WINDOWS_PFX_BASE64`、`WINDOWS_PFX_PASSWORD`、`WINDOWS_CERT_THUMBPRINT`、`APPLE_*` | 各 release workflow 的 `env:` 段 | ⚠️ 可用，但无轮换/审计记录 |

### 1.3 运行期边界（Node 侧既有文档，Phase 0 只登记）

`docs/SECURITY.md` 已存在，覆盖 6 个边界章节：连接边界 / 标签页边界 / 凭据 / 数据落点 / 输入可信度 / 隐私。
它是**运行时安全边界**文档，不含供应链与发布签名；后者由本文接管。Phase 0 不改 `docs/SECURITY.md`（不在授权范围）。

---

## 2. Phase 0 已落地的门禁（本次产出）

### 2.1 `deny.toml`（cargo-deny 策略）

| 表 | 关键设置 | 理由 |
| --- | --- | --- |
| `[licenses]` | `allow = [MIT, Apache-2.0, BSD-3-Clause, ISC, Unicode-3.0]`，`confidence-threshold = 0.93`，`exceptions = []` | 白名单只放行任务书要求的 5 种；`Unicode-3.0` 覆盖 `unicode-ident` 一类数据依赖；许可不明按拒绝处理 |
| `[advisories]` | `version = 2`，`yanked = "deny"`，`ignore = []` | RustSec 漏洞 + 被 yank 版本都算失败；豁免必须在本文件写理由 |
| `[bans]` | `multiple-versions = "deny"`、`wildcards = "deny"`、`highlight = "all"` | 禁止通配依赖与重复版本；Phase 1 若出现"必需多版本"，必须显式 `skip` + 理由或经评审降级，不得静默放宽 |
| `[sources]` | `unknown-registry = "deny"`、`unknown-git = "deny"`，仅允许 crates.io 索引 | 防止构建期从未知 registry / git 拉代码 |
| `[graph]` | `targets = []`（全平台）、`all-features = false` | 判定不随 feature 组合漂移 |

实测（本机用 Python 3.12 标准库 `tomllib` 解析，而不是"看起来像 TOML"）：

```text
DENY-TOML-PARSE-OK
graph        = {'targets': [], 'all-features': False, 'no-default-features': False}
advisories   = {'version': 2, 'yanked': 'deny', 'ignore': []}
licenses     = {'version': 2, 'allow': ['MIT', 'Apache-2.0', 'BSD-3-Clause', 'ISC', 'Unicode-3.0'], 'confidence-threshold': 0.93, 'exceptions': []}
bans         = {'multiple-versions': 'deny', 'wildcards': 'deny', 'highlight': 'all', 'deny': [], 'skip': []}
sources      = {'unknown-registry': 'deny', 'unknown-git': 'deny', 'allow-registry': ['https://github.com/rust-lang/crates.io-index'], 'allow-git': []}
```

> 局限：`tomllib` 只验证 TOML 语法，不验证 cargo-deny 的 schema 语义；schema 语义要到装了 cargo-deny 的环境（CI）才能验证。因此本机对 deny 的结论是 **SKIP**，不是 PASS。

### 2.2 `.github/workflows/rust-ci.yml`（5 个 job）

| job | runs-on | 关键命令 |
| --- | --- | --- |
| `fmt` | ubuntu / macos / windows | `cargo fmt --all -- --check` |
| `clippy` | ubuntu / macos / windows | `cargo clippy --workspace --all-targets --locked -- -D warnings` |
| `test` | ubuntu / macos / windows | `cargo test --workspace --locked` |
| `deny` | ubuntu | `cargo install cargo-deny --locked` → `cargo deny check` |
| `audit` | ubuntu | `cargo install cargo-audit --locked` → `cargo audit --file Cargo.lock` |

设计取舍（写进 YAML 注释，避免下一个人重新纠结）：

- 三平台矩阵放在 `fmt`/`clippy`/`test`；`deny`/`audit` 只跑 ubuntu——它们检查 `Cargo.lock` 与 RustSec 数据库，与宿主 OS 无关，三平台重复"编译安装工具本体"只增加时间与失败面。
- 只用 `actions/checkout@v4` + `dtolnay/rust-toolchain@stable` 两个 action；cargo-deny/cargo-audit 用 `cargo install --locked` 装，不引入第三方 action。
- `permissions: contents: read`（最小权限）；`concurrency` 按 ref 取消旧运行；`fail-fast: false`。
- `paths` 过滤让"只改 Node/文档"的提交不触发；注释里写明：若将来把本 workflow 配成必选检查，要先确认不匹配的 PR 不会被永久 pending。
- **不修改**既有 `.github/workflows/ci.yml`（Node 流水线）；本文件是独立新增 workflow。

结构核对实测（本机无 YAML 库，见 §5.2，所以用 `ci/rust/check-workflow.mjs` 做结构 lint，命令 `node ci/rust/check-workflow.mjs`）：

```text
===== rust-ci.yml 结构核对（自写 lint，不是完整 YAML 解析器：本机无 PyYAML/js-yaml）=====
顶层键: name, on, permissions, concurrency, env, jobs
  job fmt     runs-on=${{ matrix.os }}  步骤=4  matrix=[ubuntu-latest, macos-latest, windows-latest]  uses=[actions/checkout@v4, dtolnay/rust-toolchain@stable]
  job clippy  runs-on=${{ matrix.os }}  步骤=4  matrix=[ubuntu-latest, macos-latest, windows-latest]  uses=[actions/checkout@v4, dtolnay/rust-toolchain@stable]
  job test    runs-on=${{ matrix.os }}  步骤=4  matrix=[ubuntu-latest, macos-latest, windows-latest]  uses=[actions/checkout@v4, dtolnay/rust-toolchain@stable]
  job deny    runs-on=ubuntu-latest  步骤=5  matrix=[]  uses=[actions/checkout@v4, dtolnay/rust-toolchain@stable]
  job audit   runs-on=ubuntu-latest  步骤=5  matrix=[]  uses=[actions/checkout@v4, dtolnay/rust-toolchain@stable]
STRUCT-OK (0 错误 / 0 提示)
```

检查项：TAB 缩进、缩进层级（+2 规则 / block scalar 豁免）、顶层键不重复、5 个 job 齐备、矩阵含三平台、`--check` / `-D warnings` / `cargo deny check` / `cargo audit` 等命令片段存在、`${{ }}` 配对、action 白名单、`permissions: contents: read`。
**这不是完整 YAML 解析**：真正能被 GitHub 解析的结论，只能等该 workflow 在 Actions 上实际触发；本地建议后续用 `actionlint` 补权威校验（见 §4）。

### 2.3 `ci/rust/local-gate.ps1`（本地等价门禁）

| 要求 | 实现 |
| --- | --- |
| 自己设置 `RUSTUP_HOME`/`CARGO_HOME`/`PATH` | 指向 `<repo>/.toolchains/`，不依赖调用者环境 |
| 顺序 | fmt → clippy → test → deny → audit |
| `-SkipTest` 开关 | 跳过 `cargo test`，打印 `SKIP` + 原因 |
| 缺 cargo | 打印 `SKIP` + 原因 + `exit 0`，结果行 `RESULT: SKIP`（明确写"这不是通过"） |
| 某步失败 | 打印 `FAIL` + 该步原始输出，`exit 1` |
| 缺 cargo-deny/cargo-audit | 打印 `SKIP` + 安装命令（`cargo install cargo-deny --locked`），不擅自联网安装 |
| 结果关键字 | `PASS` / `PASS-WITH-SKIP` / `SKIP` / `FAIL`（跳过不算通过） |

本机实测三条路径（真实输出，节选）：

**① 默认运行（test 通过，deny/audit SKIP）**

```text
repo root      : D:\浏览器桥
RUSTUP_HOME    : D:\浏览器桥\.toolchains\rustup
CARGO_HOME     : D:\浏览器桥\.toolchains\cargo
toolchain bin  : D:\浏览器桥\.toolchains\cargo\bin  (存在 = True)
cargo          : cargo 1.100.1 (3acc79c0c 2026-11-05)
rustc          : rustc 1.100.1 (20ddd0171 2026-11-25)
PASS  [fmt]
PASS  [clippy]
PASS  [test]
SKIP  [deny] cargo-deny 未安装（本机没有，不在门禁里联网自动安装）
SKIP  [audit] cargo-audit 未安装（本机没有，不在门禁里联网自动安装）
==============================================================================
汇总
  PASS   fmt
  PASS   clippy
  PASS   test
  SKIP   deny
  SKIP   audit
==============================================================================
RESULT: PASS-WITH-SKIP (实际执行的检查通过；跳过：deny, audit)
        跳过项不算通过：deny/audit 需要一个装有 cargo-deny/cargo-audit 的环境才有证据。
>>> local-gate.ps1 退出码 = 0
```

**② `-SkipTest`（缺链接器环境的退路）**：同上，`test` 行变为 `SKIP  [test] 被 -SkipTest 显式跳过`，退出码 0。

**③ 无 cargo（`-ToolchainRoot` 指向不存在目录 + 干净 PATH）**

```text
toolchain bin  : D:\浏览器桥\.tmp\no-such-toolchain\cargo\bin  (存在 = False)
SKIP  [cargo] 未找到 cargo
      原因：仓库内工具链目录不存在或未安装：D:\浏览器桥\.tmp\no-such-toolchain\cargo\bin；PATH 上也没有 cargo
RESULT: SKIP (cargo 不存在：未执行任何检查，这不是通过)
>>> local-gate.ps1 (无 cargo) 退出码 = 0
```

**④ 失败路径也已实测**：在修正临时目录问题之前，`cargo test` 因 rustdoc 无法在 `%TEMP%` 建目录而以 1 退出，脚本如实输出
`FAIL  [test] ...` + `RESULT: FAIL (1 步失败：test)` + 退出码 1（见 §5.1 的原始错误）。这正是"失败不当成通过"的行为证据。

---

## 3. 与 BSK 0.6.0 的差距

BSK 0.6.0 事实来自本地快照 `.ref/bsk-0.6.0-src/`（只读，按计划 §1.3）。

| 能力 | BSK 0.6.0（实测） | BridgeDeck 现状（实测） | 结论 |
| --- | --- | --- | --- |
| macOS 签名 + 公证 | 有：`.ref/bsk-0.6.0-src/ci/macos-signing.yml`（内部 BK-CI 模板，"凭据只留在 Mac 节点"）；`scripts/macos-release.py` 有 `verify_signature(path, notarized=...)`；`.ref/bsk-0.6.0-src/.github/workflows/publish-cli.yml:86` 有 "Verify Mac provenance, Developer ID signatures and Apple notarization" | 有：`tools/sign-macos.sh` + `tools/notarize-macos.sh`，`.github/workflows/publish-cli.yml` / `release-cli.yml` 接入 | 持平；**我们缺"发布链内自动验签"** |
| Windows Authenticode | 有：`ci/windows-signing.yml`；`scripts/verify-windows-signature.ps1` 强制 `signtool verify /pa /all /tw`（要求时间戳） | 有：`tools/sign-windows.ps1`（`-RequireTimestamp`），`.github/workflows/release-extension.yml` 签发 setup exe | 持平；我们 `tools/verify-release.ps1` 未接入 CI → **发布后校验落后** |
| 发布清单密码学签名 | **无**：`crates/bsk-cli/src/cli/update.rs` 里检索 `signature/ed25519` = 0 命中；更新只校验 sha256 | **有**：Ed25519/HMAC 清单签名 + 客户端验签（`E_RELEASE_INVALID`） | ✅ 我们领先 |
| 自更新器 | 有：`crates/bsk-cli/src/cli/update.rs`（83,536 B）；`AUTO_UPDATE_ENV = "BSK_AUTO_UPDATE"`；注释明确 "auto-update never installs unverifiable bytes"；sha256 校验 | 有（Node 侧）：`daemon/auto-update.js`、`cli/commands/update*.mjs`、`lib/update-*.mjs`、`tools/install-update.mjs`，验签 + sha256 + 回滚 | 能力持平；**Rust 侧 `bb-update`/`bb-security` 只有骨架 → 迁移后必须重做并重新验证** |
| Rust 依赖审计（cargo-deny/audit） | 无：`.ref/bsk-0.6.0-src/deny.toml` 不存在 | Phase 0 本次接入（CI 有效；本机 SKIP） | ✅ 我们领先（证据在 CI，本机未取到） |
| SBOM | 无（快照内 `sbom/cyclonedx/spdx` 检索 0 命中） | 无 | ❌ 双方都缺，但这是上游硬要求，必须我们来做 |
| fuzz | 无（`fuzz` 目录不存在，检索 0 命中） | 无 | ❌ 双方都缺，同上 |
| 依赖更新自动化 | 无 dependabot/renovate | 无 | ❌ 双方都缺 |
| 可复现构建 | 无证据 | 无证据 | ❌ 双方都缺，同上 |
| 运行时边界文档 | 有（其 README/安全文档） | 有 `docs/SECURITY.md`（6 个边界章节） | 基本持平 |

**净结论**：我们在"清单签名 + 更新链验签"上本来就领先 BSK；真正的落后项是 **(a) Rust 侧安全实现为空**、**(b) 发布链没有自动验签**、**(c) SBOM / fuzz / 可复现构建全缺**。这三项都不是"加个配置"能解决的，必须排进 Phase 5 前的计划。

---

## 4. Phase 5 前必须补齐（对应 G5 / 上游 §安全）

> Phase 5 = GA 与 Node 退场（`docs/RUST-MIGRATION-PLAN.md` §Phase 5）：打包/签名/公证/自动更新、删除内置 Node、G5 "签名/包体/文档/GA 清单完成"。

### P0（阻断 GA，缺一不可）

| # | 项 | 现状 | 验收标准（可执行） |
| --- | --- | --- | --- |
| S1 | SBOM 生成与发布（Rust + Node 双侧） | 无 | 发布产物附 CycloneDX SBOM；`release.json` 记录 SBOM 的 sha256；CI 步骤能在 SBOM 缺失/哈希不符时失败 |
| S2 | Rust 侧签名与验签（`bb-security`） | 只有骨架 | Ed25519 验签 + 公钥固定写入 `bb-security` 并接进 `bb-update`；至少两个负例测试：篡改清单 / 篡改更新包 → 必须拒绝安装 |
| S3 | Rust 侧更新器（`bb-update`） | 只有骨架 | fetch → 验签 → sha256 → staging → apply → rollback 全链路与 Node 版语义一致；`cargo test` 覆盖成功/失败/回滚 |
| S4 | fuzz（schema / parser / IPC） | 无 | `cargo-fuzz` target 至少覆盖 `bb-schema` 反序列化与 `bb-ipc` 帧解析；nightly 跑 ≥30min；语料与崩溃回归入仓 |
| S5 | 发布链自动验签 | `tools/verify-release.ps1` 存在但未接入 | 发布 workflow 在发布后对下载产物执行"验签 + 验 hash"，失败阻断发布 |
| S6 | 依赖更新自动化 | 无 | `dependabot.yml` 覆盖 `cargo` 与 `github-actions`；每周 PR 且有 CI 门禁 |
| S7 | 供应链加固 | 部分 | actions 固定到 commit SHA（非 tag）；每个 workflow 最小 `permissions`；发布用 OIDC 而非长效 token；产物 provenance/attestation |
| S8 | 可复现构建 | 无 | 固定 `rust-toolchain.toml` 到具体版本 + 校验 `Cargo.lock`；两次构建产物可 bit-for-bit 比对（或给出差异说明） |

### P1（GA 后第一个版本内）

- S9 密钥管理：Ed25519 私钥轮换流程、强制弃用 HMAC（或明确其仅用于本地自校验）、Secrets 访问审计。
- S10 许可证合规产物：用已就位的 `cargo-deny licenses` 生成 NOTICE / 第三方许可清单，随发布物分发。
- S11 安全披露流程：在 `docs/SECURITY.md` 增加"漏洞披露渠道 + 响应时限 + 供应链章节"（Phase 0 不改该文件，登记在此）。
- S12 二进制加固：Windows CFG/ASLR、macOS hardened runtime、release profile 的 panic 策略与符号剥离策略成文。

### P2（持续）

- S13 执行 `cargo deny check` / `cargo audit` 的定时任务（不只 PR 时），覆盖"已发布版本的新披露漏洞"。
- S14 `actionlint` + workflow 安全 lint（如 `zizmor`）接入 CI。
- S15 fuzz 与 soak 的结果看板（与 test-agent 的可靠性基线合并口径）。

---

## 5. 本机限制与未覆盖项（Blockers / SKIP 明细）

### 5.1 链接器与临时目录（已澄清，非阻塞）

- 任务书提示"没有 MSVC / 独立 MinGW，链接可能失败"。实测：`stable-x86_64-pc-windows-gnu` 自带 `rust-lld`，**`cargo test` 的单测二进制能链接成功**（15 个单测二进制 + 12 个 doc-test 套件，共 27 个 `test result: ok`、0 failed）。
- 真正的失败点是 **rustdoc 的临时目录**：默认 `%TEMP% = C:\Users\CFT\AppData\Local\Temp` 被环境策略拦截，原始错误：

```text
error: failed to create temporary directory: Custom { kind: PermissionDenied, error: PathError { path: "C:\\Users\\CFT\\AppData\\Local\\Temp\\rustdoctestXipYFM", err: Os { code: 5, kind: PermissionDenied, message: "拒绝访问。" } } }
error: doctest failed, to rerun pass `-p bb-audit --doc`
process didn't exit successfully: ...rustdoc.exe ... (exit code: 1)
```

  处置：`local-gate.ps1` 把 `TMP`/`TEMP`/`TMPDIR` 固定到 `<repo>/target/gate-tmp`（随 `target/` 被 gitignore，不写 profile）。修正后 `cargo test --workspace --locked` 退出码 0。
- `-SkipTest` 开关仍然保留：用于真正缺链接器的环境（Phase0 计划 R2）。

### 5.2 明确未取到的证据（记为 SKIP，不视为通过）

| 项 | 原因 | 补救方式 |
| --- | --- | --- |
| `cargo deny check` 真实结果 | 本机未安装 cargo-deny，且**不擅自联网安装** | CI 的 `deny` job（`cargo install cargo-deny --locked`）；或经批准后本机安装 |
| `cargo audit` 真实结果 | 本机未安装 cargo-audit | CI 的 `audit` job（`cargo install cargo-audit --locked`） |
| `deny.toml` 的 schema 语义 | 无 cargo-deny 可用（`tomllib` 只验 TOML 语法） | 同上 |
| `rust-ci.yml` 的 YAML 合法性 | 本机无 PyYAML / js-yaml / node `yaml`（实测均为 `ModuleNotFoundError` / `MODULE_NOT_FOUND`），仓库 `node_modules` 也无 | 已做结构核对（`node ci/rust/check-workflow.mjs` → `STRUCT-OK`）+ 全文打印；权威校验等 Actions 实际触发或后续接 `actionlint` |
| GitHub Actions 端到端 | 本机无法触发 Actions | 首次 push 后观察 5 个 job 结果 |
| 真实 CI 上的 cargo-deny/cargo-audit 版本 | `cargo install` 默认装最新稳定，未固定版本 | Phase 1 起建议固定 `--version x.y.z` 以保可复现 |

### 5.3 其他约束

- 本机命令执行时 Windows 执行策略禁止直接运行 `.ps1`（`PSSecurityException`），因此所有实测都通过
  `powershell -NoProfile -ExecutionPolicy Bypass -File ...` 调用；脚本本身不修改执行策略。
- 本机 `pwsh`（PowerShell 7）不存在，实测环境是 **Windows PowerShell 5.1**；`local-gate.ps1` 按 5.1 兼容编写
  （无 `??`、无三元运算），并保存为 **UTF-8 with BOM**，避免 5.1 用 ANSI 解码导致中文乱码。

---

## 6. 复现命令（本轮真实执行过的）

```powershell
# 0) 工具链环境（脚本内部也会自己设置，这里只是为了跑手工命令）
$env:RUSTUP_HOME='D:/浏览器桥/.toolchains/rustup'
$env:CARGO_HOME='D:/浏览器桥/.toolchains/cargo'
$env:PATH='D:/浏览器桥/.toolchains/cargo/bin;'+$env:PATH

# 1) 本地门禁（默认 / 跳过 test / 无 cargo 三条路径）
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1 -SkipTest
$env:PATH='C:\Windows\System32;C:\Windows'
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1 -ToolchainRoot 'D:/浏览器桥/.tmp/no-such-toolchain'

# 2) 工具是否存在
cargo deny --version      # -> error: no such command: 'deny'
cargo audit --version     # -> error: no such command: 'audit'

# 3) deny.toml 语法（Python 3.12 标准库 tomllib；本轮实测经 stdin 执行）
$py = @'
import tomllib
d = tomllib.load(open('deny.toml', 'rb'))
print('DENY-TOML-PARSE-OK', list(d.keys()))
'@
$py | python -        # 输出 DENY-TOML-PARSE-OK（↑ 实测用 uv 的 CPython 3.12.10）

# 4) rust-ci.yml 全文 + 结构核对
#    全文：用 UTF-8 读取后逐行打印（Get-Content 在 PS 5.1 会按 ANSI 解码导致中文乱码，见 §5.3）
#    结构核对（入库工具，退出码 0/1）：
node ci/rust/check-workflow.mjs        # 实测输出 STRUCT-OK
#
#    ⚠ 实测踩坑（记录给后来者）：PowerShell 5.1 把内联脚本当**参数**传给原生命令时会吃掉/截断
#    脚本里的双引号（node -e "$code" 直接报 SyntaxError: Unexpected end of input）。
#    本轮开发时的一次性脚本因此走 stdin：$code | node --input-type=commonjs -
#    现在该逻辑已入库为 ci/rust/check-workflow.mjs，直接 `node ci/rust/check-workflow.mjs` 即可。
#    Python 同理：$py | python -
```

CI 侧（首次 push 后）：

```yaml
# .github/workflows/rust-ci.yml
fmt / clippy / test   -> ubuntu-latest, macos-latest, windows-latest
deny                  -> cargo install cargo-deny --locked && cargo deny check
audit                 -> cargo install cargo-audit --locked && cargo audit --file Cargo.lock
```

---

## 7. 变更约束（给后续接手的人）

1. **所有权**：`deny.toml`、`.github/workflows/rust-ci.yml`、`ci/rust/**`、本文件只有 security-agent 写；
   依赖清单（`Cargo.toml`/`Cargo.lock`）归 cli-agent。跨范围改动先改 `docs/RUST-MIGRATION-PHASE0-PLAN.md` §3 矩阵。
2. **不放宽门禁**：许可白名单、`-D warnings`、`multiple-versions`/`wildcards = "deny"` 的任何放宽都必须写理由 + 评审；
   不允许用"先跳过/先 warn"让 Phase 通过。
3. **不修改**既有 `.github/workflows/ci.yml`（Node 流水线）；本 workflow 是独立新增。
4. **回退**：删除 `deny.toml` + `.github/workflows/rust-ci.yml` + `ci/rust/` + 本文件即完全回退（全是新增路径）。
5. **更新本文件时**：每加一条结论，必须同时给出可执行命令与真实输出片段（失败也如实贴原文），否则按未验证处理。

## 0.3 输入 fuzz 与可复现构建（round 21）

### fuzz：黑盒输入健壮性（不是覆盖率引导 fuzz）

仓库离线、装不了 `cargo-fuzz`，所以做的是**黑盒输入 fuzz**，如实标注：

| 探针 | 规模 | 断言 |
| --- | --- | --- |
| CLI 参数解析 | 200 组确定性随机 argv（unicode、超长、重复 flag、裸 `--`、`--flag=`、非法值） | 进程必须正常退出（0/1/2），**不得 panic、不得挂起** |
| WS 帧解析 | 8 类畸形帧（RSV 置位、未加掩码、保留操作码、分片控制帧、声称 16MiB+、截断、随机垃圾） | 以 **4002/4009** close，daemon **仍存活**（随后 `/rpc` 正常） |

实测：**200 组 argv 零 panic/零挂起**；4 类协议错误全部 4002；超长帧 4009；daemon 存活。
已进全门禁（`fuzz-inputs` 步骤）。

### 可复现构建：从"未验证"到"逐字节相同"

初测：两次构建的 `bb-cli.exe` 在 530944 字节里**差 1 字节**，位置正是 PE 头的 TimeDateStamp。

修法（`.cargo/config.toml`）：

```
rustflags = ["-C", "link-self-contained=yes", "-C", "link-arg=--no-insert-timestamp"]
```

复测（`node tools/migration/reproducible-build.mjs`）：三个二进制 **IDENTICAL**。

**边界（如实）**：这只证明"同机 + 同工具链 + 同源码 → 同二进制"；
跨机器/跨工具链版本的可复现性未验证；也未注入 `SOURCE_DATE_EPOCH`（linker 时间戳已归零，暂不需要）。
