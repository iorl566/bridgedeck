# MCP 参数补齐计划（用户决定：27 个全补）

- 决策：**全补，包括协议扩展类**（2026-12-01，本轮用户明确选择）
- 依据：`docs/MCP-PARAM-PARITY.md` 的 27 个真缺口
- **关键发现**：这 27 个参数里，**21 个扩展已经实现**（`actions/extended.ts` / `content/advanced.ts` / `params.ts` 里已有同义字段），
  缺口主要在我们**没有在协议 schema / MCP 工具面暴露**；只有 6 个扩展确实没有。

## 1. 分类统计

| 类别 | 数量 | 说明 |
| --- | --- | --- |
| 只需暴露（扩展已实现） | **41** 个工具×参数对 | 改 `lib/schemas.mjs` → 重新生成契约 → MCP 自动暴露 |
| 需扩展实现（TS） | **6** 个工具×参数对 | `browser_relative_dir`、`max_byte_size`、`max_text_chars`、`hard`、`completion_criteria`、`poll_ms` |

## 2. 需要扩展实现的 6 个参数（为什么）

| 参数 | BSK 工具 | 现状 | 需要的改动 |
| --- | --- | --- | --- |
| `browser_relative_dir` | `download` | 扩展无此参数 | 下载落盘目录（相对浏览器下载目录）：扩展侧需要 CDP 设置 + 路径校验 |
| `max_byte_size` | `download` | 扩展有 `maxBytes`（用在 video/get_html），下载路径未接 | 下载大小上限：接 `Browser.setDownloadBehavior`/流式读取截断 |
| `max_text_chars` | `read` | 扩展有 `maxBytes`/`maxTokens`，无 `maxTextChars` | 文本读取上限：在 read/extract 里截断并标记 `truncated` |
| `hard` | `navigate` | 扩展无 | 强制重载（忽略缓存）：CDP `Page.reload(ignoreCache:true)` |
| `completion_criteria` | `request_help` | 扩展有 `targets` 但无完成条件 | 人工协助完成条件（any/all/regex）：属产品设计 |
| `poll_ms` | `record_await` | 扩展无 | 轮询间隔：属客户端参数，可在 MCP 层实现（不必进扩展） |

## 3. 完整行动表（47 行）

| 参数 | BSK 工具 | 我方方法 | 扩展命中 | 行动 |
| --- | --- | --- | --- | --- |
| `timeout_ms` | `blur` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `capture_id` | `click` | `(无)` | 5 | 添加 schema 暴露（扩展已实现） |
| `image_x` | `click` | `(无)` | 2 | 添加 schema 暴露（扩展已实现） |
| `image_y` | `click` | `(无)` | 2 | 添加 schema 暴露（扩展已实现） |
| `modifiers` | `click` | `(无)` | 5 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `click` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `max_tokens` | `cooperate` | `(无)` | 2 | 添加 schema 暴露（扩展已实现） |
| `dialog_id` | `dialog_accept` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `dialog_id` | `dialog_dismiss` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `text` | `dialog_dismiss` | `(无)` | 73 | 添加 schema 暴露（扩展已实现） |
| `dialog_id` | `dialog_handle` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `download` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `evaluate` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `fill` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `focus` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `max_bytes` | `get_html` | `(无)` | 4 | 添加 schema 暴露（扩展已实现） |
| `modifiers` | `hover` | `(无)` | 5 | 添加 schema 暴露（扩展已实现） |
| `settle_ms` | `hover` | `(无)` | 8 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `hover` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `navigate` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `wait_until` | `navigate` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `wait_until` | `navigate_back` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `wait_until` | `navigate_forward` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `hold_ms` | `press` | `(无)` | 3 | 添加 schema 暴露（扩展已实现） |
| `modifiers` | `press` | `(无)` | 5 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `press` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `record_await` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `wait_until` | `reload` | `(无)` | 1 | 添加 schema 暴露（扩展已实现） |
| `targets` | `request_help` | `(无)` | 3 | 添加 schema 暴露（扩展已实现） |
| `title` | `request_help` | `(无)` | 42 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `screenshot_full_page` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `scroll_to` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `timeout_ms` | `select` | `(无)` | 28 | 添加 schema 暴露（扩展已实现） |
| `values` | `select` | `(无)` | 23 | 添加 schema 暴露（扩展已实现） |
| `focused` | `session_start` | `(无)` | 5 | 添加 schema 暴露（扩展已实现） |
| `height` | `session_start` | `(无)` | 40 | 添加 schema 暴露（扩展已实现） |
| `width` | `session_start` | `(无)` | 42 | 添加 schema 暴露（扩展已实现） |
| `max_depth` | `snapshot` | `(无)` | 3 | 添加 schema 暴露（扩展已实现） |
| `max_tokens` | `snapshot` | `(无)` | 2 | 添加 schema 暴露（扩展已实现） |
| `confirm` | `tab_borrow` | `(无)` | 2 | 添加 schema 暴露（扩展已实现） |
| `index` | `tab_create` | `(无)` | 60 | 添加 schema 暴露（扩展已实现） |
| `browser_relative_dir` | `download` | `(无)` | 0 | 需扩展实现（TS） |
| `max_byte_size` | `download` | `(无)` | 0 | 需扩展实现（TS） |
| `max_text_chars` | `network` | `(无)` | 0 | 需扩展实现（TS） |
| `hard` | `reload` | `(无)` | 0 | 需扩展实现（TS） |
| `completion_criteria` | `request_help` | `(无)` | 0 | 需扩展实现（TS） |
| `poll_ms` | `wait_for_element` | `(无)` | 0 | 需扩展实现（TS） |

## 4. 实施顺序（每步都要能回退）

1. **协议层**：`lib/schemas.mjs` 给对应方法加参数（snake 语义、camel 键名与现有一致）→
   `node tools/schema-freeze.mjs`、`node tools/protocol-freeze.mjs` → `--check` 通过。
2. **MCP 层**：确认 `mcpInputSchema` 的别名规则能产出 BSK 期望的名字（如 `timeout_ms`、`capture_id`），
   必要时在参数别名表里补例外；`node tools/mcp-freeze.mjs` → 工具数不变、schemaHash 变化。
3. **SDK/插件**：Node/Python 目录自动派生 + `gen-tool-catalog --write`；`MCP_TO_PLUGIN` 无需改；
   单测里与"参数数量/名字"相关的断言逐条修。
4. **Rust**：`bb-mcp` 重新嵌入契约并重建；`bb-cli` 的 flags 表不受影响（不新增 CLI flag，避免动发布面）。
5. **扩展 6 个参数**：单独一轮做，改 TS + 扩展侧单测（`apps/extension` 测试跑不跑得起来需先确认）。
6. **收尾**：更新 `docs/MCP-PARAM-PARITY.md`（真缺口清零或只剩说明项）、成绩单 #8、最终证据表，跑全门禁。

## 5. 风险

- 改协议 schema 会改变**已发布 MCP 工具契约**（纯增量、向后兼容），但客户端可能对未知参数做严格校验；
- `protocol/*.json` 全量重新生成，任何"计数/哈希"断言都会失败，需要逐条更新；
- 扩展 6 个参数属新功能，需要真实浏览器验证，本会话无法加载扩展实测。
