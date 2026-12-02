# 迁移最终证据表（自动生成）

> 本文件由 `tools/migration/final-evidence.mjs` 从 `reports/*.json` 生成，**不要手改**。
> 漂移检查：`node tools/migration/final-evidence.mjs --check`。表内数字来自下列报告文件（各报告自带 generatedAt）。

| # | 维度 | 实测 | 证据报告 | 复现命令 | 判定 |
| --- | --- | --- | --- | --- | --- |
| 1 | 冷启动 p50 | Rust 7.28 ms vs BSK 14.97 ms（**0.486×**，余量 0.21 ms） | reports/phase1/startup-spike.json | `node tools/migration/startup-spike.mjs --n=40` | ✅ |
| 2 | 启动地板 | 最小 Rust hello 13.05 ms vs bb-cli 12.86 ms（差 -0.19 ms，AT-FLOOR） | reports/phase1/startup-floor.json | `node tools/migration/startup-floor.mjs --n=30` | ✅ |
| 3 | warm 命令 p50 | Rust 13.7 ms vs BSK 15.97 ms（**0.86×**） | reports/phase1/warm-rust.json / warm-bsk.json | `node tools/migration/warm-rust.mjs` + `warm-bsk.mjs` | ❌ 未达 0.5× |
| 4 | RPC 延迟（p50/p99） | p50 0.951 ms / p99 2.362 ms（3×10k；Node 同口径 p50 1.161 ms，比值 0.819×） | reports/phase3/soak-reps-summary.json | `node tools/migration/daemon-soak.mjs --node-too` ×3 | ✅ |
| 5 | 包体（Rust core） | 3.73 MB（bb-cli 978 KB + bb-daemon 1787 KB + bb-mcp 1056 KB）vs BSK 26.26 MB | target/release/* | `cargo build --release -p bb-cli -p bb-daemon -p bb-mcp` | ✅ |
| 6 | 并发（N=32） | 墙钟比 **0.959×**、单进程 p50 比 1.027×；双方失败 0/0 | reports/phase3/concurrency-compare.json | `node tools/migration/concurrency-compare.mjs` | ❌ 目标 ≥2× 未达 |
| 7 | 可靠性（累计） | 5 轮 / 6504133 次请求 / 失败 0；句柄线程 Δ ≤ 0/3；RSS ≤ +0.74 MiB；含 90 分钟长稳 | reports/phase3/reliability-summary.json | `node tools/migration/reliability-summary.mjs` | ✅ 72h 未做 |
| 8 | 安全（fuzz / 可复现） | 输入 fuzz PASS（120 组 argv，panic 0）；可复现构建 PASS（3 个二进制逐字节比对） | reports/phase3/fuzz-inputs.json + reproducible-build.json | `node tools/migration/fuzz-inputs.mjs` + `reproducible-build.mjs` | ✅ |
| 9 | MCP 工具契约 | 100 工具，schemaHash `636fe0a02d1c…`（Node/Rust 逐字一致） | protocol/mcp-tools.json | `node tools/migration/diff-mcp.mjs` | ✅ |
| 10 | MCP 启动 / RSS | 启动 14.49 ms vs Node 127.17 ms（**0.11×**）；RSS 7.64 vs 59.47 MiB | reports/phase2/mcp-bench.json | `node tools/migration/mcp-bench.mjs` | ✅ |
| 11 | CLI 命令面（带 daemon） | 132/133（99.2%），E_UNKNOWN_METHOD 0，意外不一致 0 | reports/phase1/cli-matrix-daemon.json | `node tools/migration/diff-cli-matrix-daemon.mjs` | ✅ |
| 12 | 发布就绪（不发布） | READY（阻塞项：无） | reports/release-readiness.json | `node tools/migration/release-check.mjs` | ✅ |

## 未达标 / 未验证项（如实列出）

| 项 | 现状 | 原因 |
| --- | --- | --- |
| MCP 参数面超集 | BSK 384 参数覆盖 207（53.9%） | 100 个 BSK 策略字段刻意不抄；27 个真缺口需扩既有工具 schema（产品决策） |
| 72 小时 soak | 未做（以小时级长稳代替） | 单会话无法连续运行 72h；已用多轮 10k + 长稳累计 |
| 覆盖率引导 fuzz | 未做 | 仓库离线，无法安装 cargo-fuzz；已用黑盒输入 fuzz |
| 并发 ≥2× BSK | 实测约持平 | BSK 无并发压测口径；受进程启动地板限制 |
| 真实扩展联调 | 未在本机加载扩展实测 | 需要浏览器加载扩展；已改为"按扩展源码逐帧核对 + mock 按真实帧形状" |
| CLI 4 个命令 | exec / install-skill / mcp-install / update 未实现 | 独立子系统（JS 执行器、配置写入、更新器），硬做会变假实现 |

## 复现全部证据

```powershell
node tools/migration/gate.mjs                    # 全门禁（含多数步骤）
node tools/migration/startup-spike.mjs --n=40    # 冷启动 vs BSK
node tools/migration/startup-floor.mjs --n=30    # 启动地板
node tools/migration/warm-rust.mjs               # warm 延迟
node tools/migration/mcp-bench.mjs               # MCP 启动/RSS
node tools/migration/concurrency-compare.mjs     # 并发
node tools/migration/daemon-soak.mjs --node-too  # RPC + 泄漏
node tools/migration/reliability-summary.mjs     # 可靠性汇总
node tools/migration/reproducible-build.mjs      # 可复现构建（较慢：两次 release 构建）
node tools/migration/release-check.mjs           # 发布就绪（不发布）
```
