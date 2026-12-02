# BridgeDeck 0.4.5 性能基线

测量脚本：`node tools/perf-0.4.5.mjs`（本机 Windows，Node 24，样本见脚本输出）。

| 指标 | 目标 | 实测（p50） | 状态 |
| --- | --- | --- | --- |
| CLI 冷启动（`--version`） | <60ms | 45–62ms（p50 约 50ms） | 达标 |
| warm `status --json` | <30ms | 约 90–102ms（含 daemon 拉起） | 未达标 |
| unix 包体（内置 Node） | <35MB | **50.4MB**（旧构建口径，见下方更正） | 待复核；实测 0.4.5 linux 发布物为 **5.41 MiB 且不含 node** |
| 普通浏览注入 | 0 脚本执行 | 仅 `content/bootstrap.js`（约几百字节） | 接近目标 |

## 结论

0.4.5 已完成 **MV3 注入面零税**（page-lib 等按需注入，静态只剩 bootstrap）与 **CLI 入口快路径**（`--version` 不再加载主模块，冷启动 p50 约 50ms）；**warm `status` 仍约 90–102ms（已加 daemon.json + HTTP 快路径，收益有限），未达到 <30ms 目标**。

### 包体口径更正（Phase 0 实测，2026-12-01）

原文"内置 Node 的 linux-x64 为 50.4MB"与仓库现有发布物不符，实测：

| 发布物 | 实测 | 是否含 Node |
| --- | --- | --- |
| `dist/BridgeDeck-cli-0.4.5-linux-x64.tar.gz` | **5.41 MiB**（789 项，解压约 15.15 MiB） | **不含** `bin/node` |
| `dist/BridgeDeck-cli-0.3.4-win32-x64.zip` | **39.32 MiB**（786 项） | 含 `bin/node.exe` 89.59 MB 未压缩 |

结论修正：**linux 形态已经满足 core ≤20MB**（5.41 MiB），"包体未达标"只对**内置 Node 的 win32 形态**成立（39.32 MiB）。
原文 50.4MB 疑为更早构建或不同打包口径，需在 Phase 5 重新以构建产物为准登记。
复现：`node tools/migration/baseline.mjs --json`（见 `reports/phase0/baseline.md` §6）。

## 后续

1. CLI 入口拆分：`bridge.mjs` 只做参数快路径，重模块动态 import（预计冷启动下降，但不改变 Node 启动下限）。
2. 构建产物裁剪：只打包运行所需文件，去 sourcemap/测试资产；重新测 unix 包体。
3. warm 延迟：减少 daemon 握手/状态查询的串行 RTT；对 `status` 做轻量快照。
4. 如果目标必须严格达成，再评估 SEA/快照；不建议为此重写 Rust。
