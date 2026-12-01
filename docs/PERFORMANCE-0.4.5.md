# BridgeDeck 0.4.5 性能基线

测量脚本：`node tools/perf-0.4.5.mjs`（本机 Windows，Node 24，样本见脚本输出）。

| 指标 | 目标 | 实测（p50） | 状态 |
| --- | --- | --- | --- |
| CLI 冷启动（`--version`） | <60ms | 86–101ms | 未达标 |
| warm `status --json` | <30ms | 约 141ms（首次含 daemon 拉起） | 未达标 |
| unix 包体 | <35MB | 0.3.x 构建约 5.6MB（tar.gz）；Windows zip 约 41MB | 需按 0.4.5 重新打包确认 |
| 普通浏览注入 | 0 脚本执行 | 仅 `content/bootstrap.js`（约几百字节） | 接近目标 |

## 结论

0.4.5 已完成 **MV3 注入面零税**（page-lib 等按需注入，静态只剩 bootstrap），但 **Node 冷启动与 warm 延迟未达到目标**。原因主要是 CLI 入口顶层 import 与 Node 进程启动成本；包体需要按 0.4.5 重新构建后测量。

## 后续

1. CLI 入口拆分：`bridge.mjs` 只做参数快路径，重模块动态 import（预计冷启动下降，但不改变 Node 启动下限）。
2. 构建产物裁剪：只打包运行所需文件，去 sourcemap/测试资产；重新测 unix 包体。
3. warm 延迟：减少 daemon 握手/状态查询的串行 RTT；对 `status` 做轻量快照。
4. 如果目标必须严格达成，再评估 SEA/快照；不建议为此重写 Rust。
