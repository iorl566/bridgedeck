# Firefox 支持

BridgeDeck 对 Firefox 153+ MV3 提供 **标准模式（extension-only）**；Enhanced Mode（WebDriver BiDi，daemon 托管重启、可信输入、emulate、原生视频/对话框/文件选择器）**尚未实现**，详见下方「未完成项」。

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

- 会话/窗口/标签页/导航/等待、VOM observe、snapshot、read、extract、get-html、evaluate（MAIN world）、screenshot；
- fill/click/hover/press/drag/wheel 等合成输入，结果带 `input_fidelity: "synthetic"`；
- 显式 `--trusted` 返回 `E_USER_ABORTED`（需要 Enhanced Mode，不会静默伪造 isTrusted）；
- console 页面级日志（`webNavigation.onCommitted` 尽早安装 MAIN hook；`<head>` 同步日志仍可能错过）；
- 网络抓包/正文（`webRequest` + `filterResponseData`）、debug 请求/操作流；
- 文件上传、录制、对话框页面 hook（alert/confirm/prompt；`<head>` 同步与 `beforeunload` 不在标准 hook 范围）；
- 视频：`video start` 降级为 `tabs.captureTab` 轮询（`degraded: true, degradation: "capture_tab_polling"`），输出 MP4；这是外部实现标准模式的 fallback 路径；
- `sync --find/--start-line/--save-full`（复用 observe 检索/落盘）；`open`/`sync` 默认 compact（4 KiB 软限 / 6 KiB 硬限）。

## 未完成项（Firefox 对齐）

1. **Enhanced Mode（最大缺口）**：`browser enhance --wait` / `browser status` / `browser restore-normal`、daemon 启动/重启 Firefox 并接管 BiDi；可信输入（isTrusted）、emulate（UA/locale/timezone/geolocation/设备指标）、原生 dialog/beforeunload、browser console、native screencast 视频、原生文件选择器。
   - 已尝试扩展内直连 RemoteAgent 的 BiDi：浏览器 WebSocket Origin 与会话接管限制导致握手失败，已回退。需要 daemon 侧 BiDi 客户端（与外部实现一致的 daemon-managed 架构）。
2. **零 eval / 零静态内容脚本**：标准模式通过 MAIN world 注入实现 evaluate/页面 hook，不完全满足外部实现的零 eval 约束。
3. **安装与签名**：未签名临时 XPI 依赖 RemoteAgent（`navigator.webdriver=true`）；AMO/正式签名分发未完成。
4. 网络规则映射（`debug.rule_add` 等）、WebSocket 帧捕获、长页面/后台标签截图与 `<head>` 同步日志的完整边界验证仍在待办。

## 自测

```sh
npm run e2e:firefox -- --esbuild <esbuild> --out reports/firefox-e2e.json
```

当前覆盖 30 项（BiDi 临时安装、open/observe、VOM、fill/click、对话框 hook、输入保真与 trusted 拒绝、console、snapshot、wait、screenshot、network 抓包/正文、video start/stop/save、debug、sync --find/--save-full/默认 compact）；最新结果见 `reports/firefox-e2e.json`。
