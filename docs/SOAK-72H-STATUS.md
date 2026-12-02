# 72h soak 状态（2026-12-02）

> 结论：**没有在本机跑满 72h；不是代码/脚本问题，而是 `bb-daemon.exe` 被外部安全软件静默终结。**
> 本轮补齐了此前诊断中发现的脚本缺陷，并给出可复跑的恢复步骤；在解决白名单前，重复启动只会重复失败。

## 1. 历史尝试（2026-12-01，证据保留）

| 轮次 | 启动 | daemon 消失 | 存活 | 结果 |
| --- | --- | --- | --- | --- |
| 1 | 18:56:30 | 19:08:28 | 708 s | failures 218,430 / 360,003 |
| 2 | 20:52:36 | 20:53:18 | 42 s | 监护脚本误判（progress 残留） |
| 3 | 20:55:14 | 20:57:46 | 152 s | failures 92,290 / 120,000 |
| 镜像（stderr 实时落盘） | 21:23:04 | ~21:35 | ~12 min | 600s 前 0 失败、句柄 78/线程 2/RSS 7.1MiB，随后静默消失 |
| 空载对照 | 21:09 起 | 同样消失 | 约 15 min | 无流量也死 → 非负载触发 |

共同点：audit 日志停在一条成功的 status 调用（无 shutdown 记录）；daemon stderr 无 panic；
空载也死。诊断结论：本机 **奇安信天擎** 终端管控的 `TerminateProcess`（详见
`reports/phase3/soak-72h.diagnosis.md`）。

**指标层面**：所有存活样本 handles 恒 78、threads 2–4、RSS 6.4–7.1 MiB，**未见泄漏迹象**；
但样本最长 12 分钟，`fullSoak=false`，不能据此宣称 72h 通过。

## 2. 本轮修复：运行标记不再被短跑覆盖

诊断中记录的脚本缺陷已修：

- `tools/migration/daemon-soak.mjs` 新增 `--running-marker=<path>`；
- `tools/migration/gate.mjs` 的 `daemon-soak-short` 改用
  `--running-marker=reports/gate/soak-running.json`；
- 长跑仍使用 `reports/phase3/soak-running.json`，`release-check` 读取逻辑不变；
- 这样 gate 短跑不会再删除长跑的"运行中"标记。

## 3. 现在怎么跑满 72h

前置条件（按优先级）：

1. 让 IT 把 `D:\浏览器桥\target\release\bb-daemon.exe`（及其 `.tmp` 审计目录写入）加入
   天擎/终端管控白名单；或
2. 在未安装终端管控的干净机器上运行；或
3. 用一台长稳测试机（Linux/Windows 均可）跑同一脚本。

命令（72h，限速 50 rps，10 分钟采样一次，断点进度落盘）：

```powershell
node tools/migration/daemon-soak.mjs --seconds=259200 --max-rps=50 `
  --sample-every-sec=600 `
  --out=reports/phase3/soak-72h.json `
  --progress=reports/phase3/soak-72h.progress.json `
  --running-marker=reports/phase3/soak-running.json
```

中断后用同一命令重跑即可（progress 文件可用于判断上次跑到哪里）；跑满后
`fullSoak` 才会由 `--seconds>=259200` 置 true，报告写入 `reports/phase3/soak-72h.json`。

## 4. 本机现状核验（2026-12-02 复测）

- 本轮启动了一个**空载 daemon 探针**（`.tmp/idle-daemon-probe`，release 二进制，无任何流量）：
  - 启动 10:04:04，**10:05:57 消失（存活 113 秒）**；
  - stderr 只有启动 4 行，**没有任何 shutdown/panic/error**；
  - 与 2026-12-01 的 42s/152s/708s 空白死亡现象一致 → 外部 `TerminateProcess` 仍在。
- 在该现象被白名单/干净机器解决前，**不把 72h 记入验收**，也不会重复无意义的重跑。
- 已运行的 90 分钟长稳（6,504,133 请求 / 0 失败 / 句柄稳定）仍是可靠的短稳证据，
  但不要当成 72h soak。

## 5. 证据文件

- `reports/phase3/soak-72h.diagnosis.md`（失败原因与对照实验）
- `reports/phase3/soak-72h.monitor.md`、`soak-72h.attempt1.*`
- `reports/phase3/daemon-soak.json`（缩短版门禁证据）
- `.tmp/idle-daemon-probe/`（本轮空载探针）
