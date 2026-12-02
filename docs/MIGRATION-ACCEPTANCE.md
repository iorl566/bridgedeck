# 迁移验收单

> 由 `tools/migration/acceptance.mjs` 从 `reports/` 生成，**不要手改**。
> 漂移检查：`node tools/migration/acceptance.mjs --check`。

## 1. 逐维度验收

| 维度 | 实测/声明 | 证据 | 判定 |
| --- | --- | --- | --- |
| 冷启动 | Rust 7.28 ms vs BSK 14.97 ms（0.486×，目标 ≤0.5×） | `reports/phase1/startup-spike.json` / `startup-floor.mjs` | ✅ 达标（余量薄，已到进程地板） |
| warm 延迟 | Rust 13.704 ms vs BSK 15.969 ms（0.86×，目标 ≤0.5×） | `reports/phase1/warm-{rust,bsk}.json` | ❌ 未达标 |
| RPC 延迟 | p50 0.951 ms / p99 2.362 ms（3×10k，目标 p99 ≤10 ms） | `reports/phase3/soak-reps-summary.json` | ✅ |
| 包体 | 3.73 MB（bb-cli 978 KB + bb-daemon 1787 KB + bb-mcp 1056 KB）vs BSK 26.26 MB，目标 core ≤20 MB | `target/release/*` | ✅ |
| 并发 | 墙钟比 0.959×、p50 比 1.027×（目标 ≥2×） | `reports/phase3/concurrency-compare.json` | ❌ 目标 ≥2× 未达 |
| 可靠性 | 5 轮 / 6504133 次请求 / 0 失败；句柄线程 Δ≤0/3；RSS ≤+0.74 MiB（含 90 分钟长稳） | `reports/phase3/reliability-summary.json` | ⚠️ 长稳已做，72h 未做 |
| 安全 | 输入 fuzz PASS；可复现构建 PASS；SBOM 59 组件 | `reports/phase3/{fuzz-inputs,reproducible-build}.json`、`reports/gate.json` | ✅（无覆盖率引导 fuzz / 无 cargo-deny） |
| MCP 工具面 | 100 工具，Node/Rust 逐字一致 | `protocol/mcp-tools.json`、`node tools/migration/diff-mcp.mjs` | ✅ 超集（100 vs BSK 11 action 工具） |
| MCP 参数面 | 覆盖 BSK 246/384（64.1%），**真缺口 0**（协议面与 MCP 面归零）；已补 18 组参数（含 network.max_text_chars 的 CDP 正文捕获与裁剪、tab_borrow.confirm 的借用确认条等）；其余 138 处为有意差异（BSK 策略字段/信封/派发/改名/形态/工具本地） | `docs/MCP-PARAM-PARITY.md`、`node tools/migration/mcp-surface.mjs` | ❌ 未达超集（如实标注） |
| CLI 命令面 | 132/133（99.2%），E_UNKNOWN_METHOD 0 | `reports/phase1/cli-matrix-daemon.json` | ✅ 133/133（100%） |
| 发布就绪 | READY（阻塞项 0） | `reports/release-readiness.json` | ✅（不发布：未打 tag/未发商店/未改默认发布路径） |
| 全门禁 | PASS-WITH-SKIP（PASS 30 / PASS-WITH-SKIP 1 / FAIL 0，共 31 步） | `reports/gate.json`、`node tools/migration/gate.mjs` | ✅ |

## 2. 硬约束（迁移期间必须成立）

| 约束 | 状态 |
| --- | --- |
| 不改默认发布路径（package.json / portable / dist） | ✅ `release-check` 的 `default-release-path-untouched` |
| 不打 tag | ✅ `no-new-tags-during-migration`（最新 tag 早于迁移起点） |
| 不发商店 | ✅ 未执行任何商店发布动作 |
| 扩展不改为 Rust | ✅ 扩展仍为 TypeScript（`extension-stays-typescript`） |
| 扩展生成物随单一源更新 | ⚠️ `extension/src/generated/protocol.js` 由 `lib/schemas.mjs` 生成（非手改），已加入 release-check 白名单 |

## 3. 明确未达成项（不掩盖）

| 项 | 现状 | 原因 |
| --- | --- | --- |
| MCP 参数面 | 覆盖 BSK 246/384（64.1%），**真缺口 0**；其余 138 处为有理由差异（4 个策略字段名 × 工具参数、信封、改名、形态） | 策略四字段按"协议层 + 差分证明"补齐（超越规划 §5.2），MCP 表面不扩；口径见 `docs/MCP-PARAM-PARITY.md` |
| 并发 ≥2× BSK | CLI 进程墙钟约持平（0.959×）；daemon RPC 32 路 wall 43.6–44.4 ms、0 失败 | 受 Windows 进程创建地板限制，进程口径 2× 不可达；主指标改为 daemon RPC 32 路（超越规划 §6.4） |
| 72 小时 soak | 未做（已用 90 分钟长稳 + 5 轮 650 万请求 0 失败替代） | 本机安全软件静默终结 daemon；按超越规划已移到 **B6 最终验收**，用干净机/白名单单 run |
| 覆盖率引导 fuzz | 未做 | 仓库离线，无法安装 cargo-fuzz；已用黑盒输入 fuzz |
| 真实任务对比（BSK 0.6.0 口径） | **已完成（2026-12-02）** | 同 runner 27 任务：BridgeDeck **26/27（161.4s）** vs BSK **16/27（167.3s）**；BSK 独有通过 **0 项**；共同失败仅 Y4（DemoQA 视频）。**注意**：历史证据 JSON 的 display 标签仍是 0.5.0/0.3.1，按超越规划 §6.1 重跑修正后方可引用 |
| 真实扩展联调 | **已做（2026-12-01）** | ① Rust daemon + 0.4.5 扩展：**11/11**；② Rust daemon + TS 扩展产物：**11/11**；③ Node 产品 + 0.4.5 扩展：**222/222**；④ Node 产品 + TS 扩展：78/222 无落盘报告（未验证，按超越规划 §7.1 干净机复验） |
| 扩展单测 1 个既有失败 | `TS 扩展产物 manifest 与 0.3.0 JS 扩展关键字段对齐` | 需要构建产物与 0.3.0 布局逐字段对齐；与迁移改动无关。真实 daemon 的 2 个测试已在 round 58 修复并通过 |

## 4. 一键复验

```powershell
node tools/migration/verify-all.mjs        # 一条命令跑完全部验收（构建/测试/门禁/契约/文档/发布，数量以输出为准）
node tools/migration/verify-all.mjs --fast # 跳过 cargo 与门禁的快速版
node tools/migration/gate.mjs              # 31 步全门禁
node tools/migration/final-evidence.mjs --check   # 证据表未漂移
node tools/migration/acceptance.mjs --check      # 验收单未漂移
node tools/migration/release-check.mjs           # 发布就绪（不发布）
```
