# soak-72h 监护记录

- 计划：`--requests=2000 --concurrency=32 --seconds=259200 --max-rps=200 --sample-every-sec=600`
- 阈值：failures > 0，或 handles 比首次采样 +48 以上，或 threads 比首次采样 +8 以上，或进程退出但无 `soak-72h.json`
- 采样节奏：每 30 分钟一次；`soak-running.json` 存在 = 在跑

| 时间 | elapsedSec | requests | failures | handles | threads | wsMiB | soak-running | 状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-01 18:58:48 | - | - | - | 78 | 1 | 6.95 | 在 | RUNNING |
| 2026-12-01 19:28:49 | 1800 | 360003 | 218430 |  |  |  | 不在 | BREACH - failures=218430 (>0) |

> BREACH：failures=218430 (>0)。已按约定停止 soak（不自动重试），证据见 soak-72h.breach.json。


## 中止记录（2026-12-01 19:32）

- 19:08:28（soak 第 708 秒）：bb-daemon 进程消失，audit 日志停在一条成功的 `status` 调用，无 shutdown/panic 记录；此后所有 RPC 返回 status=0（连不上），failureSamples 全部 `atSec=708`。
- 19:26:41 最后一次检查点：elapsedSec=1800，requests=360003，failures=218430，`soak-running.json` 已被外部删除（脚本自身只在跑完时才删）。
- 同一时段（19:07–19:16）仓库内有并发 gate 在跑（daemon-matrix / concurrency-gate / diff-daemon / startup-floor 产物时间戳），其中 `tools/migration/gate.mjs` 的 `daemon-soak-short` 步骤会跑同一个 `daemon-soak.mjs`，复用硬编码的 `soak-running.json`，跑完即删除 —— 与本轮长跑标记被删吻合。
- 19:28:49 监护脚本判定 BREACH（failures>0），写入 soak-72h.breach.json；因当时 pidfile 已被删、nodePid 取不到，taskkill 未执行。
- 19:32 人工 `taskkill /PID 29600 /T /F` 停止 soak 进程树（按"立即停止、不重试"约定）。未生成最终 soak-72h.json；progress/日志/审计日志全部保留。

| 时间 | elapsedSec | requests | failures | handles | threads | wsMiB | soak-running | 状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-01 19:32 | 1800 | 360003 | 218430 | 78 | 2 | 6.96 | 不在 | STOPPED - 人工停止（failures>0 已中止，未跑满 72h） |
## 第 2 轮（重跑）开始：2026-12-01 20:52（soak pid 36040，daemon pid 26680）

上一轮（19:32 中止）证据已另存为 soak-72h.attempt1.*，原文件保留。
| 2026-12-01 20:53:17 | 1800 | 360003 | 218430 | 78 | 1 | 7.15 | 在 | BREACH - failures=218430 (>0) |

> 更正：上一行是误判 —— 1800s / 218430 来自第 1 轮残留的 progress 文件，本轮启动约 40 秒、还没写出自己的检查点。已在监护脚本加入"进度文件修改时间必须晚于本轮启动时间"的校验，同类误判不会再发生。本轮无有效样本。

> BREACH：failures=218430 (>0)。已按约定停止 soak（不自动重试），证据见 soak-72h.breach.json。

| 2026-12-01 20:54:30 | 1800 | 360003 | 218430 | 78 | 4 | 6.65 | 在 | BREACH - failures=218430 (>0) |

> BREACH：failures=218430 (>0)。已按约定停止 soak（不自动重试），证据见 soak-72h.breach.json。

| 2026-12-01 20:55:27 | - | - | - | 78 | 4 | 6.76 | 在 | RUNNING |

## 第 3 轮（重跑 2）开始：2026-12-01 20:55（soak pid 30948）；已挪走第 1 轮残留 progress，守护脚本增加轮次校验

| 时间 | elapsedSec | requests | failures | handles | threads | wsMiB | soak-running | 状态 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 2026-12-01 21:05 | 602 | 120000 | 92290 | 78 | 4 | 6.76 | 在 | BREACH - failures=92290（daemon 第 152 秒即消失，首失败约 141s） |

> 第 3 轮已按约定立即停止（21:06 人工 taskkill 掉 soak 30948 与其子进程、监护 49616）。本轮无 72h 结论。完整诊断见 soak-72h.diagnosis.md：空载实例同样被静默终结，指向本机奇安信天擎终端管控，非泄漏、非脚本逻辑。