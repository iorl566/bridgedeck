# 72 小时长稳 soak：交给豆包（或其他长跑执行者）的指令

> 目标仓库：`D:\浏览器桥`（如路径不同，把下面所有出现处替换掉）
> 用途：跑满 72 小时，采集"句柄/线程/RSS 是否随时间增长"的泄漏证据；中途崩溃不丢证据。

---

## 一、给豆包的原话（直接粘贴）

```
你在 D:\浏览器桥 执行一个 72 小时长稳测试，要求如下：

1. 前置检查（不满足就停下来把错误贴给我，不要擅自改仓库）：
   - 确认存在 target\release\bb-daemon.exe
   - 确认 node --version 正常（>= 22）
   - 若不存在二进制，先构建：
       cd /d D:\浏览器桥
       cargo build --release -p bb-daemon --offline

2. 启动 soak（后台运行，不要占用当前终端）：
       cd /d D:\浏览器桥
       node tools\migration\daemon-soak.mjs --requests=2000 --concurrency=32 --seconds=259200 --max-rps=200 --sample-every-sec=600 --out=reports/phase3/soak-72h.json 1> reports\phase3\soak-72h.stdout.log 2> reports\phase3\soak-72h.stderr.log

3. 启动后每 30 分钟检查一次并记录（不要频繁重启进程）：
   - 读 reports\phase3\soak-72h.json.progress.json，记录：elapsedSec、requests、failures、最后两个 samples 的 handles/threads/wsMiB
   - 检查 reports\phase3\soak-running.json 是否存在（存在=在跑）
   - 把每小时的检查结果追加到 reports\phase3\soak-72h.monitor.md（时间/已跑时长/请求数/失败数/handles/threads/RSS）

4. 出现以下任一情况，立刻停止并报告，不要自动重试：
   - progress.failures > 0
   - handles 相对首次采样增长 > 48
   - threads 相对首次采样增长 > 8
   - 进程退出但 reports\phase3\soak-72h.json 不存在

5. 时间到（约 72 小时）后：
   - 确认 reports\phase3\soak-72h.json 存在且 results.verdict 为 PASS/FAIL
   - 用一句话汇报：总请求数、失败数、handles/threads/RSS 首末值、verdict
   - 不要删除任何报告、日志或 progress 文件
```

---

## 二、需要盯的四个文件

| 文件 | 含义 |
| --- | --- |
| `reports\phase3\soak-72h.json.progress.json` | 实时进度/检查点：`elapsedSec`、`requests`、`failures`、`samples[]`、`failureSamples[]` |
| `reports\phase3\soak-running.json` | 运行标记（含 pid）；进程正常退出会删除 |
| `reports\phase3\soak-72h.stdout.log` / `.stderr.log` | 进度日志（每 10 分钟一行） |
| `reports\phase3\soak-72h.json` | 最终报告（跑完才有） |

采样点长这样，重点看 `handles`/`threads`/`wsMiB` 的趋势：

```json
{
  "at": "soak+3600s", "requests": 720000, "failures": 0,
  "handles": 412, "threads": 21, "wsMiB": 8.9
}
```

## 三、预期与判定

| 指标 | 72h 预期（基于 90 分钟实测外推） |
| --- | --- |
| 请求数（200/s） | ≈ **5,180 万次** |
| 失败数 | **0** |
| handles | 起步 ~400，应**平稳**（90 分钟实测 Δ0） |
| threads | 起步 ~20，应平稳（实测 Δ-3） |
| RSS | 起步 ~8 MiB，应平稳；90 分钟实测 Δ-0.04 MiB |

判定（脚本自动算，`fullSoak` 为 true 才代表真 72h）：
- `failures > 0` → **FAIL**，看 `failureSamples[]`
- `handles +48` 或 `threads +8` 以上 → **FAIL**（泄漏嫌疑）
- 否则 → **PASS**

## 四、跑完后回传

把 `reports\phase3\soak-72h.json`、`soak-72h.monitor.md` 拷回主仓库同路径，然后在本会话里说一句"72h soak 报告已就位"，主会话会执行：

```powershell
node tools/migration/reliability-summary.mjs
node tools/migration/final-evidence.mjs
node tools/migration/acceptance.mjs
node tools/migration/verify-all.mjs --fast
```

届时可靠性维度会从"⚠️ 90 分钟长稳"升级为"✅ 72h 长稳"，`docs/MIGRATION-ACCEPTANCE.md` 里对应判定会更新。

## 五、注意事项

1. **不要**改 `package.json` / `tools/package-portable.mjs` / `dist` / CI / 扩展代码——soak 只读运行。
2. 脚本使用随机空闲端口，**不会碰 52900–52909**（产品默认端口段）。
3. 机器不要休眠；Windows 下建议关闭"睡眠/休眠"与自动更新重启。
4. 如果被杀毒软件杀进程，`progress.json` 仍在——用它判断跑到哪一步再决定是否重跑，不要直接覆盖。
5. `--max-rps=200` 可调：想更轻就 100（≈2,590 万次），想更密就 400（≈1 亿次）。

## 六、跑完后一键摘要（新增工具）

```powershell
node tools/migration/soak-summary.mjs --in reports/phase3/soak-72h.json
```

输出：时长/`fullSoak`、请求数、失败数、RSS 起止与斜率（MiB/24h）、句柄起止与 Δ、首末小时 p99 与比值——正好对应 D5 门的判定字段。加 `--json` 可机器读取。

> 说明：不同机器/版本的句柄与 RSS 基线不同（当前开发机 90 分钟实测约 93 句柄、~6 MiB 工作集、Δ0）。以**斜率与 Δ**为准，不要求绝对值。
