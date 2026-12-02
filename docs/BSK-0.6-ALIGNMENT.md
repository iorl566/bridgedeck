# BSK 0.6.0 对齐记录（BridgeDeck 0.3.x 未发布窗口）

参考基线：BrowserSkill `cli-v0.6.0` / `ext-v0.6.0`（2026-11-30），源码快照仅用于本地比对，不进入发布物。

## 已对齐（行为）

| 0.6.0 变更 | BridgeDeck 实现 | 验证 |
| --- | --- | --- |
| `open` 支持 `--wait-until networkidle` | open 接受 `load/domcontentloaded/networkidle/commit`，默认 `load` | CLI selftest |
| `open` 默认与 `navigate` 一致 | 默认改为 `load` | selftest |
| `press --hold-ms` | CLI 透传，扩展在 keyDown/keyUp 间保持，按命令超时截断 | 代码路径/单测 |
| DSH 一等 skill 目标 | `install-skill --harness dsh` 尊重 `$DSH_HOME` | 手动核对 |
| `DSH_SESSION_ID` 隐式 scope | 无显式 `BB_SESSION_SCOPE` 时作为 session scope 兜底 | 代码路径 |
| Open Agent Window minimized | `session start/open --minimized` → `windows.create state:'minimized'` | 代码路径 |
| select/text-transform 提取 | 表格单元格与 `<select>` 选中项按页面 CSS 输出 | 单元/夹具 |
| MCP 工具面补齐 | `ledger`、`wait_ms`、`view`，工具面 95；`session stop --all` | MCP selftest 216/216；SDK/审批/契约 68/68 |
| 空闲策略 | `BB_SESSION_IDLE`（默认 5m）自动停止空闲会话；`BB_DAEMON_IDLE`（默认 10m）无会话/扩展时退出 | selftest 404/404 |
| window resize 约束 | 返回实际宽高与 `constrained`，不再静默假装成功 | 代码路径 |
| `--out` 预校验 | screenshot/get-html/download/extract 在触达 daemon 前拒绝空路径、目录、缺失父目录 | CLI selftest |
| 后台整页截图 | 非显式 focus 时临时启用 `Emulation.setFocusEmulationEnabled`，结束后释放 | 代码路径 |
| wait-for-navigation 旧页 | 已有 pendingUrl/loading/URL 变化判定，复核确认已具备 | 代码复核 |
| 跨会话 download 排队 | 扩展增加浏览器全局下载槽，其他会话在自身超时内等待，超时返回 `E_SESSION_BUSY` + `waited_ms` | 代码路径 |

## 未照搬的架构项（明确理由）

### 协议 2.0
- BSK 0.6 把 `PROTOCOL_VERSION/MIN_COMPATIBLE` 提到 2.0，并重写 validators/typed EventFrame。
- BridgeDeck 当前 wire version 为 **2.0**（`PROTOCOL_CURRENT` = `MIN_COMPATIBLE_PROTOCOL` = `"2.0"`，`PROTOCOL_BASELINE` = `"1.9"`）。
  > ⚠️ **Phase 0 实测更正（2026-12-01）**：本行原文写"当前 wire version 为 1.9"，与代码不符。1.9 只是兼容基线，
  > 不是当前 wire version。据此推出的"本窗口不 bump"结论**已作废**——bump 早已发生。兼容矩阵需按 2.0 重算
  > （Phase 1 任务）。以 `protocol/manifest.json` 的 `protocolCurrent`/`minCompatible` 为准。
- 0.6 的**行为**（open wait-until、idle、MCP 工具面等）已在 1.9 上实现；协议版本号本身不改变能力。
- 决策：在下一个大版本（0.4.x）统一升级扩展+daemon+CLI，并提供兼容窗口；本窗口不 bump。

### MV3 runtime 注入（零税 content scripts）
- BSK 0.6 把 content scripts 改为按需 `chrome.scripting` 注入，普通浏览零开销。
- BridgeDeck 当前 4 个 content scripts 以 `document_start` + `all_frames` 静态注入（page-lib / human-watch / cooperation / record-capture）。
- 改造需要把页面库、协作 UI、录制捕获全部改为消息后注入，并处理 iframe/动态页面/录制时序；风险覆盖整条扩展主链路，不适合混在本次对齐窗口。
- 决策：记录为 0.4 性能专项；本窗口不做半套注入。

### 强类型 MethodSpec / Rust 内部拆分
- 属于内部实现与编译期约束，不产生用户可见能力差异；BridgeDeck 已有生成式 method catalog/schema 审计。
- 决策：不做 Rust 模块级照搬。

## 仍待处理（真实缺陷）

以下按 0.6.0 changelog 列出，尚未逐项复现/修复：

- ProseMirror 空编辑器（含 `ProseMirror-widget[contenteditable="false"]` 占位）的 `fill` 兼容细节。
- 录制/recipe 的部分边界修复。

已复核具备：bfcache back/forward（`waitForHistorySettled`）、导航中旧页判定、VOM 遮挡事实（`vom-visibility`）、contenteditable fill 基础路径。

## 发布状态

- 版本号仍为 0.3.4，未发布；上述改动处于未发布窗口。
- 完整回归通过后再决定 0.3.5（或 0.4.0）版本与发布节奏。
