# MCP 工具面冻结（WP0.5）与 BSK 0.6.0 工具参数面比对

> 归属：Phase 0 / WP0.5（owner：mcp-agent）。
> 证据脚本：`tools/migration/mcp-surface.mjs`（本次新增，只读分析，不写文件、不启动 daemon）。
> 只读输入：`mcp/tool-methods.mjs`、`mcp/tools.mjs`、`mcp/tool-policy.mjs`、`mcp/approval-grades.mjs`、
> `lib/schemas.mjs`、`lib/method-catalog.mjs`、`.ref/bsk-0.6.0-src/**`。
> 红线遵守：未改 `mcp/**` 运行时代码（Phase 2 才动），未改 `package.json`、`tools/package-portable.mjs`、
> `extension/**`、`dist/**`、`lib/**`、`daemon/**`、`crates/**`；未打 tag、未发布、未删除既有文件；
> 未把 BSK 源码复制进仓库（只读并用脚本解析）。
> 结论门禁：**G0-6 的 MCP 部分 = WARN（软门禁）**，见 §9。

---

## 1. 结论摘要（先看这一段）

| 问题 | 结论 | 证据 |
| --- | --- | --- |
| 我方 MCP 工具数 | **95**（`TOOL_METHODS` 95 键 = `createBrowserTools()` 95 个工具，无重名、无孤立映射） | `counts.oursTools = 95`，`checks` 全绿 |
| BSK 0.6.0 的 55 个 `tool_*_params.json` 是什么 | **53 个真实 `tool.*` wire 方法 + 2 个共享参数类型定义**（`dialog_handle`、`operation`） | `counts.bskToolMethods = 53`，`counts.bskDefinitionOnly = 2` |
| BSK 自己的 MCP 工具面 | **只有 11 个 action 工具**（`bsk_session/bsk_page/bsk_inspect/bsk_interact/bsk_plan/bsk_tabs/bsk_assist/bsk_ledger/bsk_debug/bsk_video/bsk_record`），另有 opt-in 的 `bsk_recipe` | `bsk-cli/src/cli/mcp/tools.rs` 的 `BASE_TOOL_NAMES: [&str; 11]` 与 `RECIPE_TOOL`；脚本 `source.bskMcpToolNames` |
| 方法/能力面是否覆盖 BSK 的 53 个 tool 方法 | **52/53 覆盖**：46 个归一化同名 + 2 个显式语义别名 + 4 个前缀族；**唯一缺口 `record_await`** | `coverage = {exact:46, alias:2, family:4, definition-only:2, missing:1}` |
| MCP 工具面是否覆盖（可被 MCP 客户端直接调用） | 48/53；协议已支持但 MCP 未暴露 4 个（`screenshot_read`、`screenshot_release`、`snapshot`、`wait_for_navigation`） | `mcp_not_exposed` |
| **参数面是否为 BSK 0.6.0 超集** | **不是超集**。协议层 BSK 参数累计 384 项，覆盖 207 项（53.9%），缺 177 项；其中 100 项是 BSK target/严格策略字段、15 项是信封字段、13 项是同义改名、1 项派发、1 项形态差异，**真缺口 47 处 / 去重 27 个参数名** | `paramSummary.protocol = {bsk:384, missing:177, bskPolicy:100, envelope:15, renamed:13, gap:47}`；`paramGapIndex` |
| 我方比 BSK 多的工具 | **38 个**（其中 9 个在 BSK 非 `tool.*` 协议方法面有对应物，29 个是 BSK 0.6.0 没有的能力） | `extra_in_ours` / `extraCategorised` |
| G0-6 MCP 部分 | **WARN**：计数不变量全绿；方法面差 1、参数面真缺口 27 个参数名；不阻塞 Phase 0 关闭，但"参数面超集"目标未达成 | §9 |

一句话版本：**"工具/动作数量"是我方超集（95 个 MCP 工具 vs BSK 11 个 action 工具、52/53 个 BSK tool 方法覆盖）；"参数面"不是超集（BSK 的 target/严格策略 4 个字段在协议层完全没有，另有 27 个参数名的真缺口与 9 处同义改名）。**

---

## 2. 口径与方法（为什么不能直接 95 对 55）

`ours=95` 是**我方 MCP 工具数**，`bsk=55` 是**BSK 的协议工具参数 schema 数**（不是 BSK 的 MCP 工具数，BSK 的 MCP 工具只有 11+1 个）。直接比 95 与 55 会得出"多 40 个"的错误结论。脚本按三层比对：

1. **方法/能力层**：BSK 55 个 schema 名 → 我方 165 个协议方法（`lib/method-catalog.mjs` 的 `METHOD_NAMES`）。
   - 归一化：小写 + `_`/`.`/`-` 统一折叠成 `-`。例：`get_html`、`get-html`、`tool.get_html` → `get-html`；`session.start` → `session-start`。
   - 显式语义别名（每条都有理由，见脚本 `METHOD_ALIASES`）：
     - `tab_create` → `tab.new`（`tool.tab_create` 与我方 `tab.new` 同义，命名不同）；
     - `screenshot_full_page` → `screenshot`（BSK 独立方法，我方用 `fullPage` 参数表达）。
   - 前缀族（`family`）：BSK 用单个 `action` 方法承载多个动作的，我方拆成方法族，如 `debug`→`debug.*`、`video`→`video.*`、`network`→`network.*`、`cooperate`→`cooperate.*`。
   - 共享类型（`definition-only`）：`dialog_handle` 与 `operation` **不是 wire 方法**（`method.rs` 的 77 个 `=> ("wire", ...)` 臂里没有 `tool.dialog_handle`、`tool.operation`），分别是 `dialog_accept/dismiss` 与 `operation_await/cancel` 的共享参数类型。
2. **MCP 暴露层**：上述方法在我方 95 个 MCP 工具的 `TOOL_METHODS` 映射里有没有入口（无协议方法的本地工具——如 `browser_wait_ms`——按工具短名匹配）。
3. **参数层**：以 BSK 的 `properties` 为左集，以「解析到的我方协议方法的 `METHOD_SCHEMAS` 属性并集」为右集（协议对协议）；再以「对应 MCP 工具的 `inputSchema.properties` 并集」为右集做第二遍（工具对工具）。参数名归一化：camelCase / snake_case / kebab-case 统一成 snake_case（`maxTokens`/`max-tokens`/`max_tokens` → `max_tokens`）。

缺参分桶（脚本 `diffParams`）：

| 桶 | 含义 | 本报告判定 |
| --- | --- | --- |
| `envelope` | 信封字段（`session_id`/`tab_id`）：我方由统一 `session` 参数与 frame 层 `REQUEST_ENVELOPE_KEYS = [session, sessionId, tabId]` 注入，不属于单工具业务入参 | 不算缺口 |
| `dispatch` | BSK 用 `action` 参数选子动作，我方拆成独立方法 | 不算缺口 |
| `renamed` | 同义不同名（如 `dialog_id`↔`id`、`duration_ms`↔`ms`），登记了 `our` 与理由 | 不算能力缺口，但**影响入参直接照搬** |
| `shape` | 嵌套对象 vs 扁平字段（如 `emulate.overrides`） | 不算能力缺口 |
| `bsk-policy` | BSK target/严格策略独有字段：`context_id`、`observation_id`、`expect`、`depends_on` | **我方协议层没有该能力** |
| `gap` | 其余真缺口 | **需要 Phase 2 排期** |

> 附注（重要但不在缺口统计里）：两侧**线协议字段命名风格不同**——BSK schema 是 snake_case（`session_id`/`max_bytes`），我方 `METHOD_SCHEMAS` 是 camelCase（`sessionId`/`maxBytes`），MCP 入参又统一回 snake_case。脚本归一化后比对，因此不计缺口；但未来若做 wire 级互操作，需要一层字段名映射，不能直接互发。

---

## 3. 基线计数（可复现）

| 维度 | 数值 | 来源 |
| --- | --- | --- |
| 我方 MCP 工具 | 95 | `mcp/tool-methods.mjs` + `mcp/tools.mjs` |
| 我方协议方法总数 | 165 | `lib/method-catalog.mjs` `METHOD_NAMES` / `METHOD_COUNT` |
| 我方被 MCP 工具映射的方法（去重） | 88 | 脚本 `counts.ourMappedMethods` |
| BSK `tool_*_params.json` | 55 | `.ref/.../bsk-protocol/schema/` |
| BSK `tool.*` wire 方法 | 53 | `.ref/.../bsk-protocol/src/method.rs` |
| BSK 共享参数类型（非方法） | 2（`dialog_handle`、`operation`） | 同上 |
| BSK wire 方法总数 | 77 | `method.rs` 的 `=> ("...", ...)` 宏臂 |
| BSK 自己的 MCP 工具 | 11（+ opt-in `bsk_recipe`） | `bsk-cli/src/cli/mcp/tools.rs` `BASE_TOOL_NAMES` |
| BSK 参数累计（55 个 schema 逐工具相加，含跨工具重复） | 384 | 脚本 `paramSummary.protocol.bsk` |

---

## 4. 覆盖判定：BSK 55 个工具 schema → 我方方法/MCP 工具

判定统计：`exact 46 / alias 2 / family 4 / definition-only 2 / missing 1`（合计 55）。

| BSK 工具 | wire 方法 | 判定 | 我方方法 | 我方 MCP 工具 | 协议层真缺口参数 |
| --- | --- | --- | --- | --- | --- |
| blur | tool.blur | exact | blur | browser_blur | timeout_ms |
| click | tool.click | exact | click | browser_click | capture_id,image_x,image_y,modifiers,timeout_ms |
| console | tool.console | exact | console | browser_console | - |
| cooperate | tool.cooperate | family | cooperate.handback<br>cooperate.hold<br>cooperate.sync<br>cooperate.wait | browser_cooperate_sync | max_tokens |
| debug | tool.debug | family | debug.capabilities<br>debug.coverage<br>debug.current<br>debug.delete<br>debug.fetch_probe<br>debug.history<br>debug.performance<br>debug.pin<br>debug.pinned<br>debug.request<br>debug.rule_add<br>debug.rule_clear<br>debug.rule_disable<br>debug.rule_enable<br>debug.rule_export<br>debug.rule_import<br>debug.rule_list<br>debug.rule_remove<br>debug.start<br>debug.stop | browser_debug_*<br>browser_rule_* | - |
| dialog_accept | tool.dialog_accept | exact | dialog.accept | browser_dialog | dialog_id |
| dialog_dismiss | tool.dialog_dismiss | exact | dialog.dismiss | browser_dialog | text |
| dialog_handle | （共享类型） | definition-only | dialog.accept<br>dialog.dismiss<br>dialog.handle | browser_dialog | dialog_id |
| dialog_status | tool.dialog_status | exact | dialog.status | browser_brief<br>browser_dialog | - |
| download | tool.download | exact | download | browser_download | browser_relative_dir,max_byte_size,timeout_ms |
| drag | tool.drag | exact | drag | browser_drag | - |
| emulate | tool.emulate | exact | emulate | browser_assist_emulate | - |
| evaluate | tool.evaluate | exact | evaluate | browser_evaluate | timeout_ms |
| extract | tool.extract | exact | extract | browser_extract | - |
| fill | tool.fill | exact | fill | browser_fill | timeout_ms |
| focus | tool.focus | exact | focus | browser_focus | timeout_ms |
| get_html | tool.get_html | exact | get-html | browser_inspect_html | max_bytes |
| hover | tool.hover | exact | hover | browser_hover | modifiers,settle_ms,timeout_ms |
| navigate_back | tool.navigate_back | exact | navigate-back | browser_back | wait_until |
| navigate_forward | tool.navigate_forward | exact | navigate-forward | browser_forward | wait_until |
| navigate | tool.navigate | exact | navigate | browser_navigate | timeout_ms,wait_until |
| network | tool.network | family | network.detail<br>network.list<br>network.replay<br>network.start<br>network.stop<br>network.waterfall | browser_network_list<br>browser_network_replay_har<br>browser_network_waterfall | max_text_chars |
| observe | tool.observe | exact | observe | browser_brief<br>browser_observe | - |
| operation_await | tool.operation_await | exact | operation.await | browser_assist_operation_await | - |
| operation_cancel | tool.operation_cancel | exact | operation.cancel | browser_assist_operation_cancel | wait_ms |
| operation | （共享类型） | definition-only | operation.await<br>operation.cancel | browser_assist_operation_await<br>browser_assist_operation_cancel | - |
| press | tool.press | exact | press | browser_press | hold_ms,modifiers,timeout_ms |
| read | tool.read | exact | read | browser_read | - |
| **record_await** | tool.record_await | **missing** | **（无）** | **未暴露** | timeout_ms |
| record_start | tool.record_start | exact | record.start | browser_record_start | - |
| record_stop | tool.record_stop | exact | record.stop | browser_record_stop | - |
| reload | tool.reload | exact | reload | browser_reload | hard,wait_until |
| request_help | tool.request_help | exact | request-help | browser_assist_request_help | completion_criteria,targets,title |
| screenshot_full_page | tool.screenshot_full_page | alias | screenshot | browser_screenshot | timeout_ms |
| screenshot | tool.screenshot | exact | screenshot | browser_screenshot | - |
| screenshot_read | tool.screenshot_read | exact | screenshot.read | 未暴露 | - |
| screenshot_release | tool.screenshot_release | exact | screenshot.release | 未暴露 | - |
| scroll_to | tool.scroll_to | exact | scroll-to | browser_scroll_to | timeout_ms |
| select | tool.select | exact | select | browser_select | timeout_ms,values |
| session_start | tool.session_start | exact | session.start | browser_session_start | focused,height,width |
| session_stop | tool.session_stop | exact | session.stop | browser_session_stop | - |
| snapshot | tool.snapshot | exact | snapshot | 未暴露 | max_depth,max_tokens |
| tab_borrow | tool.tab_borrow | exact | tab.borrow | browser_tab_borrow | confirm |
| tab_close | tool.tab_close | exact | tab.close | browser_tab_close | - |
| tab_create | tool.tab_create | alias | tab.new | browser_tab_new | index |
| tab_list | tool.tab_list | exact | tab.list | browser_tabs | - |
| tab_return | tool.tab_return | exact | tab.return | browser_tab_return | - |
| tab_select | tool.tab_select | exact | tab.select | browser_tab_select | - |
| upload | tool.upload | exact | upload | browser_upload | - |
| video | tool.video | family | video.discard<br>video.fetch<br>video.list<br>video.prune<br>video.recover<br>video.start<br>video.status<br>video.stop<br>video.verify | browser_video_list<br>browser_video_start<br>browser_video_status<br>browser_video_stop | - |
| wait_for_element | tool.wait_for_element | exact | wait-for-element | browser_wait_for | poll_ms |
| wait_for_navigation | tool.wait_for_navigation | exact | wait-for-navigation | 未暴露 | - |
| wait_ms | tool.wait_ms | exact | wait-ms | browser_wait_ms | - |
| wheel | tool.wheel | exact | wheel | browser_wheel | - |
| window_resize | tool.window_resize | exact | window.resize | browser_window | - |

### 4.1 唯一的方法级缺口：`record_await`

- BSK 有 `tool.record_await`（`RecordAwaitParams = {session_id, timeout_ms}`），语义是"等录制结束/落盘完成"。
- 我方 `METHOD_NAMES`（165 个）里没有 `record.await`；录制面是 `record.start`/`record.stop`/`record.list`/`record.status`，MCP 工具 `browser_record_stop` 直接返回录制摘要。
- 判定：**能力上接近（`record.stop` 子带 `timeout_ms`），方法面不同名**。是否在 Phase 2 补一个 `record.await` 取决于是否要兼容 BSK 的"start 异步 + await 收尾"调用模式；当前归类为 missing，不用"改名"掩盖。

### 4.2 两个"别名"与四个"前缀族"的依据

- `tab_create → tab.new`：两侧都是"新建标签页"，参数几乎一一对应（`url`/`index`/`active` vs `url`/`windowId`/`focus`），命名不同。
- `screenshot_full_page → screenshot`：BSK 把整页截图做成独立方法（只带 `scope` 等参数）；我方 `screenshot` 用 `fullPage`/`scope`/`segment` 参数覆盖同一能力。
- `debug`/`video`/`network`/`cooperate`：BSK 用一个带 `action` 的 wire 方法（`tool.debug` 的 24 个 action、`tool.video` 的 8 个 action、`tool.network`、`tool.cooperate`）承载多动作；我方拆成 `debug.*`（20 个）、`video.*`（9 个）、`network.*`（6 个）、`cooperate.*`（4 个）方法族。**因此这 4 项按"族"覆盖，不能按"单方法"要求同名。**

---

## 5. "参数面超集"还差什么（核心清单）

### 5.1 结论

- 协议对协议口径：BSK 参数累计 **384** 项（55 个 schema 逐工具相加，跨工具重复计入），覆盖 **207** 项（**53.9%**），缺 **177** 项。
- 177 项拆解：**BSK 策略 100** + **信封 15** + **同义改名 13** + **真缺口 47（去重 27 个参数名）** + 派发 1 + 形态 1。
- 所以：
  1. **不存在"BSK 有、我方全有"的参数面超集**；按去重参数名看，有 27 个真缺口 + 9 处改名。
  2. `context_id`/`observation_id`/`expect`/`depends_on` 这 4 个 BSK 独有字段（覆盖 32/23/23/22 个 BSK 工具）在本报告里**不计入真缺口**，因为这不是"漏抄参数"，是我方协议层**没有 target/严格策略这一层能力**——需要单独排期，且属于"我方差异化取舍"而非"迁移遗漏"。

### 5.2 BSK 独有策略字段（协议层完全没有，4 个）

| 参数 | 影响 BSK 工具数 | 说明 |
| --- | --- | --- |
| `context_id` | 32 | BSK target/严格策略的合作上下文令牌；我方协作靠 `cooperate.sync` + session 控制承担，协议里没有该字段 |
| `expect` | 23 | BSK 动作前事实校验（`ActionExpectation[]`，支持 text/value/checked/attribute/exists + target）；我方没有"动作前 expect 断言"这一层 |
| `depends_on` | 23 | BSK 目标策略的依赖观察区域 |
| `observation_id` | 22 | BSK target/严格策略的一次性观察基线令牌（由 `observe`/截图分配，供后续动作校验） |

> 影响：BSK 的"严格执行前校验"语义无法通过我方协议参数表达。这是**能力差异**，Phase 2 若要对齐 BSK 兼容性，必须新增这 4 个字段并实现校验器；否则只能在文档里声明"不支持 target 策略"。

### 5.3 真缺口：27 个参数名（协议层，去重）

| 参数 | 影响工具（BSK） | 说明 |
| --- | --- | --- |
| `timeout_ms` | blur,click,download,evaluate,fill,focus,hover,navigate,press,record_await,screenshot_full_page,scroll_to,select（13） | BSK 每个动作都有独立 `timeout_ms`；我方只有部分方法有 `waitTimeoutMs`，其余靠工具策略超时兜底（`mcp/tool-policy.mjs` `TOOL_TIMEOUTS`） |
| `wait_until` | navigate,navigate_back,navigate_forward,reload（4） | BSK 导航等待条件（load/domcontentloaded/networkidle 等）；我方导航类协议 schema 没有 `waitUntil` |
| `modifiers` | click,hover,press（3） | BSK 动作修饰键（alt/ctrl/meta/shift）；我方这三个方法的 schema 没有 `modifiers` |
| `dialog_id` | dialog_accept,dialog_dismiss,dialog_handle（3） | BSK 精确指定对话框；我方只有 `dialog.dismiss.id`，`dialog.accept` 只带 `text`（只处理当前挂起对话框） |
| `max_tokens` | cooperate,snapshot（2） | BSK cooperate 可限制返回 token 预算、snapshot 可限制 VOM token；我方这两个方法没有该参数 |
| `capture_id` | click | BSK visual-ref 截图捕获 id（配合像素坐标点击）；我方 click 只有 ref/selector/text/stableRef |
| `image_x` | click | BSK 按截图像素坐标点击；我方没有视觉坐标路径 |
| `image_y` | click | 同上 |
| `settle_ms` | hover | BSK hover 可等待页面稳定指定毫秒；我方没有 |
| `hold_ms` | press | BSK press 可按住指定毫秒；我方没有 |
| `poll_ms` | wait_for_element | BSK 可指定轮询间隔；我方没有 |
| `values` | select | BSK 支持多选（`values` 数组）；我方 `select` 只有单值 `value` |
| `hard` | reload | BSK `reload` 支持 hard 硬刷新；我方只有 `timeoutMs` |
| `max_bytes` | get_html | BSK HTML 转储可截断到 `max_bytes`；我方 `get-html` 没有该参数 |
| `max_byte_size` | download | BSK 下载大小上限；我方 `download` 没有 |
| `browser_relative_dir` | download | BSK 下载落盘目录（相对浏览器目录）；我方用 `out`/`target` |
| `max_depth` | snapshot | BSK snapshot 可限制 VOM 深度；我方 `snapshot` schema 只有信封字段 |
| `max_text_chars` | network | BSK network 可限制文本长度；我方 `network.*` 没有 |
| `confirm` | tab_borrow | BSK `tab.borrow` 有显式 `confirm` 布尔；我方只有 `confirmationTimeoutMs` |
| `index` | tab_create | BSK 可指定新标签页位置；我方 `tab.new` 没有 `index` |
| `focused` | session_start | BSK 会话启动可指定焦点；我方没有 |
| `width` | session_start | BSK 会话启动可指定窗口宽；我方没有 |
| `height` | session_start | BSK 会话启动可指定窗口高；我方没有 |
| `completion_criteria` | request_help | BSK 人工协助的完成条件；我方协议未声明（MCP 工具把 `criteria` 当 extra 转发给扩展） |
| `targets` | request_help | BSK 可指定协助目标元素；我方没有 |
| `title` | request_help | BSK 可带协助窗口标题；我方没有 |
| `text` | dialog_dismiss | BSK dismiss 与 accept 共享 `DialogHandleParams`（含 `text`）；我方 `dialog.dismiss` 只有 `id` |

> 排序建议（Phase 2 优先级）：`modifiers`/`timeout_ms`/`wait_until`/`values`（输入与导航语义完整性）> `dialog_id`/`text`（对话框精确控制）> `max_bytes`/`max_byte_size`/`max_tokens`/`max_text_chars`（资源/体积上限）> 其余单点参数。

### 5.4 同义改名：9 个（不是能力缺口，但调用方不能直接照搬 BSK 入参）

| BSK 参数 | 我方参数 | 影响 BSK 工具 | 说明 |
| --- | --- | --- | --- |
| `active` | `focus` | tab_create | 我方 `tab.new` 用 `focus` 表达"新标签页是否在前台" |
| `browser_instance_id` | `browser` | session_start | 我方 `session.start` 用 `browser` 选实例 |
| `clear_before` | `no_clear` | fill | **极性取反**：BSK `clear_before=true` ↔ 我方 `no_clear=false` |
| `control_policy` | `policy` | cooperate | 我方 `cooperate.sync` 用 `policy` |
| `duration_ms` | `ms` | wait_ms | 我方协议 `wait-ms` 用 `ms`，MCP 工具 `browser_wait_ms` 同 |
| `off` | `reset` | emulate | 关闭仿真 |
| `operation_id` | `id` | operation,operation_await,operation_cancel | 我方 `operation.*` 用 `id` |
| `prompt` | `reason` | request_help | 我方 `request-help` 用 `reason`（MCP 工具名 `browser_assist_request_help`） |
| `wait_ms` | `timeout_ms` | operation,operation_await,operation_cancel | 等待预算 |

### 5.5 形态与派发

- 形态 1 项：`emulate.overrides` —— BSK 用嵌套对象承载 `viewport`/`userAgent`/`acceptLanguage`/`platform`；我方 `emulate` 协议 schema 直接声明这四个扁平字段。
- 派发 1 项：`cooperate.action` —— BSK 用 `action` 选 sync/wait/handback/hold；我方拆成 4 个方法，没有 `action` 参数。

### 5.6 MCP 入参面比协议面更窄的部分（刻意不暴露，不算迁移缺口）

MCP 对 MCP 口径缺 247 项（真缺口 57 处 / 去重 31 个），比协议层多出的缺口主要是 `mcp/tool-contracts.mjs` 里**明确登记了理由的 unexposed 参数**，例如：

- `browser_download`/`browser_upload` 用 `target` 便捷写法，不暴露 `ref`/`selector`/`stableRef`/`expectRevision`，`upload` 还不暴露 `paths`/`mode`/`timeoutMs`；
- `browser_screenshot` 不暴露 `ref`；
- `browser_session_start` 不暴露 `controller`（MCP 用 `controller_color` 便捷参数）；
- `browser_assist_operation_cancel` 只保留 `id`/`operation_id`/`out`/`overwrite`，不暴露 `wait_ms`（未在 `TOOL_CONTRACTS` 登记为 unexposed，但属于 MCP 工具面的主动收窄）。

这些在 `TOOL_CONTRACTS` 里逐条写了理由（最后一条除外），属于"工具面收窄"的产品决策，不是参数面遗漏；本文档的"参数面超集"判定以**协议对协议**一层为准（§5.3）。

### 5.7 协议已支持但 MCP 未暴露（Phase 2 可补的动作面，4 个）

| BSK 工具 | 我方协议方法 | 未暴露原因（已核对代码） |
| --- | --- | --- |
| screenshot_read | `screenshot.read` | `METHOD_SCHEMAS['screenshot.read']` 存在；MCP `browser_screenshot` 只调 `screenshot` 并把 `dataUrl` 直接落盘（`mcp/tools-core-b.mjs`），没有分段读取入口 |
| screenshot_release | `screenshot.release` | 同上，没有显式释放截图捕获的入口 |
| snapshot | `snapshot` | 协议方法存在；没有任何 MCP 工具的 `TOOL_METHODS` 映射到 `snapshot`（grep 全 `mcp/` 只在资源类/恢复剧本里出现 `snapshot` 这个词），`browser_observe` 走的是 `observe` |
| wait_for_navigation | `wait-for-navigation` | 协议方法与 `METHOD_SCHEMAS` 存在；MCP `browser_wait_for` 只映射 `wait-for-element`，没有导航等待入口 |

---

## 6. `extra_in_ours`：38 个我方多出的工具

BSK 自己的 MCP 工具面只有 11 个 action 工具，所以"我方 95 个里有一部分在 BSK 的 `tool_*_params.json` 找不到"是**结构性正常**。脚本把它们再分两类：

### 6.1 BSK 协议方法面有对应物（9 个）

| 我方工具 | BSK 对应 | 说明 |
| --- | --- | --- |
| browser_pair | `local_auth.*` | BSK 配对在 `local_auth.pair/devices/revoke/rotate`；我方是 `pair.*` 方法族 |
| browser_status | `system.status` | 同名语义，BSK 是 `system.status` |
| browser_ledger | `ledger.request` | 我方工具内部走本地 CLI `ledger` |
| browser_session_request_prepare/status/claim/cancel | `session.request` | BSK 单方法 + action；我方拆 4 个方法 |
| browser_session_browsers | `browser.list` | BSK system schema `browser_list_params.json` |
| browser_session_list | `session.list` | 两侧同名 |

### 6.2 BSK 0.6.0 完全没有对应方法（29 个，我方扩展能力）

`browser_update_state, browser_audit, browser_settings, browser_install_skill, browser_recipe, browser_update, browser_record_list, browser_plan, browser_click_backend, browser_longshot_recover, browser_pdf, browser_tab_move, browser_refs_negotiate, browser_trace_start, browser_trace_stop, browser_trace_summary, browser_debug_analyze, browser_debug_evidence, browser_debug_journal, browser_debug_query, browser_debug_archive, browser_debug_archives, browser_debug_har, browser_debug_har_import, browser_video_trim, browser_video_info, browser_video_split, browser_video_merge, browser_view`

说明（避免误读）：
- 这些工具里有一部分是**本地工具**（不映射协议方法，经本地 CLI/文件）：`browser_update_state`、`browser_install_skill`、`browser_recipe`、`browser_update`、`browser_debug_analyze/evidence/journal/query/archive/archives/har/har_import`、`browser_trace_summary`、`browser_video_trim/info/split/merge`、`browser_view`、`browser_wait_ms`（后者按短名覆盖，不算 extra）。
- `browser_plan` 对应 BSK 的 `bsk_plan` **MCP 工具**（客户端组合执行），BSK 协议里没有 wire 方法，所以按"BSK 无对应方法"归类——这属于分层不同，不是差异遗漏。
- `browser_audit` 我方是 `audit.list`（审计日志分页）；BSK 的 `audit.request` 参数是 `action/enabled/id/limit/offset`，语义不完全一致，脚本保守地按"无对应"归类。
- `browser_pdf`、`browser_click_backend`、`browser_refs_negotiate`、`browser_longshot_recover`、`browser_tab_move`、`browser_trace_*`、`trace`、`settings`、`pair`（协议面已归类）等均是我方在 BSK 0.6.0 之外的能力。

> 合规提醒：以上"额外能力"是**我方代码事实**，不涉及复制 BSK 源码；BSK 只读输入仅用于生成比对数据。

---

## 7. 审批分级与工具面（WP0.5 要求项）

审批/分级从 `mcp/tool-policy.mjs` + `mcp/approval-grades.mjs` 派生（脚本对 95 个工具逐个调用 `policyFor`/`approvalGradeFor`，无 `unknown`）。

| 维度 | 统计 |
| --- | --- |
| tier | read 38 / mutate 50 / destructive 7 |
| 审批等级 | `none` 88 / `confirm` 6 / `mandatory` 1 |
| `confirm`（destructive，可用 `BB_MCP_APPROVAL=off` 关闭） | browser_session_stop、browser_settings、browser_pair、browser_recipe、browser_evaluate、browser_tab_close |
| `mandatory`（任何环境都必须确认） | browser_update |
| 逐工具清单 | 附录 A（含 tier/审批/参数名） |

结论：我方审批分级从 `tool-policy` 的 tier 派生、且 `destructive` 工具全部落在 `confirm`/`mandatory`（脚本核对无 `unknown`）。关于 BSK 侧：`tool_*_params.json` 的 55 个 schema 里**没有任何 `approval`/`approve` 字段**（实测 grep 无命中，`confirm` 只出现在 `tool_tab_borrow_params.json`），说明 BSK 的审批不在工具参数面；因此本报告不对"两侧审批机制是否等价"下结论，只冻结我方审批分级事实。

---

## 8. 与冻结口径相关的两个纠偏

1. **不能把 `ours=95` 与 `bsk=55` 当成同层工具数**：BSK 的 MCP 工具是 11 个 action 工具（+opt-in `bsk_recipe`），55 是**协议工具参数 schema**；我方 95 是**扁平化 MCP 工具**。UP 计划里 "95 vs 55 超集比对" 的表述应理解为"95 个工具覆盖 55 个 BSK 协议工具 schema"，而不是"工具名集合包含"。
2. **"参数面超集"当前不成立**：真缺口 27 个参数名（47 处）、BSK 策略字段 4 个（100 处）、改名 9 个。若 G0/Phase 2 的验收口径写成"参数面超集"，必须先把这 40 项（27+4+9，去重口径）落成明确决定（补齐 / 明确不支持），否则该验收项本身不可判定。

---

## 9. Gate G0-6（MCP 部分）判定

| 项 | 判定 | 证据 |
| --- | --- | --- |
| 计数不变量（95 工具 / 55 schema / 映射完整 / 工具名唯一 / 方法存在 / 参数可读） | **PASS**（6/6 `checks` 全绿） | 见 §10 `checks` 输出 |
| 方法面覆盖 | **WARN**（52/53；`record_await` 缺） | `missing_in_ours=[record_await]` |
| 参数面覆盖 | **WARN**（真缺口 47 处 / 去重 27 个参数名；BSK 策略字段 4 个） | `paramSummary.protocol` |
| **G0-6 MCP 部分总体** | **WARN（软门禁，不阻塞 Phase 0 关闭）** | 脚本 `gate.status = WARN` |

理由：G0-6 在 `docs/RUST-MIGRATION-PHASE0-PLAN.md` §5 里是**软门禁**，其验收是"BSK 0.6.0 对比有据"，本次已产出可复现的机器可读证据；但**"参数面超集"目标未达成**，且缺口清单已具体到参数名与受影响工具。按计划 §5 "未达标处理：不得为了让门禁变绿而放宽门禁"，本报告如实记为 WARN，不改成 PASS。

复跑命令：

```powershell
$env:PATH='D:/tools/node;'+$env:PATH
node tools/migration/mcp-surface.mjs           # 人类可读摘要
node tools/migration/mcp-surface.mjs --json    # 机器可读报告（入库）
node tools/migration/mcp-surface.mjs --strict  # 有 missing_in_ours 或计数漂移时 exit 1
```

退出码语义：`0` 正常；`1` 输入缺失/不可解析/不变量破坏（`--strict` 下 missing 非空也返回 1）。实测：默认 `0`、`--strict` `1`、`--bogus` `1`、`--help` `0`。

---

## 10. 复现命令与实测输出（原文）

### 10.1 语法与可移植性

```text
> node --check tools/migration/mcp-surface.mjs
node --check exit=0

> Set-Location 'D:\'; node 'D:\浏览器桥\tools\migration\mcp-surface.mjs' --json > $null
from D:\ exit=0        # 脚本用 import.meta.url 定位仓库根，与 cwd 无关
```

### 10.2 人类可读摘要（头部 + 关键段）

```text
> node tools/migration/mcp-surface.mjs
# MCP 工具面冻结校验（WP0.5）

生成时间：2026-12-01T03:55:46.473Z
计数：ours（MCP 工具）=95 / bsk（tool_*_params.json）=55；BSK wire 方法 77 个，其中 tool.* 方法 53 个、共享参数类型 2 个；BSK 自己的 MCP 工具面只有 11 个 action 工具（BASE_TOOL_NAMES）；我方协议方法 165 个，其中被 MCP 工具映射 88 个

## 1. 覆盖判定
  exact（归一化同名）      : 46
  alias（显式语义别名）    : 2
  family（前缀族）         : 4
  definition-only（共享类型）: 2
  missing（我方缺失）      : 1 → record_await

## 2. 参数面（协议对协议 / METHOD_SCHEMAS 口径）
  BSK 参数总数=384，覆盖=207，缺=177（真缺口 47 / BSK策略 100 / 信封 15 / 派发 1 / 改名 13 / 形态 1）
  MCP 入参面口径：缺=247（真缺口 57 / BSK策略 100 / 信封 76 / 派发 1 / 改名 12 / 形态 1）
```

### 10.3 `--json` 关键字段（PowerShell 解析）

```powershell
$j = node tools/migration/mcp-surface.mjs --json | ConvertFrom-Json
```

```text
ours=95 bsk=55 missing_in_ours=[record_await] extra_in_ours_count=38
coverage: exact=46 alias=2 family=4 definition-only=2 missing=1
protocol: {"bsk":384,"missing":177,"envelope":15,"dispatch":1,"renamed":13,"shape":1,"bskPolicy":100,"gap":47}
mcp: {"bsk":384,"missing":247,"envelope":76,"dispatch":1,"renamed":12,"shape":1,"bskPolicy":100,"gap":57}
gate=WARN reasons=missing_in_ours=record_await | 协议面真缺口参数 47 处 / 去重 27 个参数名（见 paramGaps / paramGapIndex）
```

### 10.4 不变量自检（脚本 `checks`）

```text
  [OK] tool-methods-count：MCP 工具数 = 95（期望 95）
  [OK] bsk-schema-count：BSK tool_*_params.json 数 = 55（期望 55）
  [OK] tool-method-map-complete：TOOL_METHODS 键集与 createBrowserTools() 工具名集合一致（95 键 / 95 工具）
  [OK] tool-name-unique：MCP 工具名无重复
  [OK] method-map-known：每个 MCP 工具映射的协议方法都存在于 METHOD_NAMES（165 个方法）
  [OK] mcp-params-known：每个 MCP 工具都有可读 inputSchema.properties
```

### 10.5 BSK 侧关键事实（只读解析，非复制源码）

```text
> node tools/migration/mcp-surface.mjs --json | ConvertFrom-Json → source.bskMcpToolNames
declared=11 names=bsk_session,bsk_page,bsk_inspect,bsk_interact,bsk_plan,bsk_tabs,bsk_assist,bsk_ledger,bsk_debug,bsk_video,bsk_record
```

- `method.rs` 中 `tool.*` wire 方法 53 个，`dialog_handle`/`operation` 只作为 `DialogHandleParams`/`OperationParams` 参数类型出现在 `tool.dialog_accept`/`tool.dialog_dismiss`/`tool.operation_await`/`tool.operation_cancel` 的签名里（method.rs:287-290），所以 55 个 schema 文件里 2 个没有独立方法。

---

## 11. 局限与 Phase 2 建议

1. **只做静态比对**：BSK 0.6.0 本地无可执行文件（见 PHASE0-PLAN §1.3），本报告不声称任何行为等价性；参数默认值/范围/必填的**语义**差异（如 `timeout_ms` 单位、`expect` 判定规则）未逐项验证，只比名字与归属。
2. **协议方法别名是人工登记**（脚本 `METHOD_ALIASES`/`PARAM_RENAMES`/`PARAM_SHAPES`/`MCP_RENAMES`，每条带理由）：新增/改名契约时必须同步；建议 Phase 2 把这些映射迁到 `protocol/` 的机器可读文件，由 `--check` 门禁守护。
3. **建议的 Phase 2 动作面补齐**（按当前证据）：
   - 补 4 个 `mcp_not_exposed` 动作入口（`snapshot`/`screenshot.read`/`screenshot.release`/`wait-for-navigation`）；
   - 决定 `record.await` 是否引入（或明确"由 record.stop 覆盖"并在契约里写死）；
   - 对 27 个真缺口参数做"补齐 / 明确不支持"二选一，写入 `protocol/tools.json`；
   - 对 4 个 BSK 策略字段（`context_id`/`expect`/`depends_on`/`observation_id`）做能力级决策（这是差异化重点，不建议 silent 兼容）。
4. **不要复制 BSK 源码**：本报告所有 BSK 事实均来自只读解析 `.ref/` 下的 JSON 与 Rust 文件，派生数据可入库，源码不落仓库。

---

## 附录 A：我方 95 个 MCP 工具的参数名清单（`mcpParams`，来源 `mcp/tools-*.mjs#inputSchema`）

> 参数名已归一化为 snake_case；"（无协议方法）"= 本地工具（`TOOL_METHODS` 为空数组）；tier/审批来自 `mcp/tool-policy.mjs`。完整逐工具数据见 `--json` 的 `tools[]`。

| 工具 | 映射方法 | tier | 审批 | MCP 入参 |
| --- | --- | --- | --- | --- |
| browser_brief | observe<br>dialog.status | read | none | session |
| browser_update_state | （无协议方法） | read | none | （无） |
| browser_session_start | session.start | mutate | none | agent_name, browser, controller_color, focus, incognito, project, tab |
| browser_session_stop | session.stop<br>session.stop_all | destructive | confirm | all, keep, session |
| browser_audit | audit.list | read | none | limit, offset |
| browser_settings | settings.get<br>settings.set | destructive | confirm | action, settings |
| browser_pair | pair.list<br>pair.create<br>pair.redeem<br>pair.revoke | destructive | confirm | action, code, label, ttl |
| browser_install_skill | （无协议方法） | mutate | none | dir, force, target |
| browser_recipe | （无协议方法） | destructive | confirm | action, by, confirm_human, file, name, params |
| browser_update | （无协议方法） | destructive | mandatory | action, enable, key, out, source |
| browser_record_start | record.start | mutate | none | include_agent, max_page_tokens, purpose, redact_values, screenshots, session, session_id, supports_tab_switch_steps, tab_id, trace_version, url |
| browser_record_stop | record.stop | mutate | none | session, session_id, tab_id, timeout_ms |
| browser_record_list | record.list | read | none | session, session_id, tab_id |
| browser_status | status | read | none | （无） |
| browser_plan | plan | mutate | none | session, steps |
| browser_observe | observe | read | none | ax, baseline, closed_shadow, compare_ax, cursor, debug_surfaces, deep_max_tokens, delta, facts, fallback_ax, force, max_depth, max_tokens, pipeline, probe_hover, session, vom, vom_billing_model, vom_deep, vom_exclude_hidden, vom_explain, vom_group_context, vom_group_tokens, vom_max_nodes, vom_max_tokens, vom_min_score, vom_per_group, vom_profile, vom_rank, vom_semantic_max_groups, vom_semantic_max_tokens, vom_semantic_min_score, vom_top, vom_tree, vom_weights |
| browser_navigate | navigate | mutate | none | session, url |
| browser_click | click | mutate | none | button, click_count, force, ref, selector, session, stable_ref, text, trusted, wait_timeout |
| browser_click_backend | click-backend | mutate | none | backend_id, session |
| browser_fill | fill | mutate | none | force, no_clear, ref, selector, session, stable_ref, trusted, value, wait_timeout |
| browser_read | read | read | none | all, context, fields, fields_json, max_bytes, max_nodes, ref, selector, session, stable_ref, timeout_ms |
| browser_extract | extract | read | none | action, csv_safe, cursor, fields, format, item_selector, max_bytes, max_cells, max_columns, max_rows, out, overwrite, ref, selector, session, target_id, timeout_ms |
| browser_evaluate | evaluate | destructive | confirm | await_promise, expression, return_by_value, session, unverified |
| browser_screenshot | screenshot | read | none | annotate, format, full_page, out, overlap, quality, region, scope, segmented, selector, session, stale_attempts, tile_size |
| browser_longshot_recover | longshot.recover | read | none | longshot_id, out, session |
| browser_download | download | mutate | none | out, overwrite, session, target, url |
| browser_upload | upload | mutate | none | files, session, target |
| browser_pdf | pdf | read | none | landscape, margins, out, page_ranges, print_background, scale, session |
| browser_tabs | tab.list | read | none | scope, session, session_id, tab_id |
| browser_tab_new | tab.new | mutate | none | new_window, no_focus, session, url |
| browser_tab_close | tab.close | destructive | confirm | session, session_id, tab_id, timeout_ms |
| browser_tab_select | tab.select | mutate | none | session, session_id, tab_id, timeout_ms |
| browser_tab_move | tab.move | mutate | none | index, session, session_id, tab_id, window_id |
| browser_refs_negotiate | refs.negotiate | read | none | session, stable_refs |
| browser_trace_start | trace.start | mutate | none | categories, session, session_id, tab_id |
| browser_trace_stop | trace.stop | mutate | none | output, session, session_id, tab_id |
| browser_trace_summary | （无协议方法） | read | none | file |
| browser_debug_start | debug.start | mutate | none | action, bodies, budget, command_id, fields, id, include_controlled, kind, limit, max_chars, method, name, offset, part, pointer, replay, resource_type, rule, run_id, session, session_id, since, slow_ms, state, status, tab_id, url, wait_ms, window_ms |
| browser_debug_stop | debug.stop | mutate | none | session, session_id, tab_id, trace, trace_origin |
| browser_debug_analyze | （无协议方法） | read | none | file, session |
| browser_debug_evidence | （无协议方法） | read | none | file, out, session |
| browser_debug_journal | （无协议方法） | read | none | limit, session |
| browser_debug_query | （无协议方法） | read | none | file, filter, session |
| browser_debug_archive | （无协议方法） | read | none | out, session |
| browser_debug_archives | （无协议方法） | read | none | dir, prune, session |
| browser_network_replay_har | network.replay | mutate | none | entry, file, filter, session |
| browser_debug_har | （无协议方法） | read | none | out, session |
| browser_debug_har_import | （无协议方法） | read | none | file, name, out |
| browser_network_waterfall | network.waterfall | read | none | limit, session, session_id, tab_id |
| browser_network_list | network.list | read | none | filter, filter_text, limit, session, session_id, since, tab_id |
| browser_rule_list | debug.rule_list | read | none | session, session_id, tab_id |
| browser_rule_add | debug.rule_add | mutate | none | rule, session, session_id, tab_id |
| browser_rule_clear | debug.rule_clear | mutate | none | session, session_id, tab_id |
| browser_rule_set | debug.rule_add<br>debug.rule_enable<br>debug.rule_disable<br>debug.rule_remove | mutate | none | action, id, session |
| browser_video_start | video.start | mutate | none | duration, duration_ms, encoder, force_frames, max_concurrent, max_duration_ms, max_segment_bytes, max_total_bytes, quality, session, session_id, tab_id |
| browser_video_stop | video.stop | mutate | none | recording, recording_id, session, session_id, tab_id |
| browser_video_recover | （无协议方法） | mutate | none | session |
| browser_video_status | video.status | read | none | recording, session, session_id, tab_id |
| browser_video_list | video.list | read | none | session, session_id, tab_id |
| browser_video_trim | （无协议方法） | mutate | none | end, input, out, start |
| browser_video_info | （无协议方法） | read | none | input |
| browser_video_split | （无协议方法） | mutate | none | input, out_dir, parts |
| browser_video_merge | （无协议方法） | mutate | none | inputs, out |
| browser_window | window.list<br>window.focus<br>window.ensureAgent<br>window.resize | mutate | none | action, height, session, width, window_id |
| browser_wait_for | wait-for-element | read | none | operation_id, ref, selector, session, session_id, stable_ref, state, tab_id, timeout_ms |
| browser_cooperate_sync | cooperate.sync | read | none | context_lines, match_text, policy, session, settle, timeout_ms, wait_for, wait_not |
| browser_dialog | dialog.arm<br>dialog.status<br>dialog.accept<br>dialog.dismiss<br>dialog.list<br>dialog.handle | mutate | none | action, alert, confirm, id, prompt, prompt_text, queue, session, text |
| browser_ledger | （无协议方法） | mutate | none | action, id, outcome |
| browser_wait_ms | （无协议方法） | read | none | ms |
| browser_view | （无协议方法） | read | none | file, find |
| browser_press | press | mutate | none | force, key, ref, selector, session, stable_ref, trusted, wait_timeout |
| browser_hover | hover | mutate | none | force, ref, selector, session, stable_ref, trusted, wait_timeout |
| browser_select | select | mutate | none | ref, selector, session, stable_ref, value, wait_timeout |
| browser_drag | drag | mutate | none | button, capture, delta, duration_ms, hold_ms, image_dx, image_dy, image_x, image_y, mode, modifiers, observation_id, session, source, steps, target, timeout_ms, wait_timeout |
| browser_scroll_to | scroll-to | mutate | none | expect_revision, ref, selector, session, stable_ref |
| browser_wheel | wheel | mutate | none | delta_x, delta_y, modifiers, ref, selector, session, timeout_ms |
| browser_focus | focus | mutate | none | expect_revision, ref, selector, session, stable_ref |
| browser_blur | blur | mutate | none | expect_revision, ref, selector, session, stable_ref |
| browser_reload | reload | mutate | none | session, timeout_ms |
| browser_back | navigate-back | mutate | none | session, timeout_ms |
| browser_forward | navigate-forward | mutate | none | session, timeout_ms |
| browser_console | console | read | none | include_stack, limit, max_text_chars, session, since |
| browser_session_request_prepare | session.request_prepare | mutate | none | browser, incognito, no_focus, request_id, session |
| browser_session_request_status | session.request_status | read | none | request_id, session |
| browser_session_request_claim | session.request_claim | mutate | none | request_id, session |
| browser_session_request_cancel | session.request_cancel | mutate | none | request_id, session |
| browser_tab_borrow | tab.borrow | mutate | none | confirmation_timeout_ms, session, tab_id |
| browser_tab_return | tab.return | mutate | none | session, tab_id, timeout_ms |
| browser_inspect_html | get-html | read | none | expect_revision, ref, selector, session, stable_ref |
| browser_assist_emulate | emulate | mutate | none | device, dpr, geolocation, height, locale, mobile, reset, session, timezone, touch, ua, width |
| browser_assist_request_help | request-help | mutate | none | criteria, reason, session, timeout_ms |
| browser_assist_operation_await | operation.await | read | none | id, operation_id, out, overwrite, session, timeout_ms |
| browser_assist_operation_cancel | operation.cancel | mutate | none | id, operation_id, out, overwrite, session |
| browser_session_browsers | browsers | read | none | session |
| browser_session_list | session.list | read | none | session |

## 附录 B：`--json` 报告字段说明（给协议冻结/后续 WP 复用）

| 字段 | 含义 |
| --- | --- |
| `ours` / `bsk` | 95 / 55（顶层计数，脚本 `EXPECTED` 冻结口径） |
| `counts` | 工具数、schema 数、tool.* 方法数、共享类型数、wire 方法数、我方方法数、被映射方法数 |
| `coverage` | `exact/alias/family/definition-only/missing` 五档判定统计 |
| `missing_in_ours` | 方法级缺口（当前 `["record_await"]`） |
| `mcp_not_exposed` | 协议已支持但 MCP 未暴露（当前 4 个） |
| `extra_in_ours` / `extraCategorised` | 我方多出的 38 个工具；按 BSK 协议方法有无对应分两类（9 / 29） |
| `paramSummary.protocol` / `paramSummary.mcp` | 两层参数缺口的桶统计 |
| `paramGapIndex` | 去重后的参数缺口（名字/桶/备注/受影响 BSK 工具） |
| `bskTools[]` | 55 个 BSK 工具逐行：判定、我方方法、MCP 工具、参数集合、两层 diff |
| `paramGaps[]` | 有缺口的 BSK 工具行 |
| `extraTools[]` | 38 个 extra 工具逐行（含 tier/审批/BSK 对应物归类） |
| `tools[]` | 95 个我方工具逐行：方法、MCP 参数、required、tier、审批、参数来源 |
| `gate` | G0-6/MCP 判定（`PASS`/`WARN`/`FAIL` + 理由） |
| `checks[]` | 6 条不变量的 `ok/message` |

---

## 附录 C：本报告未做的事（避免过度解读）

- 未验证 BSK 参数的类型/范围/默认值与我方是否一致（只比名字归属与桶分类）。
- 未对 BSK 的 11 个 MCP action 工具做逐 action 参数比对（BSK 的 action 参数在 `tools.rs` 里由 `SessionArgs/PageArgs/...` 定义，属于 MCP 工具层而不是 `tool_*_params.json`；WP0.5 的口径是 95 vs 55，故未展开）。
- 未运行 BSK 二进制（本地没有 0.6.0 可执行文件），所有 BSK 事实均来自只读源码/JSON 解析。
