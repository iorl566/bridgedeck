# 迁移运行手册（升级 / 回退）

- 生成时间：2026-12-01（round 10）
- 适用：BridgeDeck 0.4.5 → Rust 化迁移（Phase 0–3 已交付，Phase 4/5 未开始）
- **本手册的所有切换与回退动作都已脚本化并实际演练**：`node tools/migration/drill-switches.mjs`（10/10 PASS）

---

## 0. 一句话状态

**默认路径没有任何改动**：`bridge` 仍是 `cli/bridge.mjs`（Node），MCP 仍是 `mcp/server.mjs`（Node），
Rust 三件（`bb-cli` / `bb-mcp` / `bb-daemon`）全部是 **opt-in 的实验件**，通过环境变量显式选用。

因此本阶段的"回退"本质上是**什么都不做**——不设开关就是 Node。下面给的是"如何试用"和"如何确保回退"。

---

## 1. 组件与开关矩阵

| 组件 | 二进制/入口 | 开关 | 默认 | 回退 |
| --- | --- | --- | --- | --- |
| CLI 前端 | `target/release/bb-cli.exe`（388 KB） | `BB_CORE=rust`（经 `bin/bridge-core.mjs`） | `node` | `BB_CORE=node` 或不设 |
| MCP server | `target/release/bb-mcp.exe`（1026 KB） | `BB_MCP_BIN=rust`（经 `bin/mcp-core.mjs`） | `node` | `BB_MCP_BIN=node` 或不设 |
| daemon | `target/release/bb-daemon.exe`（524 KB） | 独立二进制 + `BB_HOME_RS` | 不参与默认启动 | 不启动它即可 |
| 契约 | `protocol/*.json` | 只读冻结产物，有 `--check` 门禁 | — | 删目录不影响运行 |
| 门禁 | `tools/migration/gate.mjs` | — | — | 不跑不影响产品 |

**刻意不做的事**：`package.json` 的 `bin` 没改、`tools/package-portable.mjs` 没改、`cli/bridge.mjs` 没改、`mcp/server.mjs` 没改。
所以发布物与用户可见入口与 0.4.5 完全一致。

---

## 2. 构建

```powershell
# 一条命令：fmt + clippy + test（自动处理中文路径与 rust-lld 链接）
powershell -NoProfile -ExecutionPolicy Bypass -File ci/rust/local-gate.ps1

# 只要 release 二进制（注意必须走 ASCII 盘符映射，否则链接器打不开含中文的输出路径）
cmd /c "subst Q: D:\浏览器桥"
$env:RUSTUP_HOME='Q:\.toolchains\rustup'; $env:CARGO_HOME='Q:\.toolchains\cargo'
$env:PATH='Q:\.toolchains\rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin;Q:\.toolchains\cargo\bin;'+$env:PATH
$env:TMP='Q:\target\tmp'; $env:TEMP=$env:TMP
cmd /c "cd /d Q:\ && cargo build --release -p bb-cli -p bb-mcp -p bb-daemon"
cmd /c "subst Q: /d"
```

产物：`target/release/{bb-cli,bb-mcp,bb-daemon}.exe`。

---

## 3. 逐组件升级步骤（每步都有验证）

### 3.1 试用 Rust CLI

```powershell
$env:BB_CORE='rust'
node bin/bridge-core.mjs --version       # 期望：0.1.0（Rust crate 版本；Node 是 0.4.5）
node bin/bridge-core.mjs status --json   # 需要 daemon 在跑；输出与 Node 版同结构
```

### 3.2 试用 Rust MCP

```powershell
target\release\bb-cli.exe mcp 2>nul   # 直通 bb-mcp（与 bin/mcp-core.mjs 行为一致）
```

（`bridge-rs mcp` 会定位同目录的 `bb-mcp`，继承 stdio 并透传退出码。）

### 3.3 直接运行 Rust MCP

```powershell
$env:BB_MCP_BIN='rust'
node bin/mcp-core.mjs                    # stdio；用 MCP 客户端连它，或手喂 initialize
```

注意：`bin/mcp-core.mjs` 用 `stdio: 'inherit'` 直通，**不能往 stdout 写任何诊断**（会污染 JSON-RPC）。

### 3.3 试用 Rust daemon

```powershell
$env:BB_HOME_RS='D:\浏览器桥\.tmp\rs-home'   # 必须用仓库内目录（见 §6 沙箱限制）
target\release\bb-daemon.exe --port 0     # --port 0 = 随机端口；绝不占用 52900..52909
# 另开一个窗口：
Invoke-RestMethod http://127.0.0.1:<daemon.json 里的 port>/health
# 停止：
#   POST /rpc {"method":"daemon.stop"} + x-bridge-token（token 在 $env:BB_HOME_RS\daemon.json）
```

---

## 4. 回退（本次演练已验证）

**最简回退 = 停止设置环境变量**。因为默认值就是 Node：

```powershell
Remove-Item Env:BB_CORE, Env:BB_MCP_BIN, Env:BB_HOME_RS -ErrorAction SilentlyContinue
```

更彻底的回退：

| 层级 | 动作 | 影响 |
| --- | --- | --- |
| 开关级 | 清空 `BB_CORE`/`BB_MCP_BIN`/`BB_HOME_RS` | 回到 Node，零影响 |
| 二进制级 | 删除 `target/release/bb-*.exe` | 开关失效时报 127（启动器明确报错，不会静默降级） |
| daemon 级 | 停掉 `bb-daemon` 进程；删 `BB_HOME_RS` 目录 | 不影响用户真实 `~/.browser-bridge`（Rust daemon 从不读 `BB_HOME`） |
| 代码级 | 删除 `crates/bb-*`、`bin/bridge-core.mjs`、`bin/mcp-core.mjs`、`protocol/`、`tools/*freeze.mjs` | 回到 0.4.5 原状（这些都是新增路径，无既有文件被改写） |
| 工具链级 | 删除 `.toolchains/`（1.08 GB，gitignored） | 只影响本地构建能力 |

### 回退演练（一条命令，可重复）

```powershell
node tools/migration/drill-switches.mjs
```

实测输出（round 10）：

```
PASS  default-cli-is-node     不设 BB_CORE 时 bridge-core 走 Node（版本 0.4.5）
PASS  node-daemon-ready       隔离 Node daemon 就绪（随机端口）
PASS  bb-core-node            BB_CORE=node：status 成功
PASS  bb-core-rust            BB_CORE=rust：status 成功（同一 daemon）
PASS  bb-mcp-bin-node         BB_MCP_BIN=node：initialize + tools/list 成功（95 工具）
PASS  bb-mcp-bin-rust         BB_MCP_BIN=rust：initialize + tools/list 成功（95 工具）
PASS  rust-daemon-start       bb-daemon 只认 BB_HOME_RS 并独立启动
PASS  rust-daemon-not-52900   bb-daemon 未使用 Node 默认端口段
PASS  rust-daemon-stop        bb-daemon 可通过 daemon.stop 优雅退出
PASS  cleanup                 演练结束后无残留临时目录

RESULT: PASS（PASS 10/10）
```

---

## 5. 数据与配置兼容性

| 项 | 说明 |
| --- | --- |
| `daemon.json` | Rust CLI **只读**它（port/token/pid/version/startedAt/tls），不重写。Rust daemon 写的是**自己的** `BB_HOME_RS/daemon.json`。 |
| 用户真实目录 | Rust daemon **只认 `BB_HOME_RS`**；`bb-daemon/src/cli.rs` 显式拒绝 `%USERPROFILE%\.browser-bridge`（有单测 + 集成测试）。 |
| 数据迁移 | Phase 3 影子模式**不做数据迁移**：Rust daemon 用独立空 home，不读 Node 的 ledger/sessions。真正的数据迁移属 Phase 4（canary）前置，未开始。 |
| 协议版本 | 双方都是 wire 2.0 / minCompatible 2.0，来源于 `protocol/manifest.json`。 |

---

## 6. 已知环境限制（会咬人的）

| # | 现象 | 原因 / 处理 |
| --- | --- | --- |
| 1 | `cargo build` 链接失败：`ld: cannot open output file D:\浏览器桥\...` | 仓库路径含非 ASCII。必须 ASCII 盘符映射 + `.cargo/config.toml` 里的 `rust-lld`（已固化，见 §2） |
| 2 | 子进程写 `%TEMP%` 报 `os error 5` | 本机沙箱只允许子进程写工作区。所有工具的临时目录都放仓库内 `.tmp/`（已 gitignore） |
| 3 | `deny`/`audit` 步 SKIP | 本机没装 `cargo-deny`/`cargo-audit`；CI 里装。**SKIP 不等于通过** |
| 4 | BSK 的 `status` 默认等 5 秒 | `BSK_BROWSER_WAIT_MS` 在等浏览器；对比时设为 0（见成绩单 §2.2） |
| 5 | `.ps1` 改动后语法报错 | 本仓库 `.ps1` 必须是 UTF-8 **with BOM**（PowerShell 5.1 需要）；改完用 `Parser::ParseFile` 验证 0 错误 |

---

## 7. 红线（任何阶段都不做）

1. 不改 `package.json` 的 `bin`、不改 `tools/package-portable.mjs`、不动 `dist/` 发布路径。
2. 不打 tag、不发商店、不发布。
3. 不把浏览器扩展改为 Rust。
4. Rust daemon 绝不监听 `52900..52909`（bind 前拒绝，有集成测试）。
5. 绝不读写用户真实 `~/.browser-bridge` 作为 Rust daemon 的状态目录。

---

## 8. 当前可验证状态

```powershell
node tools/migration/gate.mjs      # 18 步：契约冻结×4 / 回退演练 / SBOM / 事故防护 / Rust 门禁 / G1×6 / G2×2 / G3×2
node tools/migration/drill-switches.mjs   # 10 项开关与回退演练
```

最近一次结果：gate `PASS-WITH-SKIP`（17 PASS + 1 PASS-WITH-SKIP：deny/audit 缺工具），drill `10/10 PASS`。

---

## 9. 发布就绪自检（不发布）

迁移期间**不发布**，但"发布前必须成立的事实"可以自动化检查：

```powershell
node tools/migration/release-check.mjs        # 人读
node tools/migration/release-check.mjs --json # 机器可读 → reports/release-readiness.json
```

检查项与判定：

| 项 | 通过条件 |
| --- | --- |
| 默认发布路径零改动 | `package.json` / `tools/package-portable.mjs` / `extension` / `dist` / `cli` / `daemon` / CI / 真实站点回归文档 的 `git status` 为空 |
| 迁移期间没有新 tag | 最新 tag 日期早于迁移起点（2026-11-30）；仓库历史 tag 属产品既有版本 |
| 扩展仍是 TypeScript | `extension/` 与 `apps/extension/` 下无 `.rs`，且 `apps/extension/tsconfig.json` 存在 |
| Rust 产物与体积 | 三个二进制齐全，合计 ≤ 20 MB |
| 契约全部新鲜 | 协议 / MCP 工具 / 恢复剧本 / status 模板 / CLI 命令面 / CLI 标志 / 方法 schema / SBOM 八个 `--check` 全绿 |
| 门禁最近结果 | `reports/gate.json` 为 PASS 或 PASS-WITH-SKIP |
| 文档齐备 | 最终报告 / 手册 / 成绩单 / 英文摘要 / 对标审计 / 安全基线 |
| 工作区卫生 | 无 `bb-*` 残留进程（后台 soak 会被识别并显形）、无 stray `subst` 盘 |

**注意**：后台跑长稳 soak 时，自检会如实报 `soak-not-running` 为 WARN、并忽略 soak 自己的 daemon；
soak 结束后再跑一次，`no-stray-processes` 应恢复 PASS。

**不改变什么**：该脚本只读不写发布物，不打包、不打 tag、不发商店。

---

## 10. 一键验收：`node tools/migration/verify-all.mjs`

把 19 项验收串成一条命令（契约冻结 ×8、文档漂移 ×2、MCP 自检、Node 单测、扩展单测、Rust 构建与测试、全门禁、发布自检、红线、tag 检查），产出 `reports/final-verification.json`。

`--fast` 跳过 cargo 与门禁（约 1 分钟），适合频繁自查。

**注意**：verify-all 会先构建再生成证据表/验收单——因为这两份文档含"二进制大小"，构建后不重生成必然漂移。

## 11. 报告隔离与证据表防漂移

**问题（round 31–32 修复）**：门禁会用并行负载重跑基准脚本，如果它们写同一个 canonical 报告，
门禁每跑一次就把"无负载基线"覆盖成"负载下数字"，之后引用成绩单就会引用错的数。

**规则**：

| 报告类型 | 写到哪里 | 谁产生 |
| --- | --- | --- |
| canonical 基准（phase1/phase2/phase3） | `reports/phase*/…` | **只由单独运行**产生 |
| 门禁副本 | `reports/gate/…` | 门禁步骤一律传 `--out=reports/gate/<name>.json` |

支撑代码：`tools/migration/lib/report-path.mjs`（解析 `--out=`）。

**证据表**：`docs/MIGRATION-FINAL-EVIDENCE.md` 由 `tools/migration/final-evidence.mjs` 从报告生成，
**不许手改**；门禁里有 `evidence-no-drift` 步骤跑 `--check`。

**注意**：证据表里故意**不含"全门禁"这一行**——否则会形成"证据依赖门禁、门禁检查证据"的循环，
永远无法自洽。门禁结果在 `reports/gate.json`，不重复进证据表。

**日常流程**：

```powershell
node tools/migration/startup-spike.mjs --n=40   # 等基准：单独跑（不要在门禁里跑）
node tools/migration/reliability-summary.mjs
node tools/migration/final-evidence.mjs         # 报告变了就重新生成证据表
node tools/migration/gate.mjs                   # 门禁会校验证据表没漂
```

---

## 12. 72 小时长稳 soak（交给独立长跑机器执行）

**前置**：仓库已检出、Rust 二进制已构建（`target/release/bb-daemon.exe` 存在）、Node ≥ 22。

```powershell
# 1) 构建（若尚未构建；Windows 中文路径需要 subst + rust-lld，见 ci/rust/local-gate.ps1）
cd D:\浏览器桥
cargo build --release -p bb-daemon --offline

# 2) 启动 72h soak（放后台；限速 200 req/s，10 分钟采样一次）
node tools/migration/daemon-soak.mjs `
  --requests=2000 --concurrency=32 `
  --seconds=259200 `
  --max-rps=200 `
  --sample-every-sec=600 `
  --out=reports/phase3/soak-72h.json `
  1> reports/phase3/soak-72h.stdout.log 2> reports/phase3/soak-72h.stderr.log
```

**运行中怎么盯**（不用等 72h）：

| 看什么 | 命令/文件 |
| --- | --- |
| 进度/已完成请求/失败数 | `reports/phase3/soak-72h.json.progress.json`（每 ≤10 分钟更新） |
| 是否还在跑 | `reports/phase3/soak-running.json`（pidfile；进程退出会删） |
| 泄漏趋势 | progress 里的 `samples[]`（handles/threads/wsMiB 随时间） |
| 失败样本 | progress 里的 `failureSamples[]`（最多 20 条） |

**判定口径**：
- `soak.failures > 0` → FAIL（长跑期间任何非预期状态码/异常都算）
- `leak.suspected = (handles 增长 >48) || (threads 增长 >8)` → FAIL
- 采样点应看到 handles/threads/RSS **平稳或下降**；单调上涨即泄漏信号

**跑完**：`soak-72h.json` 里 `fullSoak: true`、`caveat` 写"已按 72 小时连续 soak 完成"。
把它拷回主仓库 `reports/phase3/soak-72h.json`，然后：

```powershell
node tools/migration/reliability-summary.mjs   # 累计数据会带上 72h 这一轮
node tools/migration/final-evidence.mjs          # 重新生成证据表
node tools/migration/acceptance.mjs              # 重新生成验收单
node tools/migration/verify-all.mjs --fast       # 文档漂移检查
```

**注意**：
1. 中途崩溃不会丢证据——`*.progress.json` 保留了已完成部分的采样与失败数；可据此判断是环境问题还是泄漏。
2. 脚本用随机空闲端口，**不会**碰 52900–52909（产品默认端口段）。
3. 限速 `--max-rps` 建议 100–300：72h 下 200/s ≈ 5,180 万次请求，足以暴露缓慢泄漏，又不至于把机器打满。
4. 不要把 `--seconds` 设成小于 259200 却声称"72h 通过"——报告里 `fullSoak` 会如实为 false。
## 13. daemon 直连并发（区分"daemon 慢"与"进程启动慢"）

```bash
node tools/migration/daemon-concurrency.mjs            # 写 reports/phase3/daemon-concurrency.json
```

绕过 CLI 进程启动，直接对 `/rpc status` 打 32 并发 × 3 轮，并输出顺序基线。
用途：`concurrency-compare.json` 的墙钟比受 Windows 进程创建影响，这个数字说明 daemon 本身
能扛多少并发（2026-12-01 实测：顺序 p50 2.59 ms、32 并发墙钟 ~34 ms / p50 ~27 ms，
而 CLI 并发 p50 144 ms → 差距基本来自进程创建）。

## 14. 真实 Edge + 0.4.5 扩展 E2E

```bash
node tools/migration/real-extension-e2e.mjs --browser edge
# 产出：reports/phase3/real-extension-e2e.json（verdict/passed/total/时间）
#       reports/phase3/real-extension-e2e.log（完整输出）
```

底层是仓库既有 `tools/e2e.mjs`：真实 Edge + 0.4.5 产品扩展（`extension/`）+ 真实 daemon/CLI，
覆盖 session/navigate/observe/fill/click/get-html/evaluate/screenshot/长截图/录制/弹窗/
request-help（浮层 + 完成条件）/审计/doctor/视频等 222 项。

注意：
- 需要图形界面（会真的开 Edge 窗口），不适合放进无人值守门禁；`verify-all` 只校验证据文件
  （存在且 PASS），不重复跑浏览器。
- TS 扩展产物（`apps/extension/.output/chrome-mv3`）是另一条线；0.4.5 产品扩展通过 ≠ TS 产物通过。
## 15. Rust daemon + 真实 0.4.5 扩展联调

```bash
cargo build --release --workspace
node tools/migration/rust-real-extension-e2e.mjs --browser edge
# 产出：reports/phase3/rust-real-extension-e2e.json（11 项步骤逐项 PASS/FAIL）
#       reports/phase3/rust-real-extension-e2e.log
```

验证的是"Rust 是否真的能替换 daemon"：起 Rust `bb-daemon` + 复制 `extension/` 改写端口锚点 +
真实 Edge 加载扩展 + Rust `bb-cli` 驱动真实页面（session/navigate/observe/get-html/fill/
click/read/screenshot/session stop）。需要图形界面；`verify-all` 只校验证据文件存在且 PASS。

## 16. crates 镜像与 GNU 工具链补齐（TLS 依赖前置）

本机 crates.io 直连 403，但镜像可达（rsproxy/ustc/tuna/sjtug 实测 200）。在**仓库内工具链**（`.toolchains/`，已 gitignore）里做一次配置：

1. `CARGO_HOME/config.toml` 写入源替换：

```toml
[source.crates-io]
replace-with = "rsproxy-sparse"

[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"
```

2. TLS 依赖：`rustls 0.23`（feature `ring`）+ 进程内 DER 证书，**不依赖系统证书库**。
   `ring` 需要 C 编译器：从清华 msys2 镜像取 `mingw-w64-x86_64-gcc`（及 crt/headers/gmp/mpfr/mpc/isl 等依赖），
   解压后把 `mingw64/` 放到 `<repo>/.toolchains/mingw/`。`ci/rust/local-gate.ps1` 与 `verify-all` 会自动把
   `.toolchains/mingw/mingw64/bin` 加进 PATH。

3. GNU 目标编译 `windows-sys`/`getrandom` 仍可能需要 `dlltool`（本机原先没有）：从 msys2 镜像取
   `mingw-w64-x86_64-binutils`，把 `dlltool.exe`/`as.exe` 及运行库 DLL（libintl/libiconv/zlib/zstd/bz2）放入
   `<toolchain>/lib/rustlib/x86_64-pc-windows-gnu/bin/`。构建时 `TMP`/`TEMP` 需指向仓库内可写目录（如 `target/tmp`）。

4. 证书生成：优先 `openssl`（PATH / `BB_OPENSSL` / Windows 常见 Git 安装位置），失败再退回 PowerShell；
   证书落盘 `<BB_HOME_RS>/remote/{identity.cert.der,identity.key.der}`。

装好后：`cargo test -p bb-daemon tls`（回环握手）与 `cargo test -p bb-daemon --test remote_tls`（远程入口）应通过。

## 17. 远程入口（wss + 配对令牌）

daemon 侧（显式开启，默认关闭）：

```bash
BB_REMOTE_PORT=61300 BB_REMOTE_BIND=0.0.0.0 bb-daemon --port 0 --foreground
# 证书/指纹落在 <BB_HOME_RS>/remote/{identity.cert.der,identity.key.der,remote.json}
```

CLI 侧（Rust）：

```bash
# 1. 本机生成配对令牌（pair.create 返回 token）
bridge pair create
# 2. 远程调用（指纹可在 remote.json 或首次调用的 stderr 看到）
BB_DAEMON_FINGERPRINT=<64位hex> bridge --daemon-url https://127.0.0.1:61300 \
  --daemon-token <pair token> status --json
```

实现说明：远程 TLS 由独立助手 `bb-remote` 执行（`schannel`，与 `bb-cli` 同目录）；
`bb-cli` 本体不链接 TLS 依赖，避免拖累 `--version` 冷启动目标。打包/分发时需把 `bb-remote(.exe)` 与 `bb-cli` 放在一起。

安全约束：远程 `/rpc` 只认**配对令牌**（本机 daemon.json 管理 token 不可用）；连续失败会触发 429 限流；
`GET /health` 公开但只返回最少信息。

## 18. 执行策略、会话串行与取消（P2）

| 行为 | 说明 |
| --- | --- |
| 等待预算 | Standard 用调用方 `timeoutMs`；FullPage（整页截图/长截图）≥120s；BorrowConfirmation（`tab.borrow`）≥900s；另加 500ms 让扩展先自报 `E_TIMEOUT` |
| 超时取消 | 效果类动作（点击/填写/滚动/导航/emulate/debug 可变子动作等）超时后向扩展发 `cancel` 帧（`params.rpc_id` = 内部 call id，fire-and-forget） |
| 会话串行 | 同一会话的命令串行执行；不同会话并行（daemon 层锁，配合扩展 per-tab 串行） |
| in-flight | 每条转发命令按 callId 登记；请求带 `commandId` 时双键登记；重复 commandId → `E_INFLIGHT_DUPLICATE` |
| cancel | 本地方法 `cancel { rpc_id }`：命中 → `{cancelled:true}` 并通知扩展；未命中/已结束 → `{cancelled:false, reason:"no-inflight"}`；被取消命令回包统一 `E_CANCELLED` |

## 19. 运行日志 / 意图账本 / 探活（P3）

| 能力 | 说明 |
| --- | --- |
| `session.run_log` | 每会话最多 200 条可回放步骤（method/tabId/target/revision/effectState/ok/at），不记录输入值 |
| intent WAL | 副作用命令执行前写 `pending` 意图到 `<home>/intent-wal.jsonl`；结束后写 committed/failed（取消记 failed:E_CANCELLED）；daemon 启动把未终结意图写入 `ledger-snapshot.json` |
| `ledger.request` | `action=status` 返回 pending/counts；`action=resolve,id,note?` 人工确认一条 pending（写 resolve 记录）；非法 action → `E_BAD_ARG` |
| `probe` | 返回扩展实例、count、remote.enabled、pid、home（本地方法，不依赖扩展） |

排障：`ledger-snapshot.json` 出现 pending 说明有命令在崩溃时未完成，核对页面后用 `ledger.request resolve` 关闭。

## 20. Tab 控制权与租约（P4）

同一 tab 上多个会话共享时，用控制权（holder）+ epoch 做乐观并发：

```bash
bridge session control-status --session <id>     # holder/epoch/mode/leaseRemainingMs
bridge session claim-control --session <id> --lease-ms 60000   # 认领/续租
bridge session release-control --session <id>
bridge session control-mode --session <id> --mode shared|open|exclusive
bridge session handoff --session <id> --target <other-session>
```

| 场景 | 结果 |
| --- | --- |
| 无人持有 / 自己是 holder | 获得 / 续租（epoch+1） |
| 他人持有且自己不是 primary | `E_CONTROL_BUSY` |
| 他人持有且自己是 primary | 收回（`preempted`=旧 holder） |
| `expectEpoch` 不匹配 | `E_CONTROL_STALE` |
| 非 holder 释放 | `E_CONTROL_NOT_HELD` |
| 租约到期 | holder 回落到 primary，history 记 `lease_expired` |

## 21. 本地鉴权维护 / 读限流 / 升级交接（P5）

| 能力 | 用法 |
| --- | --- |
| token 轮换 | RPC `daemon.rotate_token` → 新 token 立即生效并原子写 `daemon.json`（响应只给指纹）；旧 token 立刻 401 |
| 鉴权信息 | RPC `daemon.auth_info` → token 指纹（16 hex）、daemon.json 可读/存在、WS 鉴权方式（不返回 token） |
| 读限流 | 默认关闭（与 Node 行为一致）；`BB_RPC_RATE_LIMIT_PER_MIN=<n>` 开启 n 次/分钟/IP，`0`=关闭；超限 429 + `E_RATE_LIMITED` + `retryAfterSeconds`；只限 `/rpc` |
| 升级交接 | RPC `daemon.handover` → 旧 daemon 拉起替代进程并退出；替代进程在 `BB_HANDOVER_WAIT_MS`（30s）内重试 bind 同一端口后接管（重写 daemon.json、新 token） |

注意：交接后会话表是进程内状态，需要重新 `session.start`；扩展会自动重连 WS。

## 22. exec / mcp-install / update（P6）

| 命令 | Rust 行为 |
| --- | --- |
| `exec --file <js>` / `exec --code <js>` | 默认脚本发到当前会话页面执行（`evaluate`），输出 `{result,logs:[]}`；`--sandbox vm|quickjs` 委派产品 Node CLI（`BB_NODE_CLI`/仓库 `cli/bridge.mjs`，`BB_NODE` 指定 node） |
| `mcp-install [--client a,b|all] [--dir <dir>]` | 30 个客户端：JSON（25）+ TOML（codex/grok）+ YAML（goose/hermes）+ DSH；`installed/already/conflict/updated/skipped/error`；无写权限 skipped |
| `update [state|latest|check|auto|verify|stage|install|rollback|apply|fetch] [--source <url|path>] [--key <file>]` | 读 `<home>/update-state.json`；`latest/check` 读清单；`verify` 校验 artifact bytes/sha256 + hmac-sha256 签名 + **ed25519 清单签名**（内置产品公钥或 `--key <pem>`，由 `bb-remote ed25519-verify` 执行）；`stage` 校验后复制到 `<home>/update-cache` 并写 `update-stage.json`；`install --from <zip|tar.gz> [--dest <dir>] [--manifest <json>] [--no-restart]` 解包+备份替换+写 `.rollback/<stamp>/install.json`；`rollback <backupDir>` 恢复；`apply` 从 stage 安装；`fetch` 下载/缓存清单 |

升级示例（本地归档）：

```bash
bridge update install --from dist/bridgedeck-win32-x64.zip --dest "C:\\BridgeDeck" --manifest release.json
bridge update rollback "C:\\BridgeDeck\\.rollback\\<stamp>"
```

## 23. recipe 草稿与审批（P7）

```bash
bridge recipe draft --name demo --session <id> [--limit N] [--max-steps N]  # 从 run log 生成草稿
bridge recipe list
bridge recipe show demo --json
bridge recipe approve demo --confirm-human   # 绑定 stepsHash/contentHash，24h 过期
bridge recipe rm demo
```

draft 规则（与 Node `recipe-draft.mjs` 一致）：navigate/reload/back/forward 全回放；click/hover/focus
需要 selector/text/name 目标；fill/press/select/drag/wheel 等需要输入值 → 跳过并说明原因。
存储：`<home>/recipes/<name>.json`；草稿默认 `approved:false`，不可执行。

`recipe run`（Rust 本地最小引擎）：

```bash
bridge recipe run demo --dry-run                      # 只预览（不触达 daemon）
bridge recipe run demo --session <id> --param user=alice
bridge recipe run demo --session <id> --max-steps 20
```

- 只读步骤（observe/read/extract/wait…）免审批；含副作用步骤必须 `approve --confirm-human`；
- 审批链：未审批 `E_RECIPE_NOT_APPROVED`、过期 `E_RECIPE_EXPIRED`、审批后变更 `E_RECIPE_CHANGED`；
- 参数：步骤里的 `{{key}}` 用 `--param key=value` 替换（多个用逗号分隔）；
- 运行产物：`<name>.run.json`（marker）、`<name>.report.json`（逐步结果，失败即停）；并发运行 `E_RECIPE_BUSY`。

## 24. recipe diff / 原子 --out / cooperate settle（P7 收尾）

| 能力 | 用法 |
| --- | --- |
| recipe 步骤 diff | `bridge recipe diff old.json new.json [--json]` → added/removed/changed/same |
| VOM diff | `bridge recipe diff old.txt new.txt` → 结构化树 diff（ref 匹配；added/removed/changed/moved；无 ref 退回行级） |
| recipe 校验 | `bridge recipe validate <name|--file f.json>` → 结构错误（E_INVALID_PARAMS）/warning（未知字段等） |
| 原子输出 | `bridge recipe draft ... --out file.json` 先写临时文件再 rename；目标存在需 `--overwrite` |
| 只读 settle 重试 | `bridge cooperate sync` 遇到 cooperation_sync_required / operation_settling / document_changed 自动退避重试（最多 3 次） |

## 25. daemon 自动拉起与单实例（P0 收尾）

- Rust CLI 首次业务调用会自动拉起同目录的 `bb-daemon`（≤3s 等待 `daemon.json`）；`BB_AUTO_START=0` 可关闭；`--daemon-url` 远程模式不会本地拉起。
- daemon 启动先拿 `<home>/daemon.lock` 文件锁；已有 daemon 时后到者**安静退出**（exit 0，不覆盖 `daemon.json`）；升级 handover 时用 `BB_HANDOVER_WAIT_MS` 在预算内等旧进程释放。
- Windows 上自动拉起用显式句柄继承列表（只继承 NUL），因此 `bb-cli ... | cat` 不会被子 daemon 的管道句柄挂住。
- 协作上下文：`cooperate sync` 返回的 `context_id` 由 daemon 记录；动作携带 `context` 时按 session/tab/epoch 校验，控制权变更后旧 context 失效（`E_CONTROL_CONTEXT_INVALID`）。

## 26. 升级状态机与 daemon 周期检查（P0.2）

- 升级记录：`<home>/update-state.json`（stage/result/recovery/skipReason/error）；`bridge update state` 可查看；同一目标版本失败后 **6 小时**内不自动重试。
- 安装语义：目录不可写 → skip（`not_writable`）；替换后 CLI 在 **20s** 内确认新 daemon `pid` 变化且 `/health` 通过；失败自动回滚文件并尝试重启旧版本，`recovery=restored{daemonServing}`。
- daemon 检查：默认每 **30 分钟**读取发布清单并原子写 `<home>/update-check.json`；可用 `BB_UPDATE_CHECK_INTERVAL_MS`（测试/调试）、`BB_UPDATE_MANIFEST_URL`（清单源）、`BB_AUTO_UPDATE=off`（关闭自动升级候选）控制。
- 自动安装资格（缓存里 `auto.eligible`）：daemon 为 CLI detach 启动（`BB_DAEMON_DETACHED=1`）+ 安装目录可写 + 无活跃 session + 未在失败冷却期；资格满足时 daemon 会**下载产物并调用 `bb-cli update install`**（CLI 负责 sha256/替换/20s handover/回滚），失败写 failed 记录触发 6h 冷却；`BB_AUTO_INSTALL=off` 可退化为只检查。
- 防重入：`update-state.json` 中 10 分钟内存在 `in_progress` 记录时，daemon 跳过本次自动安装。
- CLI 提示：存在更新版本时，人类输出命令会在 stderr 打印一行提示（`--json`/`--quiet` 不打印）。

## 27. 租约仲裁：排队与抢占（P7 深度）

- `session.claim_control` 支持可选参数：
  - `queue: true`：他人持有时不报 `E_CONTROL_BUSY`，进入该 tab 的 FIFO 等待队列（响应带 `queued=true`、`queuePosition`；等待 60s 后惰性过期）。
  - `preempt: true`：显式抢占（缺省只有 primary 会话能抢占）。
- 控制权释放路径统一仲裁：`release` / `handoff` / 租约 `lease_expired` / 持有者 `session_detached` 时，自动把控制权授予队首（`epoch+1`、history 记 `granted`、响应带 `grantedTo`）。
- `status`/`control.view` 暴露 `waiters`（session/priority/position）、`holderPriority`、`leaseRenewals`、`leaseExpiresAt`；epoch 变化会让旧 `context` 失效（需重新 `cooperate sync`）。
- 仲裁 v2 可选参数：`priority`（高者优先/可抢占低优先级）、`queueTimeoutMs`（排队超时，缺省 60s）、`leaseMs`（上限 30 分钟，重复 claim 计 `leaseRenewals`）。
- `bb-remote` 已改为 rustls（跨平台），仍保持 TOFU 指纹 pin：首次连接会打印 `sha256:` 指纹，固定后校验 `BB_DAEMON_FINGERPRINT`。

## 28. recipe runner 深度（P7 续）

- 步骤级可选字段：
  - `when: {param, equals|notEquals|exists|truthy}` 或 `{always}`：不满足则跳过（计入 report.skipped）。
  - `onError: stop|continue|retry` + `retries: 0..3`：retry 重试同一步；continue 记录失败但继续后续步骤。
  - `expect: {ok?, field?/equals?, resultContains?, maxDurationMs?}`：成功响应校验，失败码 `E_EXPECT_FAILED`。
- `--sync`（或 recipe 的 `policy.sync=true`）：按 `policy.segmentSize`（或 `--segment-size N`，默认整段）分段；每段先 `observe` 同步 + `plan` 预检（每段一次），再执行段内步骤；plan/步骤遇到 BSK 漂移码（`document_changed`/`ref_not_found`/`E_STALE_REF` 等）时重新 observe 重试，最多 2 次。
- report 的 `segments` 为成功预检的段数；`plan` 结果当前只用于预检，不改写步骤参数。
- report 新增 `skipped`/`retries`/`sync`；`ok` 以是否有 stop 级失败为准（continue 的失败不终止 recipe）。


## 29. 命令队列/WAL/run_log 深度（P0 续）

- 会话队列：同会话串行；可选 `priority`（0-9，高者先，同优先级 FIFO）；背压上限 `BB_SESSION_QUEUE_MAX`（缺省 256），超出返回 `E_QUEUE_FULL`。
- intent WAL：启动对账后自动 compact（只保留 pending）；损坏行跳过；崩溃恢复用 `ledger.request {action:"status"|"resolve"}`。
- run_log：失败命令也记录（`ok:false`、`effectState:"failed"`）；每会话容量 `BB_RUN_LOG_CAP`（缺省 200）。

## 30. local_auth 生命周期与协议协商（P0 收尾）

- 配对/设备过期：`prune()` 清理过期项并**立即持久化**到 `devices.json`/`pairings.json`；auth 查询（`find_secret_by_key_id`/`has_token`）也按过期时间拒绝。
- 吊销：`pair.revoke {deviceId|code|token}`；按 token 时先匹配 pairing token，再匹配 device token hash。
- 协议协商：daemon.json 声明 `protocolVersion:"2.0"` 与 `features`（context-v1/lease-v2/queue-v1/run-log-failed）；CLI 遇到非 2.x 声明会拒绝并提示升级/重启 daemon；无声明（旧 Node daemon）按兼容处理。

## 31. 发布物命名规范（2026-12-02）

- 规则：发布的产品代码注释与 md 文档不得出现内部参考实现名称或中性替代词（大小写不敏感的 BSK / BrowserSkill / browser-skill / 参考实现 / 上游实现）；注释只描述功能与行为。
- 校验：`node tools/product-name-check.mjs`（扫描发布范围，0 命中才通过）；已接入 `node tools/migration/release-check.mjs` 的 `product-names-clean` 阻塞项。
- 范围：crates/cli/lib/mcp/extension/apps 的注释与字符串、根 README/AGENT_INSTALL、protocol、extension、docs/releases、docs 根下的产品文档，以及随包发布的 tools 脚本。
- 内部迁移/审计/对比/参考实现资料（docs/analysis、docs/comparison、docs/BSK-*、MIGRATION/PARITY/PHASE 等）与开发工具不随 npm 包发布（见 `.npmignore`）。
