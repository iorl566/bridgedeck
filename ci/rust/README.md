# ci/rust — Rust CI 辅助脚本

> 所有权：security-agent 独占写入（`docs/RUST-MIGRATION-PHASE0-PLAN.md` §3）。
> CI 源文件：`.github/workflows/rust-ci.yml`；安全策略：仓库根 `deny.toml`；基线说明：`docs/analysis/SECURITY-BASELINE.md`。

---

## 1. local-gate.ps1

本地等价门禁，依次执行 5 步（与 CI 的 5 个 job 一一对应）：

| # | 步骤 | 命令 | 缺条件时 |
| --- | --- | --- | --- |
| 1 | fmt | `cargo fmt --all -- --check` | — |
| 2 | clippy | `cargo clippy --workspace --all-targets --locked -- -D warnings` | — |
| 3 | test | `cargo test --workspace --locked` | 可用 `-SkipTest` 跳过（缺链接器环境） |
| 4 | deny | `cargo deny check` | 未安装 cargo-deny → `SKIP` + 安装命令 |
| 5 | audit | `cargo audit --file Cargo.lock` | 未安装 cargo-audit → `SKIP` + 安装命令 |

### 用法

```powershell
# 默认：能跑的全跑（本机实测 rust-lld 可链接，test 不需要跳过）
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1

# 缺链接器/只要快速反馈时跳过 test
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1 -SkipTest
```

> Windows 默认执行策略可能禁止运行 `.ps1`（本机实测会报 `PSSecurityException`），
> 所以上面的调用带 `-ExecutionPolicy Bypass`；脚本本身不做任何策略修改。

### 语义（关键）

- 脚本**自己设置** `RUSTUP_HOME` / `CARGO_HOME` / `PATH`，指向仓库内 `.toolchains/`，不依赖调用者环境；
  并把 `TMP` / `TEMP` / `TMPDIR` 固定到 `<repo>/target/gate-tmp`（原因见脚本注释：本机 profile 的
  `%TEMP%` 被策略拦截，rustdoc 建临时目录会 `os error 5`，会让「单测全绿」的 `cargo test` 假失败）。
- **cargo 不存在**：打印 `SKIP` + 原因，`exit 0`，结果行是 `RESULT: SKIP`（不是 `PASS`）。
- **某步失败**：打印 `FAIL` + 该步原始输出，`exit 1`。
- **有步骤被跳过**（`-SkipTest` / 缺 cargo-deny / 缺 cargo-audit）：结果行是 `RESULT: PASS-WITH-SKIP`
  并列出跳过项——**跳过不算通过**，`deny`/`audit` 的证据只能在装好工具的机器/CI 上取。
- 结果关键字固定为 `PASS` / `PASS-WITH-SKIP` / `SKIP` / `FAIL`，便于 grep 与人工核对。

### 退出码

| 退出码 | 含义 |
| --- | --- |
| 0 | 全部 PASS，或仅有"缺工具链/显式跳过"的步骤（结果行含 SKIP） |
| 1 | 任一已执行步骤 FAIL |

---

## 2. 与 CI 的对应关系

| CI job | runs-on | 本地脚本对应 |
| --- | --- | --- |
| `fmt` | ubuntu / macos / windows | 步骤 1 |
| `clippy` | ubuntu / macos / windows | 步骤 2 |
| `test` | ubuntu / macos / windows | 步骤 3 |
| `deny` | ubuntu | 步骤 4（CI 用 `cargo install cargo-deny --locked`） |
| `audit` | ubuntu | 步骤 5（CI 用 `cargo install cargo-audit --locked`） |

`deny` / `audit` 不跑三平台矩阵：它们检查的是 `Cargo.lock` 与 RustSec advisory-db，与宿主 OS 无关。

---

## 3. 校验 rust-ci.yml 的现状

本机**没有** YAML 解析库（实测：`import yaml` → `ModuleNotFoundError`；`require('yaml')` /
`require('js-yaml')` → `MODULE_NOT_FOUND`；仓库 `node_modules` 下也没有）。因此 Phase 0 的校验方式是：

1. 打印 `.github/workflows/rust-ci.yml` 全文人工核对结构；
2. 用仓库内脚本 `ci/rust/check-workflow.mjs` 做**结构核对**（TAB 缩进、缩进层级、顶层键、
   job 集合、矩阵三平台、`-D warnings`/`--check` 等关键命令片段、`${{ }}` 配对、
   action 白名单、最小权限）——实测输出 `STRUCT-OK`：

```bash
node ci/rust/check-workflow.mjs
# 或指定文件：node ci/rust/check-workflow.mjs .github/workflows/rust-ci.yml
```

这不是完整 YAML 解析器。接入 CI 后建议再加 `actionlint`（或 `rhysd/actionlint`）做权威校验；
本地若需要，可在**联网且经批准**的前提下安装 `actionlint`，本 Phase 不擅自安装。

---

## 4. 回退

`ci/rust/`、`deny.toml`、`.github/workflows/rust-ci.yml` 全是 Phase 0 新增路径，删除即回退；
不触碰既有 `.github/workflows/ci.yml`（Node 流水线）。

---

## 5. check-workflow.mjs

`ci/rust/check-workflow.mjs` 是 §3 里那个结构核对脚本的**入库版本**（不再是一次性脚本），退出码 0/1 可直接当门禁用：

```bash
node ci/rust/check-workflow.mjs                        # 检查 .github/workflows/rust-ci.yml
node ci/rust/check-workflow.mjs .github/workflows/ci.yml  # 也可检查别的 workflow（只做结构，不改文件）
```

局限同样写在脚本头部：它是结构 lint，不是 YAML 解析器；`actionlint` / GitHub 实际解析才是权威。
