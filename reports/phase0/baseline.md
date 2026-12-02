# Phase 0 基线报告（WP0.1 / Gate G0-1）

- 生成时间：2026-12-01T03:53:53.269Z
- 生成脚本：`tools/migration/baseline.mjs`（owner: test-agent，独占写入 `tools/migration/baseline.mjs` 与 `reports/phase0/**`）
- 上游计划：`docs/RUST-MIGRATION-PHASE0-PLAN.md` §4 WP0.1 / §5 G0-1
- 仓库版本：BridgeDeck 0.4.5；版本控制 HEAD：`37a4f6421391`（main，dirty 7 项）
- **Gate G0-1 判定：PASS** —— 报告已产出；UNAVAILABLE/DEFERRED 项已在"未采集项"登记原因，不构成 G0-1 失败（计划 §5：G0-1 硬项判据是报告可复现）。

## 1. 环境

| 项 | 值 |
| --- | --- |
| OS | win32 10.0.26300（x64） |
| Node | v24.22.3 |
| Node 可执行文件 | `D:\tools\node\node.exe` |
| CPU | 12th Gen Intel(R) Core(TM) i5-12500 × 12 |
| 总内存 | 15.62 GiB |
| 仓库根 | `D:\浏览器桥` |
| git | `D:/tools/PortableGit/cmd/git.exe` HEAD=37a4f6421391 branch=main |
| 总采集耗时 | 73.4 s |

## 2. 核心指标

| 指标 | 值 | 口径/补充 | 状态 |
| --- | --- | --- | --- |
| CLI 冷启动 `--version` | p50 **59.47 ms** / p95 **69.596 ms** | n=15（min 53.668 / mean 59.449 / max 69.596） | ok |
| warm `status --json` | p50 **98.592 ms** / p95 **107.403 ms** | n=10，成功率 1，warm-up（含拉起 daemon）301.821 ms | ok |
| daemon RSS | **62.92 MiB**（private 39.57 MiB） | pid 26352（node） | ok |
| 单测面 | tests **5060**，pass **5057**，fail **1**，skipped 2，cancelled 0 | TAP duration 67649.7348 ms，wall 67743.144 ms | ok |
| flaky（3×3） | 不稳定用例 **0 / 9** | flakyRate=0 | ok |
| 包体 `dist/BridgeDeck-cli-*` | **11** 个，合计 **113.82 MiB** | 版本 0.3.1, 0.3.2, 0.3.3, 0.3.4, 0.4.5 | ok |

> 冷启动口径：每次 `spawn` 全新进程并计时（spawn→exit），**未清空 OS 文件缓存**，因此是"进程冷启动"，不是"磁盘冷启动"；这些数字只用于本机趋势对照，不跨机比较。

## 3. CLI 冷启动原始样本（`node cli/bridge.mjs --version`）

- 输出：`0.4.5`；与 package.json (0.4.5) 一致：是
- 样本（ms）：`59.47, 57.929, 60.18, 56.836, 59.452, 60.24, 61.237, 63.665, 69.596, 59.894, 54.445, 53.668, 55.674, 57.329, 62.118`

## 4. warm `status --json`（隔离 daemon）

| 项 | 值 |
| --- | --- |
| 隔离方式 | `BB_HOME`=OS 临时目录（每个 run 新建并删除）、`BB_PORT`=随机空闲端口、`BB_NO_PROBE=1`（不探测 52900 段，**绝不触碰用户真实 daemon**） |
| daemon pid / port | 26352 / 52426（requested=52426，match=true） |
| daemon version | 0.4.5（tls=false） |
| warm-up（含拉起 daemon） | 301.821 ms，exit=0 |
| warm 样本（ms） | `98.228, 106.167, 105.797, 107.403, 94.047, 98.928, 96.389, 95.977, 103.917, 98.592` |
| 清理 | daemon stop：cli daemon stop --json=0；pid 仍存活=false；临时目录已删=true |

## 5. daemon 内存（RSS）

- 采集方式：powershell.exe Get-Process -Id 26352（WorkingSet64 / PrivateMemorySize64）
- pid 26352（node）：WorkingSet **62.92 MiB**，PrivateMemorySize 39.57 MiB。
- 采样时机：隔离 daemon 服务过 11 次 "status" 请求之后（非峰值、非 RSS 曲线）。
- 命令行：`D:\tools\node\node.exe D:\浏览器桥\daemon\server.mjs --foreground --port 52426`（可见隔离端口，未使用用户 daemon 的 52900）。

## 6. 包体（`dist/` 只读统计，未构建）

| 文件 | 字节 | MiB | mtime |
| --- | --- | --- | --- |
| `BridgeDeck-cli-0.3.4-win32-x64.zip` | 41232590 | 39.32 | 2026-11-30T02:00:27.817Z |
| `BridgeDeck-cli-0.3.1-win32-x64.zip` | 41218340 | 39.31 | 2026-11-27T00:18:27.732Z |
| `BridgeDeck-cli-0.4.5-linux-x64.tar.gz` | 5676134 | 5.41 | 2026-12-01T02:23:11.218Z |
| `BridgeDeck-cli-0.3.1-darwin-x64.tar.gz` | 5658420 | 5.4 | 2026-11-27T00:18:36.709Z |
| `BridgeDeck-cli-0.3.1-linux-arm64.tar.gz` | 5658410 | 5.4 | 2026-11-27T00:19:03.833Z |
| `BridgeDeck-cli-0.3.1-darwin-arm64.tar.gz` | 5658408 | 5.4 | 2026-11-27T00:18:45.959Z |
| `BridgeDeck-cli-0.3.1-linux-x64.tar.gz` | 5658387 | 5.4 | 2026-11-27T00:18:54.824Z |
| `BridgeDeck-cli-bundle-0.3.4.zip` | 2148230 | 2.05 | 2026-11-28T14:57:12.112Z |
| `BridgeDeck-cli-bundle-0.3.3.zip` | 2147043 | 2.05 | 2026-11-28T10:46:40.404Z |
| `BridgeDeck-cli-bundle-0.3.2.zip` | 2146469 | 2.05 | 2026-11-27T08:02:48.249Z |
| `BridgeDeck-cli-bundle-0.3.1.zip` | 2144263 | 2.04 | 2026-11-27T00:18:15.358Z |

- 合计 **119346694 字节（113.82 MiB）**，匹配 glob "BridgeDeck-cli-*" 共 11 个文件。
- 注意：只读统计 dist/ 里既有文件，未构建、未改动；当前版本 0.4.5 的 win32 包不存在（最新 win32 包为 0.3.4），0.4.5 只有 linux-x64 tarball，因此"包体"不能代表当前版本的发布产物。

## 7. 单测面

| tests | pass | fail | skipped | cancelled | todo | TAP duration |
| --- | --- | --- | --- | --- | --- | --- |
| 5060 | 5057 | 1 | 2 | 0 | 0 | 67649.7348 ms |

- 运行环境：BB_HOME 隔离到临时目录 + BB_NO_PROBE=1（单测自身也会注入，见 JSON `envOverrides`）。
- 原始 TAP 日志：`reports/phase0/unit-tests.tap.log`（体积较大，未内联）。

### 本次失败用例（1 条，最多列 50 条）

- `fake daemon：cancelRequest 取消在途调用（E_CANCELLED + server 不回响应）`

## 8. flaky（3 个代表性文件 × 3 次）

| 文件 | 执行次数 | 用例数 | 不稳定用例 | 每次结果 |
| --- | --- | --- | --- | --- |
| `tests/unit/method-catalog.test.mjs` | 3 | 1 | 0 | run1: exit=0 fail=0/1；run2: exit=0 fail=0/1；run3: exit=0 fail=0/1 |
| `tests/unit/error-codes.test.mjs` | 3 | 6 | 0 | run1: exit=0 fail=0/6；run2: exit=0 fail=0/6；run3: exit=0 fail=0/6 |
| `tests/unit/protocol-version.test.mjs` | 3 | 2 | 0 | run1: exit=0 fail=0/2；run2: exit=0 fail=0/2；run3: exit=0 fail=0/2 |

- 结论：不稳定用例 **0** 个 / 去重用例 9 个（flakyRate=0）。

## 9. BSK 对照（`--version` 冷启动，n=10）

| 二进制 | 路径 | 实测输出 | p50 | p95 | n | 状态 |
| --- | --- | --- | --- | --- | --- | --- |
| bsk 0.4.2 | `.ref/cli/bsk.exe` | `bsk 0.4.2` | 27.041 ms | 34.303 ms | 10 | ok |
| bsk 0.5.0 | `ref/bsk-0.5.0-bin/bsk.exe` | `bsk 0.5.0` | 26.385 ms | 39.362 ms | 10 | ok |

- 0.6.0：本地没有 BSK 0.6.0 可执行文件（仅有源码快照 .ref/bsk-0.6.0-src）；下载 .ref 外网被墙，行为差分推迟到 Phase 1（计划 §7 R4）。
  - 已检查路径：`.ref/bsk-0.6.0-bin/bsk.exe`、`.ref/cli/bsk-0.6.0.exe`、`.ref/bsk-0.6.0/bsk.exe`、`ref/bsk-0.6.0-bin/bsk.exe`；源码快照存在=true
- 对照口径：每次 spawn 全新进程并计时（spawn→exit）；未清空 OS 文件缓存，属"进程冷启动"。0.4.2/0.5.0 只做趋势对照，0.6.0 仅静态事实（由 daemon-agent 的 WP0.4 产出）。

## 10. 未采集项及原因

| 项 | 原因 |
| --- | --- |
| BSK 0.6.0 二进制行为差分 | 本地没有 BSK 0.6.0 可执行文件（仅有源码快照 .ref/bsk-0.6.0-src）；下载 .ref 外网被墙，行为差分推迟到 Phase 1（计划 §7 R4）。 |
| E2E 通过数 / 内置 Node 版包体（--no-node 两种口径） | 不在本轮 test-agent 的 WP0.1 采集清单内（本任务只要求 CLI/daemon/包体/单测/flaky/BSK 七项）；E2E 需要扩展+浏览器环境，Phase 0 不跑。 |

## 11. Gate G0-1 判定

| 检查项 | 结果 | 证据/说明 |
| --- | --- | --- |
| CLI 冷启动 --version（n≥15，p50/p95） | PASS | n=15 p50=59.47ms p95=69.596ms |
| warm status --json（隔离 daemon，n=10，p50/p95） | PASS | n=10 p50=98.592ms p95=107.403ms |
| daemon RSS | PASS | RSS=62.92MiB（powershell.exe Get-Process -Id 26352（WorkingSet64 / PrivateMemorySize64）） |
| 包体 dist/ BridgeDeck-cli-*（只读） | PASS | matched=11 total=119346694B |
| 单测面 node --test tests/unit/*.test.mjs | PASS | tests=5060 pass=5057 fail=1 skipped=2 duration=67649.7348ms |
| flaky（3 文件 × 3 次） | PASS | unstable=0/9 unique tests |
| BSK 0.4.2/0.5.0 --version（n=10） | PASS | bsk 0.4.2: ok p50=27.041ms; bsk 0.5.0: ok p50=26.385ms |
| BSK 0.6.0 二进制对照 | DEFERRED | 本地没有 BSK 0.6.0 可执行文件（仅有源码快照 .ref/bsk-0.6.0-src）；下载 .ref 外网被墙，行为差分推迟到 Phase 1（计划 §7 R4）。 |

- 综合：**PASS** —— 报告已产出；UNAVAILABLE/DEFERRED 项已在"未采集项"登记原因，不构成 G0-1 失败（计划 §5：G0-1 硬项判据是报告可复现）。

## 12. 复现命令

> `reports/phase0/baseline.json` 就是 `--json` 模式打印的 JSON 载荷（脚本用同一对象序列化后既写盘又打印，已实测 stdout 与文件字节一致）。PowerShell 的 `>` 重定向会把它转成 UTF-16 并可能改写中文，要保留原始字节请用 `cmd /c "node ... 1> out.json"` 或直接读 `baseline.json`。

```powershell
# 环境（Node 不在 PATH 时）
$env:PATH = "D:/tools/node;" + $env:PATH

# 全量采集（写 reports/phase0/baseline.json + baseline.md，stdout 打印 JSON；G0-1 证据命令）
node tools/migration/baseline.mjs --json

# 只打印 markdown 摘要
node tools/migration/baseline.mjs --md

# 单项/快速复跑
node tools/migration/baseline.mjs --skip=tests,flaky --json
node tools/migration/baseline.mjs --n-cold=15 --n-warm=10 --n-bsk=10 --flaky-runs=3

# 手工等价口径（本脚本内部用的就是这些命令）
node cli/bridge.mjs --version
# 隔离 daemon（绝不使用真实 BB_HOME）：
$tmp = Join-Path $env:TEMP ("bb-manual-" + [guid]::NewGuid().ToString("N").Substring(0,8))
$probeHome = Join-Path $tmp "home"; New-Item -ItemType Directory -Force $probeHome | Out-Null
$env:BB_HOME=$probeHome; $env:BB_PORT="53917"; $env:BB_NO_PROBE="1"
node cli/bridge.mjs status --json --port 53917   # 首次：拉起隔离 daemon
node cli/bridge.mjs status --json                  # 之后：warm
node cli/bridge.mjs daemon stop --json; Remove-Item -Recurse -Force $tmp
Remove-Item Env:BB_HOME, Env:BB_PORT, Env:BB_NO_PROBE

node --test --test-reporter=tap --test-timeout=120000 "tests/unit/*.test.mjs"
& ".ref/cli/bsk.exe" --version        # bsk 0.4.2
& "ref/bsk-0.5.0-bin/bsk.exe" --version  # bsk 0.5.0
```

## 13. 结论与限制

- BridgeDeck 0.4.5 的基线已可复现：冷启动 p50 59.47 ms、warm p50 98.592 ms、daemon RSS 62.92 MiB。
- 单测失败数 1 属**已知基线事实**，不是本次采集引入；Phase 1 的 Rust 实现以同一口径对比。
- 数字仅在当前机器、当前 Node、当前负载下可比；本报告取一轮完整采集，p95 对单次抖动敏感（每轮样本已原样列出），需要分布时请多次执行本脚本并对比 `counts`/`stats`。
- BSK 0.6.0 只有源码快照，行为差分（cold/warm/RPC p50）推迟到 Phase 1；本轮只用 0.4.2/0.5.0 做趋势对照。
