# B6 干净窗口运行手册（D8 + D5 一次性收口）

> 目的：在**干净机 + 稳定外网 + 无安全软件干扰**的时间窗内，一次性产出 D5（72h 单 run）与 D8（真实任务对比）两维硬门的可信证据。本机开发环境的夜间外网抖动会让真实站点任务在 33–36 之间摆动，无法作为最终证据。

## 0. 前置检查（窗口开始前 10 分钟）

```powershell
# 1) 干净机：无其他 Edge/Chrome、无残留 daemon
Get-Process -Name msedge,chrome,bb,bb-daemon -ErrorAction SilentlyContinue
# 2) 端口未被占用（52.9xx 是禁止区间）
Get-NetTCPConnection -State Listen | Where-Object { $_.LocalPort -ge 52900 -and $_.LocalPort -le 52999 }
# 3) 仓库干净且与远端一致
git status --short
git pull --ff-only
# 4) 时间同步
w32tm /resync   # Linux: sudo systemctl restart systemd-timesyncd
```

## 1. 构建与自检（约 10 分钟）

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .tmp/bb-cargo.ps1 build --release --workspace
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1
node tools/migration/verify-all.mjs
```

要求：`local-gate` 5/5 PASS（含 deny/audit），`verify-all` 26/26 PASS。

## 2. D8 真实任务对比（约 15 分钟 / 轮）

```powershell
# 2.1 我们的 Rust 链（单 exe 主线），在 .tmp 下跑，避免 docs 目录写权限问题
node tools/compare/run.mjs --tool rust --run .tmp/rust-b6
# 2.2 同一套任务跑参考实现（需要 BSK 可执行文件在 PATH/约定位置）
node tools/compare/run.mjs --tool bsk --run .tmp/bsk-b6
# 2.3 把有效 run 归档为 surpass 证据
Copy-Item .tmp/rust-b6/rust.json docs/comparison/runs/2026-12-02-surpass/rust.json -Force
Copy-Item .tmp/bsk-b6/bsk.json  docs/comparison/runs/2026-12-02-surpass/bsk.json  -Force
node tools/migration/surpass.mjs
```

D8 通过条件（由 `tools/migration/surpass.mjs` 判定）：

- 40 项任务，ours 通过数 ≥ BSK+8 且 ≥37；
- `bskOnly = 0`（BSK 过、我们不过的任务数为 0）；
- 总时长 ≤ 0.8 × BSK；
- 标签/证据齐全。

**注意**：本机实测 37/40 在好网络下可达（D1/Y2/R2 均已验证可过）；X1（原生对话框显式决策）、W6（测试对实现差异的歧义）、Y4（双方都不过）属于**双方都失败**项，不计入 bskOnly。时间门受"每 session 一 Agent 窗口"语义影响，若维持该语义，D8 时间门需要口径决策（见 `docs/BSK-0.6.0-SURPASS-PLAN.md` D8 条目）。

## 3. D5 72h 单 run（窗口主任务，72 小时）

按 `docs/SOAK-72H-INSTRUCTIONS.md` 执行（命令摘要）：

```powershell
node tools\migration\daemon-soak.mjs --requests=2000 --concurrency=32 --seconds=259200 --max-rps=200 --sample-every-sec=600 --out=reports/phase3/soak-72h.json --progress=reports/phase3/soak-72h.progress.json
```

要求：

- 单进程连续 ≥259200 秒（`fullSoak: true`），`failures = 0`；
- RSS 斜率 <1 MiB/24h、句柄 Δ≤48；
- 末小时 p99 ≤1.5×首小时；
- 期间不得重启 daemon、不得有其他大负载任务。

监控建议（每小时）：

```powershell
Get-Content reports/phase3/soak-72h.progress.json | ConvertFrom-Json | Select-Object elapsedSec,requests,failures,rssBytes,handles
```

## 4. 收口与证据（约 20 分钟）

```powershell
node tools/migration/daemon-soak.mjs --json   # 若需要重算摘要
node tools/migration/soak-summary.mjs --in reports/phase3/soak-72h.json   # D5 关键指标摘要
node tools/migration/acceptance.mjs
node tools/migration/final-evidence.mjs
node tools/migration/surpass.mjs
node tools/migration/verify-all.mjs
# CI 三平台证据（D9）如需刷新
node tools/migration/fetch-ci-platform.mjs --run <rust-ci-run-id>
```

最终判定以 `reports/surpass/verdict.json` 与 `surpass.mjs` 输出为准：目标 **12/12 硬门 PASS**。

## 5. 如实报告模板

- 窗口起止时间、机器规格、网络/安全软件状态；
- D8：ours 通过数/总时、参考实现通过数/总时、bskOnly 列表、标签与证据路径；
- D5：实际连续时长、失败数、RSS/句柄斜率、首末小时 p99、产物路径；
- 若任一项未达标：写明具体缺项与原因，不宣称达标。
