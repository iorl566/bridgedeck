# soak-72h 失败诊断（2026-12-01）

结论先说：**不是泄漏、不是脚本逻辑问题，是 bb-daemon.exe 进程在这台机器上被外部静默终结**；
只要该进程活不过 10–30 分钟，72h soak 在这台机器上跑不满。最可能的执行者是本机安装的
**奇安信天擎（QI-ANXIN Tianqing）终端管控**。

## 一、现象

| 轮次 | 启动 | daemon 消失 | 存活 | 首失败 | 结果 |
| --- | --- | --- | --- | --- | --- |
| 1（官方脚本） | 18:56:30 | 19:08:28 | 708 s | 708 s | failures 218,430 / 360,003；19:32 人工停止 |
| 2（官方脚本） | 20:52:36 | 20:53:18 | 42 s | — | 被监护脚本误判中止（旧 progress 残留），无有效样本 |
| 3（官方脚本） | 20:55:14 | 20:57:46 | 152 s | 约 141 s | 602 s 时 failures 92,290 / 120,000；立即停止 |
| 镜像（同一逻辑 + 落 daemon stderr） | 21:23:04 | 约 21:35 | 约 12 min | — | 600 s 前 0 失败、句柄 78/线程 2/RSS 7.10 MiB，随后静默消失 |

三次消失的共同点：

- audit 日志（`.tmp\daemon-soak-*\audit\*.jsonl`）**停在一条成功的 status 调用**，没有 shutdown 记录；
- daemon 自己的 **stderr 没有任何 panic / error**（镜像轮已把 stderr 实时落盘，可证）；
- 死亡时间与请求量无关：708 s、152 s、约 12 min、以及**空载**的实例都会死。

## 二、对照实验（均为 .tmp 下临时脚本，未改仓库）

| 实验 | 条件 | 结果 |
| --- | --- | --- |
| 空载 daemon | 21:09 起，无任何流量 | 稳定 15 分钟以上 → 随后同样消失（未压测也死） |
| 纯 200 rps（无采样、无并发突发） | 21:09–21:24，900 s | 179,998 请求、0 失败、进程存活到脚本主动结束 |
| 镜像 soak（串行 2000 + 32 并发 + 600 s 采样，等价逻辑） | 21:23 起 | 600 s 处 0 失败、指标平稳，之后仍被终结 |

结论：压测负载、并发、采样逻辑都不是触发条件；**空载实例同样被杀**，指向机器侧安全产品。

## 三、指向天擎的依据

1. `root\SecurityCenter2` 显示本机装有 **QI-ANXIN Tianqing**，`QaxEngManager` 进程在跑（其余组件对非管理员隐藏）。
2. 手动在 `%TEMP%` 下起 daemon 时，daemon 自己报：`无法创建审计目录 ... 拒绝访问 (os error 5)`、
   `无法写入 daemon.json ... 拒绝访问 (os error 5)` —— 典型的终端管控写入拦截。
3. 进程消失方式符合 `TerminateProcess` 特征：无退出日志、无 stderr、audit 硬断。
4. 与仓库内其他 gate 无关：死亡时段没有任何并发 gate 产物；本机只有当前这一个活跃 agent 会话。

未能 100% 坐实的原因：天擎的拦截日志位于受保护目录，非管理员读不到；Security 事件日志（4689）也无权限。

## 四、结论与建议

- 指标层面：所有存活样本里 handles 恒为 78、threads 2–4、RSS 6.4–7.1 MiB，**看不到泄漏迹象**；
  但样本最长只有 12 分钟，**不能**据此给出 72h 结论，`fullSoak` 仍为 false。
- 想跑满 72h，必须先解决进程被终结的问题，按优先级：
  1. 让 IT 把 `D:\浏览器桥\target\release\bb-daemon.exe` 加入天擎白名单（含其子进程与 `.tmp` 审计目录写入）；
  2. 或在一台未装终端管控的机器上跑；
  3. 换机器/白名单之前，重跑只会重复同一失败，不建议再试。
- 另有一个独立的脚本缺陷值得修（不影响本次结论）：`daemon-soak.mjs` 的 `soak-running.json` 是硬编码路径，
  `tools/migration/gate.mjs` 的 `daemon-soak-short` 步骤跑同一个脚本时会覆盖并删除长跑的标记文件，
  导致长跑期间"运行标记丢失"、外部无法判断是否在跑。

## 五、证据文件（均保留，未删除）

- `reports/phase3/soak-72h.monitor.md`：逐次采样与中止记录（本轮全部轮次）
- `reports/phase3/soak-72h.attempt1.progress.json` / `.attempt1.breach.json` / `.attempt1.stderr.log`：第 1 轮
- `reports/phase3/soak-72h.breach.json`：最近一次 BREACH 快照（第 2 轮的误判）
- `.tmp/daemon-soak-DgyVy7/audit/2026-12-01.jsonl`：第 3 轮 daemon 审计日志（硬断现场）
- `.tmp/daemon-soak-9dUdND/audit/2026-12-01.jsonl`：第 1 轮审计日志
- `.tmp/soak-mirror.mjs` / `.tmp/soak-mirror-daemon-stderr.log` / `.tmp/diag-load.mjs` / `.tmp/diag-load.log`：对照实验
