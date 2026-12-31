# BridgeDeck

<p align="center">
  <img src="docs/assets/readme-banner.png" alt="BridgeDeck — 你的 Agent，你的浏览器，一条连接" />
</p>

<p align="center">
  <strong>你的 Agent，你的浏览器，一条连接。</strong><br />
  把已经登录的浏览器变成 Agent 的工作区。
</p>

<p align="center">
  <a href="https://microsoftedge.microsoft.com/addons/detail/ieflpefpmlmmlfgmpfakaglhgmcbcnig"><img src="https://img.shields.io/badge/version-0.5.7-2f6fed" alt="version" />
  <img src="https://img.shields.io/badge/Edge%20%E5%8A%A0%E8%BD%BD%E9%A1%B9-%E5%AE%89%E8%A3%85%E6%89%A9%E5%B1%95-2f6fed" alt="Edge 加载项" /></a>
  <a href="https://github.com/iorl566/bridgedeck/releases/latest"><img src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD-Windows%20%E5%AE%89%E8%A3%85%E5%8C%85-0b1220" alt="下载" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-64748b" alt="MIT" /></a>
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux%20%C2%B7%20Edge%2FChrome-334155" alt="平台" />
</p>

<p align="center">
  <a href="#看看实际效果">看看实际效果</a> ·
  <a href="#能做什么">功能</a> ·
  <a href="#安装">安装</a> ·
  <a href="#第一个任务">第一个任务</a> ·
  <a href="#浏览器控制与隐私">隐私</a> ·
  <a href="#文档导航">文档</a> ·
  <a href="docs/releases/0.5.7.md">更新日志</a>
</p>

**BridgeDeck 把你的 AI Agent 连接到 Chrome 或 Microsoft Edge，直接使用你已有的登录状态。** 交给它读取、点击、填表或排查问题；任务在独立的 **Agent Window** 中运行，需要时由你接手。已有标签页需要显式借用，任务结束后归还。默认只连接本机 daemon，不经过云端。

**Firefox 153+（标准模式）** 已提供独立 XPI 构建、配对助手与真实浏览器冒烟（`npm run e2e:firefox`）；**Enhanced Mode** 通过本地 BiDi 代理支持可信 click/hover/fill/press/drag/wheel、viewport/UA/locale/timezone/geolocation 仿真、浏览器级 console、原生对话框（alert/confirm/prompt/beforeunload）与原生 WebM 视频（`bridge browser enhance/status/restore-normal`；Rust 单文件 daemon 内建 helper（无 Node、daemon 托管 BiDi），Node CLI 用仓库 helper；`npm run e2e:firefox:enhanced`），daemon 原生托管与 native video/文件选择器等仍待补齐。能力、限制与安装方式见 [docs/firefox.md](docs/firefox.md)。

## 看看实际效果

<p align="center">
  <img src="docs/assets/demo.gif" alt="BridgeDeck：弹窗、快捷功能、录制与网站调试" width="860" />
</p>

<p align="center">
  <sub>弹窗 → 接管浮层（蓝色呼吸边框 + 卡片）→ 快捷功能，全部是真实界面。</sub>
</p>

## 用你熟悉的 Agent

BridgeDeck 不绑定模型，也不要求换 Agent。只要能调用本地命令，就能通过同一个 `bridge` CLI 使用：

| 接入方式 | 入口 | 适合 |
| --- | --- | --- |
| **CLI** | `bridge` / `node cli/bridge.mjs` | Codex、Claude Code、Cursor 等能跑 Shell 的 Agent |
| **MCP** | `node mcp/server.mjs`（100 个工具） | 支持 MCP 的客户端 |
| **DSH 插件** | `dsh-plugin/`（37 个工具） | DeepSeek Harness，带任务预览与截图结果 |
| **Node/Python SDK** | `import { connect } from 'browser-bridge/sdk'` / `sdk/python/browser_bridge.py` | 写 Node/TypeScript 或 Python 脚本、集成测试 |
| **内嵌技能** | `bridge install-skill` | 支持 skill 的宿主，一条命令装上使用说明 |
| **斜杠命令** | `bridge install-skill --harness <id> --commands` | Claude Code / Codex / Cursor 等把技能包装成 `/browser-bridge` |

`install-skill` 只写 `SKILL.md` + `references/`，这是自动发现/模型调用的技能格式；斜杠命令是宿主自己的命令层，需要 `--commands` 额外生成：

```powershell
bridge install-skill --harness claude-code --commands   # ~/.claude/commands/browser-bridge.md
bridge install-skill --harness codex --commands         # ~/.codex/prompts/browser-bridge.md
bridge install-skill --harness cursor --commands        # ~/.cursor/commands/browser-bridge.md
```

DSH 不需要命令文件：插件会通过 skills 服务注册内嵌技能，直接 `/browser-bridge` 使用。

## 能做什么

| 你想完成的事 | BridgeDeck 如何帮忙 |
| --- | --- |
| **用已有账号，做网站任务** | 复用浏览器登录态，读取文档、搜索内部网站，完成需要登录的网页流程。 |
| **一句指令，落实到操作** | VOM/AX 引用、点击、填写、选择、拖拽、滚轮、上传下载、可信输入；截取可见区域或整页。 |
| **Agent 操作，你来掌控** | 共享控制、人工输入检测、暂停/交回、借用标签页确认；任务在独立窗口里可见运行。[接管浮层](#浏览器控制与隐私) |
| **网页表格，导出即用** | 表格/列表提取为 JSON/CSV，保留列名、页面/iframe 来源、合并单元格与覆盖范围。[结构化提取](docs/architecture.md) |
| **操作出错，找到线索** | 关联操作、请求、响应正文、控制台与页面变化，检查性能与疑似重复请求，用规则或重放验证。[网站调试](docs/website-debugging.md) |
| **录下过程，随时回看** | 把一个已授权的任务标签页录制为无声 MP4，在扩展里预览、保存或删除。[任务视频](docs/video-recording.md) |
| **整页留档** | 自动滚动、手动拼接、仅可见区域三种长截图模式；无需 Agent 也能用。[长截图](docs/long-screenshot.md) |
| **页面就绪，再做下一步** | `wait-for-element`、`wait-for-navigation`、`--settle`，避免"点太早"。[排障](docs/troubleshooting.md) |
| **已经观察，按需复用** | `observe --save-full` 后用 `view` 搜索历史观察，不再重新抓页面。[架构与数据流](docs/architecture.md) |
| **浏览器与账号，选对再开工** | 浏览器实例命名、session 绑定、标签页移动；也可以让服务器上的 Agent 连接本机浏览器。[本地配对](docs/local-pairing.md) |
| **任务结束，记录可查** | 操作审计默认关闭，开启后可按任务回看每一步。[操作审计](docs/operation-audit.md) |

## 安装

BridgeDeck 由三部分组成：**浏览器扩展 + 本机 daemon + CLI**。扩展负责操作页面，daemon 与 CLI 负责把能力交给 Agent。

> **给 Agent 的安装页**：<https://iorl566.github.io/bridgedeck/>  
> 直接把 `https://raw.githubusercontent.com/iorl566/bridgedeck/main/AGENT_INSTALL.md` 交给任意能执行 Shell 的 Agent，它会自己完成 CLI/daemon/skill 安装并引导你装扩展。

### 方案 A：商店一键安装（推荐）

在 Microsoft Edge 加载项商店安装 **BridgeDeck**：

**[安装 Edge 扩展](https://microsoftedge.microsoft.com/addons/detail/ieflpefpmlmmlfgmpfakaglhgmcbcnig)**

扩展装好后打开弹窗，确认显示 **已连接**。daemon 会在第一次执行 `bridge` 命令时自动拉起。

其他浏览器扩展商店暂未上架；Chromium 内核浏览器用户可先用开发者模式加载 `extension/`，或解压发布页的 `BridgeDeck-extension-*.zip` 后加载。

### 方案 B：一行命令安装（Windows）

```powershell
irm https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.ps1 | iex
```

脚本查询最新 Release：0.5.1 起优先使用 exe-only 包（当前 0.5.7 为 `BridgeDeck-exe-0.5.7-win32-x64.zip`，仅含 `bridge.exe`），安装到 `%LOCALAPPDATA%\BridgeDeck\bridge.exe` 并生成 `bin\bridge.cmd`，无需 Node；旧 Release 没有 exe-only 包时回退到 CLI 便携包 / CLI bundle。需要自定义目录时：

```powershell
.\install-online.ps1 -Dest D:\Apps\BridgeDeck -AddToPath
```

也可以从 [Releases](https://github.com/iorl566/bridgedeck/releases/latest) 手动下载 `BridgeDeck-exe-0.5.7-win32-x64.zip`（仅 `bridge.exe`）；0.4.6 及更早的旧布局仍用 0.5.0 迁移包 `BridgeDeck-migration-0.5.0-win32-x64.zip`（见 [升级文档](docs/UPGRADE.md)）。0.5.4 的同版本扩展与插件在同一次 Release：`BridgeDeck-extension-0.5.7.zip`、`BridgeDeck-dsh-plugin-0.5.7.zip`。Windows 可能对未签名的 `bridge.exe` 显示“未知发布者”；发布流水线支持代码签名，证书配置见 [Windows 签名](docs/windows-signing.md)。

### 方案 B2：macOS / Linux

0.5.5 起 macOS / Linux 的 Rust 单文件包覆盖 Linux x64/arm64 与 macOS arm64/x64：`BridgeDeck-exe-0.5.5-<系统>-<架构>.tar.gz`（包内仅 `bridge`，不需要 Node）。0.5.4 已在四目标完成安装/CLI/MCP/preflight 与跨平台 unit / lift / gate；0.5.5 仅修复发布构建 profile（app 独立 workspace 未继承 strip/lto，Windows exe 13.64MB→7.24MB），无行为变化。更早版本或未覆盖架构仍可使用 0.5.0 的 Node 便携包；`install-online.sh` 会优先选择最新 Rust 单文件包，找不到时回退 CLI 便携包。一行安装：

```sh
curl -fsSL https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.sh | sh
```

也可以从 [0.5.0 Release](https://github.com/iorl566/bridgedeck/releases/tag/v0.5.0) 下载对应架构的包：

```sh
# macOS（Apple Silicon / Intel）与 Linux（x64 / arm64）
tar -xzf BridgeDeck-cli-0.5.0-darwin-arm64.tar.gz   # 或 darwin-x64 / linux-x64 / linux-arm64
cd BridgeDeck-cli-0.5.0-darwin-arm64
sh install.sh --add-to-path
bridge status
```

macOS 也可以安装签名并公证的 `.pkg`（0.5.0 Release 若提供；由发布流水线生成）：双击安装后运行 `bridge status`。`.pkg` 装到 `/usr/local/lib/bridgedeck`，更新时需要 `sudo bridge update install ...`；不想用 sudo 就用上面的 `tar.gz` + `install.sh` 装到用户目录。

未公证的 `tar.gz` 首次运行可能被 Gatekeeper 拦截，可在“系统设置 → 隐私与安全性”里允许，或改用 `.pkg`。

Linux 默认安装到 `${XDG_DATA_HOME:-$HOME/.local/share}/bridgedeck`，用 `--dest` 改目录；`--add-to-path` 会链接到 `~/.local/bin/bridge`。

<details>
<summary><b>方案 C：从源码加载（开发用）</b></summary>

1. 克隆仓库并确认 Node.js 20+（推荐 24）。
2. 打开 `edge://extensions`，开启"开发者模式"。
3. 选择"加载已解压的扩展"，指向 `extension/`。
4. 在扩展详情页允许无痕模式（如需要 InPrivate）。
5. 运行 `node cli/bridge.mjs doctor` 自检，再执行 `node cli/bridge.mjs status`。

</details>

### 登录自启动与连接排查

- 0.5.7 的 Windows 在线安装脚本会启动 daemon，并创建登录自启动快捷方式 `BridgeDeck Daemon.lnk`（`bridge daemon start`）；卸载脚本会移除它。可用 `-NoAutostart` 跳过注册。
- 如果扩展控制台持续出现 `ws://127.0.0.1:52900…` 的 `ERR_CONNECTION_REFUSED`，说明 **daemon 未运行**（扩展不会自行启动本地进程）：
  1. 运行 `bridge daemon start`（或重新运行在线安装脚本）；
  2. `bridge status` 应显示 `port 52900`、`browsers (1+)`；
  3. 扩展会在下一次重试（约 3 秒）自动连上。
- 52900–52909 全部 refused 时不要只重启扩展；先确认本机 52900 端口上的 daemon 在运行。
- Edge 商店的 `_metadata` 是商店注入的校验目录，**不要**把商店安装目录再“加载解压的扩展”；商店安装/更新即可。

### 方案 D：让 Agent 自己装

把下面这句话发给你的 Agent：

```text
Set up BridgeDeck on this machine by following
https://raw.githubusercontent.com/iorl566/bridgedeck/main/AGENT_INSTALL.md
```

Agent 会按指南把 CLI 与 daemon 装到用户目录（`%LOCALAPPDATA%\BridgeDeck`，可用 `-Dest` 改），再引导你装扩展或自行解压加载；不会写死盘符，也不会动你的其它文件。安装与验证步骤见 [AGENT_INSTALL.md](AGENT_INSTALL.md)。

## 打包与体积

发布扩展包使用**我们自己的源码树打包**（`node tools/build-extension.mjs`）：把 `extension/` 逐文件
校验后打成 `dist/BridgeDeck-extension-<version>.zip`（文件数与体积随构建变化，以 `dist/` 实际产物为准），保持模块边界、
方便审核与按文件升级；`tools/verify-extension-package.mjs` 会解压校验 manifest、service worker、
content script 与全部静态 import 引用。

```bash
node tools/build-extension.mjs          # -> dist/BridgeDeck-extension-<version>.zip
node tools/verify-extension-package.mjs # 解压 + 加载/引用校验
```

## 第一个任务

装好并显示"已连接"后，对 Agent 说：

```text
用 BridgeDeck 打开 https://example.com，总结页面内容，完成后结束浏览器会话。
```

Agent 会在独立的 Agent Window 里打开页面、读取内容、返回总结，然后结束任务。

<details>
<summary><b>直接试用 CLI</b></summary>

```powershell
node cli/bridge.mjs session start --json    # 记下 session_id
node cli/bridge.mjs navigate https://example.com --session <id>
node cli/bridge.mjs observe --session <id>
node cli/bridge.mjs screenshot --out example.png --session <id>
node cli/bridge.mjs session stop <id>
```

只有一个 session 时可省略 `--session`。完成或失败后都应结束会话；借用的标签页会归还。

</details>

## 浏览器控制与隐私

**Agent Window 共享所选浏览器的登录态，它不是独立账号，也不是安全沙盒。** Agent 可以使用已登录网站授予的权限执行操作，请选择你信任的 Agent 和任务。

扩展提供三个开关，默认全部开启：

| 设置 | 控制什么 |
| --- | --- |
| **控制提示** | 显示接管卡片与蓝色呼吸边框。关闭后立即移除所有页面上的浮层，再打开立即恢复。 |
| **借用标签页前确认** | Agent 接管你已有的标签页之前先请求确认。关闭后允许免确认借用；该开关只能由你在扩展弹窗修改。 |
| **允许请求人工协助** | 允许 Agent 请你处理登录、验证或其他需要本人参与的步骤。关闭后请求会直接被拒绝。 |

BridgeDeck 没有必须使用的云服务，也不收集产品遥测。扩展不会自行调用 AI 提供商；自动化结果只交给本机 daemon 和你选择的 Agent。

| 可选记录 | 保存位置 | 需要知道的事 |
| --- | --- | --- |
| **网站调试** | 本机浏览器配置 | 保留请求、响应正文、控制台与页面变化；可能包含敏感信息，导出前请检查。 |
| **操作审计** | daemon 所在主机的 `~/.browser-bridge/audit`（或 `BB_HOME`） | 默认关闭；只记录任务与操作元数据。 |
| **任务视频** | 本机浏览器配置；导出副本在指定位置 | 主动开启后录制单个已授权标签页，无声 MP4；临时文件会被清理。 |
| **长截图 / 截图** | 你指定的输出路径 | 只在执行命令时写入，不自动上传。 |

调试与视频功能都支持导出和删除；脱敏只能覆盖已知敏感字段，不能保证完全移除敏感信息。视频画面不会自动脱敏，分享前请检查可见内容。

## 已知行为与限制

这些是设计如此、不是缺陷：

- **窗口路由**：外部链接或手动新建的标签落进 Agent Window 时，会被移回你最近使用的普通窗口；没有普通窗口时会新建一个。移动发生在创建之后，标签可能短暂出现再被移走。
- **标签移出即结束**：把受控标签拖出原 Agent Window 会结束整个会话，页面保留在原地，控制标识移除；拖回去不会自动恢复任务。
- **弹窗取焦**：网页打开原生弹窗时，Chrome 仍可能激活窗口。Chrome 公开扩展 API 无法保证完全没有瞬时激活。
- **截图与浮层**：CDP 截图不包含 Shadow DOM 里的接管浮层；需要看浮层时用系统截图或直接看窗口。
- **未配对连接**：本机未配对仍可使用，但弹窗会显示身份未验证；严格模式可关闭该回退。

## 更多用法

- **整页截图**：`bridge screenshot --mode auto --out page.png`，或在弹窗里打开"长截图"。[长截图](docs/long-screenshot.md)
- **指定浏览器**：`bridge browsers` 查看实例，`bridge session start --browser "工作账号"` 绑定。[本地配对](docs/local-pairing.md)
- **多 Agent 并行**：`session start --agent-name … --project …`，之后用 `--session-scope <名字>` 或 `BB_SESSION` 选会话。[会话作用域](docs/scope.md)
- **共享同一 tab**：`session start --tab <id> --share`（默认共享写）；需要单写者仲裁用 `--control exclusive`，再用 `session control / claim-control / release-control / handoff` 管理控制权与租约。[共享 tab](docs/SHARED-TAB.md)
- **远程连接**：扩展通过 WSS 连接服务器上的 daemon；server 模式需显式 TLS 证书与公网地址。[远程 server](docs/remote-server.md) · [本地配对](docs/local-pairing.md)
- **任务视频**：`bridge video start --duration 60s --quality high`。[视频录制](docs/video-recording.md)
- **操作审计**：`bridge audit list --limit 20`。[操作审计](docs/operation-audit.md)
- **网站调试**：`bridge debug start` → `debug requests` → `debug archive --output debug.json`。[网站调试](docs/website-debugging.md)
- **Trace 可视化**：`bridge record export --out trace` → `bridge trace view trace/trace.json`。[Trace Viewer](docs/trace-viewer.md)
- **MCP / 插件**：`node mcp/server.mjs`、`dsh-plugin/`。[MCP](docs/mcp.md)
- **Node/Python SDK**：`import { connect } from 'browser-bridge/sdk'` / `from browser_bridge import connect`，链式风格的 `newPage()` / `page.click()`。[SDK](docs/sdk.md)

## 命令索引

<!-- bridge-commands:start（由 tools/readme-commands.mjs 生成，勿手改）-->
> 本段由 `node tools/readme-commands.mjs` 从 `cli/lib/command-specs.mjs` 生成，`--check` 漂移即失败；参数表与示例用 `bridge help <命令>` 查看。

| 命令 | 子命令 | 风险 | 说明 |
| --- | --- | --- | --- |
| `bridge session` | start / prepare / claim / cancel / request / stop / run-log / pause / resume / rebind / list / control / claim-control / release-control / handoff | `browser_mutation`（浏览器状态变更）<br>`daemon_state`（daemon 状态变更）<br>`read_only`（只读） | 会话生命周期、会话内控制权与 run log |
| `bridge tab` | list / new / close / select / move / borrow / return / cleanup / alias / aliases / policy | `read_only`（只读）<br>`browser_mutation`（浏览器状态变更）<br>`daemon_state`（daemon 状态变更） | 标签页列表、创建、关闭、移动、别名与借用 |
| `bridge plan` | （无子命令） / step / view | `browser_mutation`（浏览器状态变更）<br>`read_only`（只读） | 把多个动作合并成一次 RPC（带观察与 after 校验） |
| `bridge replay` | （无子命令） | `browser_mutation`（浏览器状态变更） | 回放 Trace v3（record export 产物） |
| `bridge step` | （无子命令） | `browser_mutation`（浏览器状态变更） | 执行单个协议动作（等价 plan 的单步） |
| `bridge view` | （无子命令） | `read_only`（只读） | 查看观察缓存（或本地观察文件） |
| `bridge recipe` | list / show / save / draft / approve / run / rm | `read_only`（只读）<br>`local_write`（本地写入）<br>`human_gate`（人工闸门）<br>`browser_mutation`（浏览器状态变更） | 回放配方：列表/查看/保存/草拟/审批/执行/删除 |
| `bridge open` | （无子命令） | `browser_mutation`（浏览器状态变更） | 一步式：新建会话（可选直接导航/观察） |
| `bridge extract` | （无子命令） / discover / table / list | `read_only`（只读） | 表格/列表导出（JSON/CSV、覆盖度、游标分页） |
| `bridge wait-for-element` | （无子命令） | `read_only`（只读） | 等待元素满足状态（超时不是错误：satisfied=false 且退出码 0） |
| `bridge wait-for-navigation` | （无子命令） | `read_only`（只读） | 等待页面导航完成 |
| `bridge video` | start / stop / status / save / verify / durability / list / prune / discard / recover / info / merge / split / trim | `browser_mutation`（浏览器状态变更）<br>`read_only`（只读）<br>`daemon_state`（daemon 状态变更）<br>`local_write`（本地写入） | 录屏：开始/停止/查询/保存/校验/恢复/裁剪/合并/分段/清理 |
| `bridge longshot` | recover | `local_write`（本地写入） | 长截图：从落盘分片恢复整图（校验 hash/缺片） |
| `bridge record` | start / stop / status / await / list / export | `browser_mutation`（浏览器状态变更）<br>`read_only`（只读）<br>`local_write`（本地写入） | 操作录制：记录用户操作并导出 Trace v3 |
| `bridge debug` | start / stop / status / requests / request / console / pages / performance / aggregate / duplicates / coverage / capabilities / pinned / pin / unpin / activity / operations / operation / journal / history / har / har-import / ws / export / archive / archives / query / evidence / analyze / rule_add / rule_list / rule_enable / rule_disable / rule_remove / rule_clear / rule_export / rule_import / fetch_probe / replay | `browser_mutation`（浏览器状态变更）<br>`read_only`（只读）<br>`local_write`（本地写入） | 调试采集：请求/控制台/WS/性能/规则/HAR/证据/归档/操作审计 |
| `bridge trace` | start / status / stop / diff / summary / view | `browser_mutation`（浏览器状态变更）<br>`read_only`（只读）<br>`local_write`（本地写入） | 性能追踪：start/stop/status 采集，summary/diff/view 离线分析 |

覆盖面：16 个命令 / 112 个子命令；参数层严格校验（未知 flag / 子命令 / 枚举越界在发 RPC 前退出 2）。
支持 `--dry-run` 预检（该命令全部子命令）：`video`、`longshot`、`record`、`debug`、`trace`。
<!-- bridge-commands:end -->

## 升级与版本兼容

CLI、daemon、扩展、DSH 插件应保持同一版本使用新功能。

### 0.5.6 → 0.5.7（Windows / macOS / Linux）

0.5.7 是 0.5.6 的修复版本：修复 `bridge daemon start` 默认状态目录与端口（改到 `%LOCALAPPDATA%\BridgeDeck\state`，自动端口落在 52900–52909），使扩展可直接连接；补齐 VOM `search` 语义行与细节测试。Windows / Linux x64/arm64 / macOS arm64/x64 单文件包与 extension 0.5.7、DSH 插件同一次 Release 发布；Edge 商店扩展 0.5.6 已上架、0.5.7 审核中。详见 [0.5.7 更新日志](docs/releases/0.5.7.md)。

### 0.5.5 → 0.5.6（Windows / macOS / Linux）

0.5.6 是 0.5.5 的功能更新版本：新增增量 VOM diff（sync/step/plan）、sync --start-line、step/plan 默认 compact、record 网络采集（--capture-network，trace.requests/step_id/脱敏 URL）、diagnostics export、private_key/passphrase 脱敏、VOM 空告警/搜索容器降噪；Firefox 162 与 ESR 153 双版本标准 49/49 + Enhanced 34/34 + daemon 8/8；D10 222/222（Rust 单 exe）。

### 0.5.4 → 0.5.5（Windows / macOS / Linux）

0.5.5 是 0.5.4 的构建修复版：`rust/app` 是独立 workspace，之前没有继承 `rust/Cargo.toml` 的 release profile，release exe 退回默认 opt-level=3 且未 strip（Windows 解压后 13.64MB）。本版在 `rust/app/Cargo.toml` 显式启用 `opt-level="z"`、LTO、`codegen-units=1`、`panic="abort"`、`strip=true`，Windows exe 降到 **7.24MB**（Release zip 约 3MB），D4 体积门重新满足；功能与 0.5.4 相同。

- Windows：`bridge daemon stop` → 用 0.5.5 的 `bridge.exe` 覆盖安装目录 → `bridge daemon start` → `bridge --version` 核对 `0.5.5`。
- macOS / Linux：解压对应架构 tar.gz（或 `install-online.sh`）→ `bridge --version` 核对 `0.5.5`。
- 回退：Windows 换回 0.5.4 的 `bridge.exe` 与同版本扩展/插件；macOS / Linux 回退到 0.5.4。详见 [升级文档](docs/UPGRADE.md) 与 [0.5.5 行为记录](docs/releases/0.5.5-evidence.md)。

### 0.5.3 → 0.5.4（Windows / macOS / Linux）

0.5.4 修复 0.5.3 验证中发现的问题：Intel macOS 远程 TLS 证书重复 BasicConstraints、Linux arm64 clippy、Intel macOS 性能门禁、`install-online.sh` 的 API 限流回退；并补齐四目标验证。附件仍为 5 个单文件包 + 同版本扩展/插件 + 签名清单（共 10 个）：`BridgeDeck-exe-0.5.7-win32-x64.zip`、`BridgeDeck-exe-0.5.4-{linux-x64,linux-arm64,darwin-arm64,darwin-x64}.tar.gz`、`BridgeDeck-extension-0.5.7.zip`、`BridgeDeck-dsh-plugin-0.5.7.zip`。

- Windows：`bridge daemon stop` → 用 0.5.4 的 `bridge.exe` 覆盖安装目录 → `bridge daemon start` → `bridge --version` 核对 `0.5.4`。
- macOS / Linux：解压对应架构的 tar.gz（或运行 `install-online.sh`）→ `bridge --version` 核对 `0.5.4`。
- 回退：Windows 换回 0.5.3 的 `bridge.exe` 与同版本扩展/插件；macOS / Linux 回退到 0.5.3 / 0.5.2 补传包或 0.5.0 便携包。0.5.3 的 macOS x64 包在旧 OpenSSL 环境存在远程 TLS 问题，需要远程入口时请用 0.5.4。
- 详见 [升级文档](docs/UPGRADE.md) 与 [0.5.4 行为记录](docs/releases/0.5.4-evidence.md)。

### 0.5.2 → 0.5.3（Windows / macOS / Linux）

0.5.3 把 macOS / Linux 的 Rust 单文件 `bridge` 纳入发布；Windows 仍为 `BridgeDeck-exe-0.5.3-win32-x64.zip`（仅 `bridge.exe`），并新增 Linux x64/arm64 与 macOS arm64/x64 的 `BridgeDeck-exe-0.5.3-<平台>-<架构>.tar.gz`（包内仅 `bridge`）。扩展与插件同版本发布：`BridgeDeck-extension-0.5.3.zip`、`BridgeDeck-dsh-plugin-0.5.3.zip`。

- Windows：`bridge daemon stop` → 用 0.5.3 的 `bridge.exe` 覆盖安装目录 → `bridge daemon start` → `bridge --version` 核对 `0.5.3`。
- macOS / Linux：解压对应架构的 tar.gz 后把 `bridge` 放到 `PATH`（或直接用 `install-online.sh` 安装到 `~/.local/bin/bridge`），`bridge --version` 核对 `0.5.3`，再按需启动 daemon。
- `--sandbox vm` 已在 0.5.2 移除；从 0.5.1/0.5.0 直接升级到 0.5.3 时沿用同一迁移说明。
- 回退：Windows 换回 0.5.2 的 `bridge.exe` 与同版本扩展/插件；macOS / Linux 回退到 0.5.0 便携包（0.5.2 无 Unix 包）。旧布局（0.4.6 及更早）继续用 0.5.0 迁移包。详见 [升级文档](docs/UPGRADE.md)。

### 0.5.1 → 0.5.2（Windows 单文件）

0.5.2 继续只发布 `BridgeDeck-exe-0.5.2-win32-x64.zip`（包内仅 `bridge.exe`），并修复 Linux/macOS 源码构建与跨平台测试；同时移除 `--sandbox vm` 兼容别名。

1. `bridge daemon stop`
2. 用新包里的 `bridge.exe` 覆盖安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`）中的同名文件；
3. `bridge daemon start`
4. `bridge --version` 核对 `0.5.2`；`bridge doctor` 的 `install-layout` 应为单文件。

- `exec` 仍默认使用内置 QuickJS；`--sandbox vm` 现在返回参数错误（`E_ARG_USAGE`），请改用 `--sandbox quickjs`（默认）或 `--sandbox evaluate`。需要 `async/await` / timers 的页面脚本请用 `evaluate`。
- 扩展与插件 0.5.2 在同一次 Release（`BridgeDeck-extension-0.5.2.zip`、`BridgeDeck-dsh-plugin-0.5.2.zip`），建议一起更新；回退到 0.5.1 时同步换回 0.5.1 的 `bridge.exe` 与扩展/插件。
- 旧布局（0.4.6 及更早）继续用 0.5.0 迁移包升级；macOS / Linux 继续使用 0.5.0 便携包。
- **2026-12-25 补传**：v0.5.2 Release 也补上了 4 个 macOS/Linux 单文件包（版本 0.5.2；Linux x64/arm64 与 macOS x64 已验证安装/CLI/MCP，macOS arm64 运行时待 runner）；`install-online.sh | BRIDGEDECK_VERSION=0.5.2 sh` 可安装。详见 [升级文档](docs/UPGRADE.md)。

### 0.5.0 → 0.5.1（Windows 单文件）

0.5.1 只发布 `BridgeDeck-exe-0.5.1-win32-x64.zip`（包内仅 `bridge.exe`）：

1. `bridge daemon stop`
2. 用新包里的 `bridge.exe` 覆盖安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`）中的同名文件；
3. `bridge daemon start`
4. `bridge --version` 核对 `0.5.1`；`bridge doctor` 的 `install-layout` 应为单文件。

扩展与插件 0.5.1 在同一次 Release（`BridgeDeck-extension-0.5.1.zip`、`BridgeDeck-dsh-plugin-0.5.1.zip`），建议一起更新；回退时先停 daemon，换回 0.5.0 的 `bridge.exe` 并同步回退扩展/插件，再启动并核对 `0.5.0`。也可以重新运行 `install-online.ps1` 完成替换；若存在 `.bridge-install.json`，它会同步版本记录。旧布局（0.4.6 及更早）继续用 0.5.0 迁移包升级；macOS / Linux 继续使用 0.5.0 便携包。详见 [升级文档](docs/UPGRADE.md)。

### 带完整便携包的版本（0.5.0 及更早）

推荐用一条命令完成“装新 → 试跑 → 原端口重启”：

```sh
bridge update install --from BridgeDeck-cli-0.5.0-linux-x64.tar.gz
```

它会先停旧 daemon、备份当前安装、覆盖 CLI/daemon/lib，再用**原端口**启动新 daemon 并校验版本；启动失败或版本不符会自动回滚并重启旧版本。备份保留在安装目录的 `.rollback/` 下，也可以手动回滚：

```sh
bridge update install --rollback .rollback/<timestamp>/
```

手动升级的顺序：

1. 先更新 CLI（单文件替换 `bridge.exe`，或替换 `bin/bridge` / 重新运行安装包）；
2. 重启 daemon：`bridge daemon restart`；
3. 再更新扩展（商店更新，或从 Release 重新加载解压目录）；
4. 最后更新 DSH 插件并重启 profile。

商店版本会因审核滞后于仓库；本 README 描述的是当前仓库能力。版本变化见 [更新日志](docs/releases/0.5.7.md) 与 [Releases](https://github.com/iorl566/bridgedeck/releases)。

## 文档导航

| 你想做什么 | 文档 |
| --- | --- |
| 让 Agent 自动安装 | [Agent 安装指南](AGENT_INSTALL.md) |
| 了解进程、扩展与数据流 | [架构](docs/architecture.md) |
| 排查请求/接口问题 | [网站调试](docs/website-debugging.md) |
| 截取长页面 | [长截图](docs/long-screenshot.md) |
| 录制并保存任务视频 | [视频录制](docs/video-recording.md) |
| 回看任务操作记录 | [操作审计](docs/operation-audit.md) |
| 回放 Trace 步骤 | [Trace Viewer](docs/trace-viewer.md) |
| 检查文字/按钮对比度 | [VOM 颜色对比度](docs/visual-contrast.md) |
| 查看方法参数 schema | [协议 schema](docs/schema.md) |
| 连接服务器上的 Agent | [远程 server](docs/remote-server.md) · [本地配对](docs/local-pairing.md) |
| 多会话/多 Agent 选会话 | [会话作用域](docs/scope.md) |
| 调试器何时挂载/分离 | [调试器生命周期](docs/debugger-lifecycle.md) |
| 了解预写意图账本 | [意图账本](docs/intent-ledger.md) |
| 减少大页面重复观察 | [观察增量](docs/observation-delta.md) |
| 在 MCP 客户端里使用 | [MCP](docs/mcp.md) |
| 在 Node/TypeScript 里调用 | [Node/Python SDK](docs/sdk.md) |
| 在 Python 里调用 | [Node/Python SDK](docs/sdk.md) |
| 了解协议与消息 | [协议](docs/PROTOCOL.md) |
| 遇到问题先看 | [排障](docs/troubleshooting.md) |
| 安全边界与凭据 | [安全](docs/security.md) |
| 构建与签名 | [Windows 签名](docs/windows-signing.md) · [macOS 签名与公证](docs/macos-signing.md) · [发布清单签名](docs/release-signing.md) |

## 面向开发者

```powershell
node --test tests/unit/*.test.mjs   # 单元测试
node tests/cli/selftest.mjs         # CLI 全链路
node tests/mcp/selftest.mjs         # MCP
node tools/e2e.mjs                  # 端到端（默认同步 docs/assets 截图；BB_E2E_SYNC_DOCS=0 可关闭）
node tools/build-extension.mjs      # 重建扩展 zip（dist/BridgeDeck-extension-<version>.zip）
node tools/package-portable.mjs     # 当前平台便携包（Windows zip / macOS+Linux tar.gz）
node tools/package-portable.mjs --platform linux --arch arm64   # 交叉打包（下载对应 Node 运行时）
bash tools/build-macos-pkg.sh --stage <dir> --version 0.5.0 --out dist/x.pkg   # 仅 macOS
node tools/release.mjs --check      # 发布产物一致性
node tools/commit-msg-check.mjs --all   # 提交信息与提交身份检查（CI 同跑）
git config core.hooksPath .githooks      # 可选：本地提交时自动检查提交信息
```

提交信息保持中性：用 `feat/fix/docs/chore: 更新/修复 <模块>` 或 `release: BridgeDeck x.y.z`，不要写第三方名称、版本对比口径、内部编号或过程用语；文件内容另由命名与仓库卫生检查约束。

CI 共 10 条流水线：`ci.yml`（三平台测试 + 交叉打包）、`quality.yml`、`real-browser-e2e.yml`、`publish-cli.yml`（手动预发布）、`release-all.yml`、`release-cli.yml`、`release-extension.yml`、`release-dsh-plugin.yml`、`release-store.yml`、`sign-release.yml`。

```text
cli/            CLI 入口
daemon/         本机 WebSocket daemon
extension/      MV3 扩展（src/ 为逐模块镜像）
lib/            共享库
mcp/            MCP server
protocol/       协议清单与冻结产物
sdk/            Node SDK（链式薄封装）
dsh-plugin/     DSH 宿主插件
skill/          内嵌 Agent 技能
translation/    多语言文案
vendor/quickjs/ 运行时依赖（exec 沙箱）
bin/            CLI 启动器
tests/          单测与调用方自测
tools/          E2E、构建、签名、发布校验
docs/           用户文档与发布记录
```

仓库只提交产品与用户文档：过程材料（`reports/`、阶段/对比报告、分析记录）、旧架构目录（`apps/`、`crates/`、`packages/` 等）与临时产物都留在本地磁盘、不入库。规则与一次性清理步骤见 [docs/repo-layout.md](docs/repo-layout.md)，校验命令 `npm run repo:check`。

欢迎通过 [Issues](https://github.com/iorl566/bridgedeck/issues) 报告问题或提出建议；附浏览器证据前请先移除敏感数据。提交较大改动前建议先跑上面这组测试。

## 质量与可验证性

- **测试**（2026-12-03 口径）：单测 5,356、CLI 自检 404、MCP 自检 216、Python 181；真实 Edge E2E **222 条**（JS 与 TS 产物双栈，均含公开用例）。
- **门禁**：协议 4 门禁、质量/长尾/性能预算/体量/依赖/文档/编码/模块加载等 15+ 类，全部可本地复跑。


```bash
npm test                     # 主要门禁（CLI/扩展/MCP/配对/TLS/E2E）
node --test 'tests/unit/*.test.mjs'
```

## 多语言与贡献

界面目前提供中文与英文；扩展文案在 `extension/ui/i18n.js`，文档以中文为主。欢迎补充翻译、修正文档或提交聚焦的 PR。

## License

[MIT](LICENSE)
