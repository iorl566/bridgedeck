# 真实站点回归清单（0.4.5 / 0.6 基线）

状态口径：`已覆盖` = 有代码 + 自动回归；`部分` = 代码已有但夹具不足；`TODO` = 未实现/未审计。
夹具优先放在 `tools/e2e.mjs` 与 `tests/unit`，不靠手测。

| 0.6 项 | 状态 | 证据/说明 |
| --- | --- | --- |
| 录制/借用 overlay 的 BFCache `pageshow` 对账 | 部分 | `record-capture` 已 pageshow flush；overlay 级对账未单测 |
| 迟到 `RECORD_QUERY` / `HELP_QUERY` | TODO | 需要 content overlay 生命周期夹具 |
| toast `timedOut` 语义 | TODO | 需要借用确认超时夹具 |
| 拼接整页截图 `page_hidden` | 部分 | CDP 分段已临时 focus；captureVisibleTab 兜底未覆盖 |
| VOM 9 点覆盖 | 已覆盖 | `vom-visibility.js` `fullyCovered`，单测 27/27 |
| VOM 负 z-index 背景 | TODO | 未实现 BSK 的 root stacking context 规则 |
| VOM fixed/absolute/sticky 部分重叠 | 部分 | 9 点规则已避免角/边误杀；复杂多区域未专门夹具 |
| ProseMirror 真实图片/多 `<br>` | 已覆盖 | `editableNormalizedText` 返回 `[image]`/`[breaks]` |
| ProseMirror caret 接受规则 | TODO | 未复刻 BSK 的 caret 位置接受逻辑 |
| OOPIF / iframe 几何 | 已覆盖 | E2E 23p3/23p7/23p8 通过 |
| file chooser fencing | TODO | 需要原生选择器拦截时序夹具 |
| upload drop 遮挡校验 | 部分 | drop 前调用 actionability，occludedBy 时拒绝；缺专门夹具 |
| select disabled option/optgroup | 已覆盖 | page-lib select 拒绝 disabled |
| press 每步 abort | TODO | 未做每 key 事件 pre-dispatch abort 夹具 |
| exFAT 无硬链接保存 | 部分 | `writeFileAtomic` 用 rename，理论兼容；未在 exFAT 卷验证 |

## 结论

0.4.5 的真实站点修复覆盖了 BFCache 录制、9 点 VOM、ProseMirror、select、拼接截图 focus、OOPIF；录制 overlay 时序、file chooser、upload drop、press abort、exFAT 硬件验证仍缺。
