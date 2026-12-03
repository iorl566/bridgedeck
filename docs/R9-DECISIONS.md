# R9 决策表：尚未对齐项的处理方式

> 版本 0.4.5；不打 tag、不发布。原则：**能对齐就对齐（代码+回归）；不能对齐的写清理由，不假装对齐。**
> 依据：`reports/gap/*.json`（R6 审计）+ R7/R8 执行结果 + 本表逐项复核。

## A. 决定对齐（本轮实施）

| id | 项 | 现状 | 决策 / 做法 |
| --- | --- | --- | --- |
| M1-read | MCP `browser_read` 丢 `max_nodes`/`max_bytes` | schema 有、run 不转发 | 转发 `maxBytes`/`maxNodes`，与协议一致 |
| M2-sync | `cooperate.sync` 的 `max_tokens` 无消费点 | 死参数 | 扩展 `control.js` 按 4 字符≈1 token 裁剪折叠后的观察，返回 `budget.truncated` |
| M3-shot | 截图 `format`/`quality` 只在“非分块整页”生效 | 视口/元素/区域/分块恒 PNG | 四个分支都传 format/quality；非法组合 `E_BAD_ARG`（如 png+quality 忽略） |
| M6-cancel | `operation cancel` 白挂 `out`/`overwrite` | 参数从未使用 | 从 cancel 的 schema/契约/SDK 目录移除，只留给 await |
| M-video | MCP 视频落盘入口缺失 | stop 无 out | 给 `browser_video_stop` 增 `out`/`overwrite`（复用 CLI video save 语义，不新增工具） |
| A08/A27 | `window resize` constrained 不呈现、无 2px 容差 | CLI 只打印 ok | 扩展 2px 容差判定；CLI 读 `result.constrained` 输出说明并 `exit 2` |
| A12 | `daemon.json` 无协议版本，快路径不回退 | 陈旧缓存只能靠 wire 事后拒绝 | 写入 `protocol`；CLI 快路径校验兼容，不兼容丢缓存走探测 |
| A16 | `extract` 不读 `input/textarea` 值 | 表格单元格只取 textContent/select | `cellText` 增 `input/textarea` 值分支并应用 `text-transform` |
| A23 | daemon 绑定失败无 WinNAT 归因 | 只回 OS 错误 | 默认端口全失败时给 WinNAT/Hyper-V 归因 + `--foreground --port` 建议 |
| A24 | MCP 报错提示让用户跑 CLI | 一条 `bridge status` | 改为指向 `browser_status`/恢复剧本 |
| A25 | `--max-tokens` 未进 step/plan 的动作后同步 | 只 open/observe 支持 | step/plan 的动作后 `cooperate` 透传 `maxTokens` |
| M7-out | `record/debug/audit/ui-settings` 的 `--out` 未预校验 | 缺 | 统一用 `assertUsableOut` 前置 |
| A03 | `evaluate` 取消不贯穿 AbortSignal | 只能等软分离 | 把 signal 穿到 `Runtime.evaluate`/`sendToFrame`，取消按 `dispatched` 分类 |
| A07 | download 排队不吃预算、取消报 busy | 部分 | 排队 deadline 用剩余预算；取消返回 `cancelled` |
| SCHEMA | MCP 契约审计只查“读了没声明”，不查“声明了没读” | 一半 | `mcp/schema-audit.mjs` 加反向检查（schema 属性必须在 run 里被消费），白名单显式登记 |

## B. 决定不对齐（写明理由，不实施）

| id | 项 | 决策理由 |
| --- | --- | --- |
| M5-context | `read` 的 `context` 文本窗语义 | ~~保留为兼容参数~~ **R12 已改为对齐**：`context` 是 BSK 严格策略的合作令牌；现在按 ContextOnly 语义消费——提供时由扩展校验（不匹配 `E_CONTEXT_STALE`），不提供不要求、不消耗 strict 一次性令牌，也不做文本裁剪。见 R9-REPORT §7。 |
| A19 | LongScreenshot 暂停/恢复竞态 | BSK 的修复针对其**有相位机的作业态**；我们是无状态分块 + shard 断点恢复，没有可暂停的作业对象。照搬会引入一个只有 BSK 才需要的新状态机。决策：不实现，登记为架构差异。 |
| X3 | `read` 对 void `<input>` 的脱敏误伤 | 复核：我方容器文本只取 `textContent`，void input 的 `.value` 天然不进文本，该误伤不复现。决策：无需改，登记 DONE。 |
| R10 | win32 0.4.5 包重打/体积口径 | 用户已明确“包体 50.4MB 不再作为目标”，且本轮不发布；重打包属发布流程。决策：不动产物，只保留口径说明。 |

## C. 复核后仍挂（低优先）

| id | 项 | 说明 |
| --- | --- | --- |
| perf-audit-sync | daemon 每个 RPC 同步写审计 | 可改异步批量落盘；影响审计顺序语义，留待性能专项 |
| perf-readonly | 人类可读 status 等只读命令无快路径 | 收益 ~18–23ms；只影响非 `--json` 用法 |
| M2-filters | `match_text` 单串、`context_lines` 默认 0（BSK 多串/默认 12） | 语义差异小，改动面在协议；登记待评估 |
