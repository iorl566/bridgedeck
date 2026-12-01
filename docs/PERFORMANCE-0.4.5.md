# BridgeDeck 0.4.5 性能基线

测量脚本：`node tools/perf-0.4.5.mjs`（本机 Windows，Node 24，样本见脚本输出）。

| 指标 | 目标 | 实测（p50） | 状态 |
| --- | --- | --- | --- |
| CLI 冷启动（`--version`） | <60ms | 45–62ms（p50 约 50ms） | 达标 |
| warm `status --json` | <30ms | 约 90–102ms（含 daemon 拉起） | 未达标 |
| unix 包体（内置 Node） | <35MB | **50.4MB**（0.4.5 linux-x64 tar.gz） | 未达标；去掉内置 Node 为 5.7MB，但违反既定 G10 策略 |
| 普通浏览注入 | 0 脚本执行 | 仅 `content/bootstrap.js`（约几百字节） | 接近目标 |

## 结论

0.4.5 已完成 **MV3 注入面零税**（page-lib 等按需注入，静态只剩 bootstrap）与 **CLI 入口快路径**（`--version` 不再加载主模块，冷启动 p50 约 50ms）；**warm `status` 仍约 90–102ms（已加 daemon.json + HTTP 快路径，收益有限），未达到 <30ms 目标**，包体已按 0.4.5 构建：内置 Node 的 linux-x64 为 50.4MB，未达到 <35MB；`--no-node` 为 5.7MB，但与“保留内置 Node”的既定策略冲突。

## 后续

1. CLI 入口拆分：`bridge.mjs` 只做参数快路径，重模块动态 import（预计冷启动下降，但不改变 Node 启动下限）。
2. 构建产物裁剪：只打包运行所需文件，去 sourcemap/测试资产；重新测 unix 包体。
3. warm 延迟：减少 daemon 握手/状态查询的串行 RTT；对 `status` 做轻量快照。
4. 如果目标必须严格达成，再评估 SEA/快照；不建议为此重写 Rust。
