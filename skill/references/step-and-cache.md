# 计划、步骤与观察缓存

## cooperate sync

- `bridge cooperate sync --session <id>` 返回 `context_id`（有时还有 `observation_id`）。
- 观察检索/分段读取：`bridge sync --session <id> --find <文本> [--start-line N] [--line-count N] [--context-lines N]`；`--save-full <path>` 落盘完整观察；默认紧凑，`--full` 取完整观察。等价于 `observe --find/--start-line/--save-full`。
- DOM 目标动作把 `context_id` 作为 `--context`；视觉/非目标动作（wheel、坐标点击、截图后点击）还要 `--observation`。
- 导航、人工接管、页面大改后重新 sync；旧 context 继续用会得到 `E_CONTEXT_STALE`。

## plan

一次 sync 后已决定的多步操作可以合并：

```sh
bridge plan --session SID --context ID --steps '[{"method":"fill","params":{"ref":"@e3","value":"x"}},{"method":"click","params":{"ref":"@e5","expect":[{"target":"@e5","field":"text","equals":"保存"}]}}]'
```

- 简洁写法（选项写在 `--` 之前）：`bridge plan --session SID --context ID -- fill @e3 "x" click @e5`；多行脚本：`bridge plan --session SID --stdin < steps.txt`（每行若干动作，整行 `#` 为注释）。
- 简洁动作：click / hover / focus / scroll-to / fill / select / press / navigate / evaluate / wait-for-element（别名 goto/scroll/eval/wait 亦可）；`press Enter @e3`、`fill @e3 "值"`；含空格的值加引号，复杂参数（modifiers/noClear/values…）仍用 `--steps` JSON。
- 每步仍是普通动作，受同样校验；某步失败会停止并返回已完成步骤与当时的同步观察（`observation`）。
- 也接受简写 `{"action":"fill","ref":"@e3","value":"x"}`（参数平铺）与 `{"action":{"method":"fill","params":{...}}}`；新代码用 `method`/`params`。
- 适合表单字段、筛选条件等相互独立的操作；依赖上一步结果、严格策略或不可逆操作分开调用。
- 不要跨导航把旧 ref 放进 plan。

## step

`bridge step --session <id> [--observe] ...` 用于“做一步 → 观察变化”的循环；返回 diff/新增行/可用 ref。
strict 策略下每步前必须 `--context`（必要时 `--observation`）；失败时按返回的 next 建议重试。
频繁 step 会累积观察缓存；页面结构大改时清缓存或重新 observe。

## 观察缓存

- 大页面检索：`observe --find "关键字" [--context-lines N]`（`--find` 可重复；命中行带上下文与祖先链；默认 8KiB，`--full` 取消上限）；`observe --start-line N [--line-count K]` 读行区间。检索/切片只裁剪展示文本，缓存与 `--save-full` 仍是完整观察；不能与 `--max-tokens/--delta/--baseline/--cursor` 同用。
- 观察预览：默认紧凑（保留 [@eN]/dialog/alert/`<main>`，去掉多帧别名/原始帧；文本 4KiB 软限、6KiB 硬上限并标 `truncated`）；`--full` 返回完整观察（人类 >8KiB 改行索引，≤12KiB）；`--json` 同样默认紧凑，脚本需要完整观察时用 `--full --json`。
- `observe` 的全量结果按会话缓存，分页 cursor 只能在同一缓存内使用。
- 导航、reload、会话 rebind 会清空缓存；旧 cursor 返回 `E_STALE_CURSOR`。
- `--max-tokens` 太小会截断 refs，交互前确认目标 ref 在当前页。
- `snapshot` 是静态语义树，带 @eN；不替代 observe 的可见性/可交互判断。

## 重新规划时机

- 点击后页面跳转/弹层出现；
- 人工接管、暂停恢复、标签页借用归还；
- 出现 `E_CONTEXT_STALE`/`E_STALE_REF`/`E_OBSERVATION_STALE`；
- 反爬挑战、验证码、登录态变化。