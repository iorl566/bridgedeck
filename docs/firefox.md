# Firefox 支持

BridgeDeck 对 Firefox 153+ MV3 提供 **标准模式（extension-only）**；并通过本地 Node BiDi 代理提供 **Enhanced Mode**（可信输入全项、原生对话框、emulate、BiDi evaluate、browser console 等）。daemon 原生的 `browser enhance/status/restore-normal`、原生 dialog/beforeunload、browser console、native video、原生文件选择器仍未实现，详见下方「未完成项」。

## 构建与安装

```sh
npm run build:extension:firefox -- --esbuild <esbuild> --port 52900 --out dist/bridge-firefox.xpi
```

- `--port` 必须与 daemon 端口一致（默认 52900）；发布/测试环境可用 `--bidi-port` 之外的其它端口。
- 构建会生成单文件 `background-bundle.js` / `offscreen-bundle.js`，并把 XPI 内脚本扁平化到根目录（Firefox 临时 addon 不能加载子目录脚本/模块）。
- Firefox 发行版不允许安装未签名扩展。开发/自测可用 `npm run firefox:pair`：
  ```sh
  npm run firefox:pair -- --xpi dist/bridge-firefox.xpi --port 9345 --daemon-port 52900
  ```
  它会用 `--remote-debugging-port` 启动临时 profile 的 Firefox，通过 BiDi `webExtension.install` 安装临时 XPI，然后释放 BiDi 会话。**该方式会让 `navigator.webdriver=true`**，且 Firefox 重启后临时扩展消失；正式分发需要 AMO 签名或用户手动安装。

## 标准模式已支持

- 会话/窗口/标签页/导航/等待、VOM observe、snapshot、read、extract、get-html、screenshot；`evaluate` 在标准模式返回 `E_USER_ABORTED`，需 Enhanced Mode（BiDi `script.evaluate`）；
- fill/click/hover/press/drag/wheel 等合成输入，结果带 `input_fidelity: "synthetic"`；
- 显式 `--trusted` 返回 `E_USER_ABORTED`（需要 Enhanced Mode，不会静默伪造 isTrusted）；
- console 页面级日志（`webNavigation.onCommitted` 尽早安装 MAIN hook；`<head>` 同步日志仍可能错过）；
- 网络抓包/正文（`webRequest` + `filterResponseData`）、debug 请求/操作流；
- 文件上传、录制、对话框页面 hook（alert/confirm/prompt；`<head>` 同步与 `beforeunload` 不在标准 hook 范围）；
- 视频：`video start` 降级为 `tabs.captureTab` 轮询（`degraded: true, degradation: "capture_tab_polling"`），输出 MP4；这是外部实现标准模式的 fallback 路径；
- `sync --find/--start-line/--save-full`（复用 observe 检索/落盘）；`open`/`sync` 默认 compact（4 KiB 软限 / 6 KiB 硬限）。

## Enhanced Mode（本地 BiDi 代理，部分）

Firefox RemoteAgent 会拒绝扩展页面的 WebSocket Origin，因此扩展不直连 RemoteAgent；`tools/firefox-enhance.mjs` 启动 Firefox、安装临时 XPI，并作为本地代理持有 BiDi 会话，扩展通过 `ws://127.0.0.1:<proxy-port>/bidi` 使用 Enhanced 能力。

```sh
# 推荐：由 CLI 管理 helper 生命周期（Node CLI 与 Rust CLI 均支持 browser 子命令）
bridge browser enhance --wait --headless --esbuild <esbuild>
bridge browser status
bridge browser restore-normal

# 或直接运行 helper（保持进程运行）
npm run firefox:enhance -- --xpi dist/bridge-firefox.xpi --headless --port 9345 --proxy-port 9346 --daemon-port 52900
```

- `browser enhance` 会启动 `tools/firefox-enhance.mjs`（XPI 未提供时用 `--port <daemon-port> --bidi-port <proxy-port>` 构建）并等待代理就绪；`status` 显示 `enhanced/normal`、helper PID 与代理端口；`restore-normal` 停止 helper 与 Firefox。
- 默认使用临时 profile；`--profile <dir>` 可指向已有 Firefox profile（需先关闭该 Firefox）。指定 profile 时：首次把已有 `user.js` 备份为 `user.js.bridge-backup`，追加 BridgeDeck 标记块（`remote.prefs.recommended=false` 等），`restore-normal` 恢复备份/移除标记块并删除 marker；默认临时 profile 在 restore 时移除创建的 `user.js`。永久隐私浏览 profile（`browser.privatebrowsing.autostart=true`）会被拒绝（`enhance_unsupported`，不启动 Firefox）；若 profile 开启 clear-on-shutdown/sanitize-on-shutdown，`browser enhance` 结果会带 `warnings:["clear-on-shutdown"]` 提示（不阻止启动、不静默清除）。`browser enhance --profile <dir> --force` 会先关闭正在使用该 profile 的 Firefox（显式同意）再进入 Enhanced；不带 `--force` 时需先手动关闭。`restore-normal` 会对 `--profile` 以普通模式重新拉起 Firefox。
- **Rust 单文件 CLI / daemon**：`browser enhance` 优先经 daemon RPC `browser.enhance` 由 **daemon 进程内**启动并托管内置 helper（BiDi/WS 代理、原生视频端点都在 daemon 内；无外部 helper 进程、无 Node；需要 XPI，默认 `dist/bridge-firefox.xpi`）；daemon 不可用时回退自身隐藏子命令 `__firefox-enhance`，再回退 `tools/firefox-enhance.mjs` + Node。Node CLI 若连接的是支持 `browser.enhance` RPC 的单文件 daemon，也走 daemon 内建托管；Node daemon 路径仍回退 Node helper。
- 已支持：`evaluate` 经 BiDi `script.evaluate`（`via:"bidi"`，Firefox 构建零 eval）；`click/hover --trusted` 走 BiDi `input.performActions`（`isTrusted=true`、`input_fidelity: "trusted"`；未显式 `--trusted` 的默认 click 也会走 BiDi）；`fill --trusted`（BiDi 可信点击聚焦 + Control+A/退格 + 逐字符真实按键，读回 `actual_value`）与 `press --trusted`（常见按键/组合键映射为 WebDriver 键码）；`drag --trusted`（非 HTML5 的指针拖拽经 BiDi pointer actions，支持 `--modifiers` 与 `--duration`；pointerdown/pointerup `isTrusted=true`）；源元素为 HTML5 `draggable` 时自动识别并走页面库合成 `dragstart/dragover/drop` 回退（`--html5` 同样；非 trusted，实测 drop 触发）；`wheel --trusted`（BiDi wheel source `scroll`，真实 wheel 事件 `isTrusted=true`，返回 `scrollY/scrollX` 并在页面不可滚动时换点重试）；**native screencast 视频**（Enhanced：BiDi `browsingContext.startScreencast` + `stopScreencast {screencast}`，helper 写 WebM 并通过本地 HTTP 回读；`video start/stop/save` 返回 `mode:"bidi-native"`、`mime:"video/webm"`；标准模式仍 captureTab 降级 MP4）；emulate 的 `viewport/deviceScaleFactor/userAgent`（真实 `browsingContext.setViewport` / `emulation.setUserAgentOverride`）与 `locale/timezone/geolocation`（Firefox 162 BiDi 不可用时回退页面级 hook：`navigator.language/languages`、`Intl.DateTimeFormat` locale/`timeZone`、`Date.prototype.getTimezoneOffset`、`navigator.geolocation` 回调；`applied.locale_via/timezone_via/geolocation_via:"page-hook"`；reset 恢复）；`console --include-browser` 合并 BiDi `log.entryAdded` 浏览器级日志（条目带 `source:"browser"`，结果带 `browser.mode:"bidi"`）；**原生对话框（alert/confirm/prompt/beforeunload）**经 BiDi `browsingContext.userPromptOpened` + `handleUserPrompt` 按 `dialog arm` 策略自动 accept/dismiss 并记入 `dialog list`（`auto:true`、`mode:"bidi"`；`session.new` 设置 `unhandledPromptBehavior: ignore` 以避免被自动 dismiss）；Enhanced 下不再安装页面 hook，标准模式仍使用页面 hook。
- 受 Firefox 162 限制：`emulation.setLocaleOverride` / `setTimezoneOverride` / `setGeolocationOverride` 返回 invalid argument；locale/timezone/geolocation 由页面级 hook 兜底（非浏览器级；非法时区不安装），成功时从 `errors` 移除对应项；touch 仿真明确 `E_NOT_SUPPORTED`。
- 未支持：Node daemon 路径的 daemon 内建 helper（仅 Rust 单文件 daemon 内建；Node CLI 经 Node helper）；原生文件选择器（Firefox 162 能收到 `input.fileDialogOpened` 事件，但 `input.setFiles` 返回 `unsupported operation`，无法原生注入；标准/Enhanced 均以隐藏 `input[type=file]` 回退赋值，上传实测通过）；HTML5 拖放的 trusted 原生 drop（`--html5`/自动回退为页面库合成，非 trusted）。

## AMO 提交包与零 eval 证据

```sh
# 1) 零 eval/零静态脚本构建；AMO 提交包需加 --amo（保留 default_locale/_locales 与 data_collection_permissions）
node tools/build-firefox-extension.mjs --out dist/BridgeDeck-extension-firefox-<version>.xpi --amo --report reports/firefox-zero-eval.json
# 2) 生成 AMO 审核就绪包（扩展 ZIP + 源码 ZIP）
npm run firefox:amo -- --xpi dist/BridgeDeck-extension-firefox-<version>.xpi --report reports/firefox-amo-package.json
```

- 产物：`dist/amo/bridgedeck-firefox-<version>.zip`（AMO 扩展包）与 `dist/amo/bridgedeck-firefox-<version>-source.zip`（人工审核源码包）。
- AMO 构建差异：`--amo` 保留 `default_locale:"en"` 与 `_locales/`，并写入 `browser_specific_settings.gecko.data_collection_permissions={required:["none"]}`；临时安装/E2E 构建删除 `_locales`（否则 Firefox 会以 `Extension is invalid` 拒绝）。XPI 由内置确定性 ZIP 写入器生成，条目统一 `/` 分隔（Windows Compress-Archive 的 `\` 会被 AMO 拒绝：`Invalid file name in archive: content\bootstrap.js`）。为降低慢网络上传体积，省略仅作兜底文本词表的 `vendor/o200k/o200k_base.tiktoken`（约 1.7MB 压缩；运行时优先加载 `o200k_base.bin`，功能不变），XPI 由 5.81MB 降至 4.12MB。
- 零 eval 证据：`reports/phase3/firefox-zero-eval.json`（`zeroEval:true`、`hits:[]`、`staticContentScripts:0`；扫描 background/offscreen bundle + page-lib + console hooks + bootstrap）。
- **签名状态**：**已签名（unlisted，自托管）**。2026-12-26 经 AMO API v5 完成：upload `f478b3d0deed4bd7abc2605c3d89604c` 验证 `valid:true` → 创建 add-on `bridge@bridgedeck.local` → version `6928954` → AMO 审核通过（`reviewed:2026-12-26T11:36:42Z`、`file.status:"public"`）→ 下载签名 XPI。
  - 签名产物：`dist/amo/signed/327dd56a48474e72b746-0.5.5.xpi`（4,360,891 B，sha256 `fce953a0c3f416d3d1d66c853e86ea34c892856aac093d1ed9ed2c7aa82e0577`；含 `META-INF/cose.manifest`、`cose.sig`、`manifest.mf`、`mozilla.sf`、`mozilla.rsa`）；副本 `dist/amo/signed/BridgeDeck-firefox-0.5.5-signed.xpi`。
  - 报告：`reports/phase3/firefox-amo-sign.json`（`signed:true`、`fileStatus:"public"`、`reviewed`、`addonId`、`versionId`、`artifact`、sha/bytes）。
  - 脚本：`npm run firefox:sign -- --xpi <xpi> --artifacts-dir dist/amo/signed` 直接调用 AMO API v5（不依赖 npm/web-ext/npx）；`--upload-uuid` 或 `--addon-id`+`--version-id` 可续跑；慢链路下上传优先 IPv4/curl -4（`NODE_OPTIONS`/内置 DNS 顺序）；`--dry-run` 仅校验包与解包；无凭据退出 2。
  - AMO 侧为 **unlisted**，不在 AMO 公开上架；当前通过 RemoteAgent 临时安装已签名 XPI 仅用于测试；0.5.6 仍冻结未发布。
  - **0.5.6 listed 已提交审核**：version `6930612`、file `5474616`、channel `listed`、`fileStatus:"unreviewed"`、add-on status `nominated`、license `MIT`、category `web-development`；source ZIP 已上传（`downloads/source/6930612`，2,792,909 B，无 `\` 条目）；报告 `reports/phase3/firefox-amo-listed-056.json`。审核需 AMO 人工，通过后记录 listed 签名 XPI。

## 未完成项（Firefox 对齐）

1. **Enhanced Mode 剩余项**：Node daemon 路径仍经 Node helper（Rust 单文件 daemon 已内建；Node CLI 连接单文件 daemon 已走内建）；原生文件选择器（Firefox 162 不支持 BiDi `input.setFiles`，已用隐藏 input 回退）；HTML5 trusted 原生 drop；locale/timezone/geolocation 为页面级而非浏览器级仿真。
2. **零 eval / 零静态内容脚本**：Firefox 构建用零 eval stub 替换页面主世界 `eval`，构建时扫描 bundle 禁止 `eval`/`new Function`；Enhanced `evaluate` 走 BiDi `script.evaluate`；无静态 `content_scripts`。零 eval 源码约束已满足，**AMO 签名/正式分发仍未完成**（需 AMO 账号提交审核）。
3. **安装与签名**：未签名临时 XPI 依赖 RemoteAgent（`navigator.webdriver=true`）；AMO/正式签名分发未完成。
4. 网络规则（`debug.rule_add` fulfill/block/clear）与 WebSocket 帧捕获已纳入标准 E2E（43/43）：Firefox 无 CDP websocket 事件，改用页面 MAIN world 包装 `WebSocket` + 隔离世界桥回传帧（`debug ws` 可见发送/接收帧；无 eval 静态函数注入）；长页面/后台标签截图已验证；`<head>` 同步日志与外部实现同为 early-head 边界；页面在 `network start` 之前建立的 WebSocket 不在捕获范围。

## 自测

```sh
npm run e2e:firefox -- --esbuild <esbuild> --out reports/firefox-e2e.json
npm run e2e:firefox:enhanced -- --esbuild <esbuild> --out reports/firefox-enhanced-e2e.json
```

- 标准模式 E2E：37 项（BiDi 临时安装、open/VOM/输入/console/network/video/debug/sync、get-html/extract、整页与后台标签截图、上传（含按钮触发选择器的隐藏 input 回退）、录制等）。
- Enhanced 冒烟：34 项（helper 代理就绪、trusted/default click isTrusted、trusted fill/press/drag（含 ctrl 修饰）/wheel isTrusted、HTML5 合成拖放回退、上传直填/选择器隐藏 input 回退、console --include-browser、原生 alert/beforeunload 对话框、emulate viewport/DPR/UA/locale/timezone/geolocation、原生 WebM 视频 start/stop/save 与 reset）。

当前覆盖 37 项（BiDi 临时安装、open/observe、VOM、fill/click、对话框 hook、输入保真与 trusted 拒绝、get-html、extract、console、snapshot、wait、screenshot 与整页/后台标签截图、上传（input 直填 + 按钮触发隐藏 input 回退）、录制、network 抓包/正文、video start/stop/save、debug、sync --find/--save-full/默认 compact）；最新结果见 `reports/firefox-e2e.json`。
