# 升级 BridgeDeck

BridgeDeck 由三部分组成，升级方式不同：

| 组件 | 升级方式 |
| --- | --- |
| 浏览器扩展 | 走 Edge 商店自动更新；也可在 `edge://extensions` 点“更新”或重启浏览器；发布页同时提供 `BridgeDeck-extension-<version>.zip` |
| 本机 daemon | 随 CLI 一起升级（单文件 `bridge.exe`，或便携包/安装器内置），升级后重启 daemon |
| CLI | 手动升级：0.5.1 起 Windows 为 exe-only（当前 0.5.5，替换 `bridge.exe`）；0.5.3 起 macOS / Linux 提供 Rust 单文件包（Linux x64/arm64、macOS arm64/x64）；更早版本或未覆盖架构用 0.5.0 便携包 |
| Firefox 扩展（标准模式） | 独立 XPI（`npm run build:extension:firefox`）；当前未做 AMO 签名，开发/自测用 `npm run firefox:pair` 临时安装，重启 Firefox 后需重新配对；能力与限制见 [firefox.md](firefox.md) |

## 1. 检查版本

```powershell
bridge --version                 # CLI 版本
bridge status --json             # daemon 版本 + extVersion
bridge doctor                    # 看 version-skew 与 install-layout
```

Popup 底部也会显示 `CLI x / Ext y / 协议 vN`。**扩展与 CLI/daemon 不一致时，以较旧的一方为准升级**，并重启 daemon。

## 2. 升级扩展

- 正常情况：Edge 商店会自动更新，通常几小时到一天内生效；
- 想立即更新：打开 `edge://extensions`，开启“开发人员模式”，点“更新”，或重启 Edge；商店尚未更新时，可下载 Release 的 `BridgeDeck-extension-<version>.zip` 解压后加载；
- DSH 插件：下载同版本 `BridgeDeck-dsh-plugin-<version>.zip`，重启对应 profile；
- 确认：`bridge browsers --json` 里的 `extVersion` 应为目标版本。

## 3. 升级 CLI / daemon（0.5.4 → 0.5.5，Windows / macOS / Linux）

0.5.5 只修构建 profile：`rust/app` 独立 workspace 之前未启用 strip/LTO，Windows exe 解压后 13.64MB；本版启用 `opt-level="z"`、LTO、`codegen-units=1`、`panic="abort"`、`strip=true`，Windows exe 降到 7.24MB，Release zip 约 3MB，功能与 0.5.4 相同。本版 Release 共 10 个附件：5 个单文件包、extension/plugin、release.json/SHA256SUMS/release-public.pem。

Windows：`bridge daemon stop` → 用 0.5.5 的 `bridge.exe` 覆盖安装目录 → `bridge daemon start` → `bridge --version` 核对 `0.5.5`；扩展/插件同步到 `0.5.5`。

macOS / Linux：下载对应 `BridgeDeck-exe-0.5.5-<系统>-<架构>.tar.gz` 解压 `bridge`，或运行 `install-online.sh`；`bridge --version` 核对 `0.5.5`。

- 回退：Windows 换回 0.5.4 的 `bridge.exe` 与同版本扩展/插件；macOS / Linux 回退到 0.5.4。旧布局继续 0.5.0 迁移包。
- 0.5.5 无行为变化；0.5.4 的四目标验证与 0.5.5 的体积/启动复测见 [0.5.5 行为记录](releases/0.5.5-evidence.md)。

## 4. 升级 CLI / daemon（0.5.3 → 0.5.4，Windows / macOS / Linux）

0.5.4 是 0.5.3 的验证修复版：修复 Intel macOS 远程 TLS 证书重复 BasicConstraints、Linux arm64 clippy、Intel macOS 性能门禁，并让 install-online.sh 在 API 限流时直接按资产 URL 下载。本版 Release 共 10 个附件：5 个单文件包（BridgeDeck-exe-0.5.4-win32-x64.zip、BridgeDeck-exe-0.5.4-{linux-x64,linux-arm64,darwin-arm64,darwin-x64}.tar.gz）、extension/plugin、release.json/SHA256SUMS/release-public.pem。

Windows：`bridge daemon stop` → 用 0.5.4 的 `bridge.exe` 覆盖安装目录 → `bridge daemon start` → `bridge --version` 核对 `0.5.4`；扩展/插件同步到 `0.5.4`。

macOS / Linux：下载对应 `BridgeDeck-exe-0.5.4-<系统>-<架构>.tar.gz` 解压 `bridge`，或运行 `install-online.sh`；`bridge --version` 核对 `0.5.4`。0.5.3 的 macOS x64 包在 OpenSSL 1.1.1 环境有远程 TLS 问题，需要远程入口时请升级。

- 回退：Windows 换回 0.5.3 的 `bridge.exe` 与同版本扩展/插件；macOS / Linux 回退到 0.5.3 / 0.5.2 补传包或 0.5.0 便携包。旧布局继续 0.5.0 迁移包。
- 0.5.4 在四个 Unix 目标完成安装/CLI/MCP/preflight 与跨平台 unit/lift/gate；详见 [0.5.4 行为记录](releases/0.5.4-evidence.md)。

## 5. 升级 CLI / daemon（0.5.2 → 0.5.3，Windows / macOS / Linux）

0.5.3 把 macOS / Linux 的 Rust 单文件 `bridge` 纳入发布；Windows 继续只发 exe-only 包。本版 Release 共 10 个附件：5 个单文件包（`BridgeDeck-exe-0.5.3-win32-x64.zip`、`BridgeDeck-exe-0.5.3-{linux-x64,linux-arm64,darwin-arm64,darwin-x64}.tar.gz`）、同版本扩展/插件、`release.json`、`SHA256SUMS`、`release-public.pem`。0.5.3 不提供 Setup 安装器、CLI 便携包、CLI bundle 与迁移包。

Windows：

1. 下载 `BridgeDeck-exe-0.5.3-win32-x64.zip`，解压得到 `bridge.exe`；
2. `bridge daemon stop` → 用新的 `bridge.exe` 覆盖安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`）→ `bridge daemon start`；
3. `bridge --version` 核对 `0.5.3`；`bridge doctor` 的 `install-layout` 应为单文件。

macOS / Linux：

1. 下载对应平台的 `BridgeDeck-exe-0.5.3-<系统>-<架构>.tar.gz`，解压得到 `bridge`；
2. 安装到 `PATH` 中，例如 `install -m 755 bridge ~/.local/bin/bridge`；或直接运行 `install-online.sh`（优先选择最新 Rust 单文件包，安装到 `~/.local/bin/bridge`，找不到时回退 CLI 便携包）；
3. `bridge --version` 核对 `0.5.3`；需要后台服务时 `bridge daemon start`，`bridge doctor` 检查连接与安装布局。
   - 0.5.2 代码基线已在 Linux x64 与 macOS arm64 完成 unit / app lift / gate 实测；0.5.3 发布包在 Linux x64/arm64 与 macOS x64 通过安装/CLI/MCP 冒烟；macOS arm64 的 0.5.3 运行时验证待 runner，Linux arm64/macOS x64 的 lift/gate 未在 0.5.3 重跑。
   - macOS / Linux 的 `bridge` 不需要 Node；扩展与插件仍以同版本附件发布，按第 2 节更新。

- **`--sandbox vm` 已在 0.5.2 移除**：`exec` 默认 QuickJS；显式 `vm` 返回 `E_ARG_USAGE`，改用 `--sandbox quickjs` / `evaluate`。
- **回退**：Windows 停止 daemon 后换回 0.5.2 的 `bridge.exe` 与同版本扩展/插件；macOS / Linux 回退到 0.5.0 的 `BridgeDeck-cli-0.5.0-<系统>-<架构>.tar.gz` 便携包及 0.5.0 扩展/插件（0.5.1/0.5.2 没有 Unix 包）。
- 旧布局（0.4.6 及更早）继续用 0.5.0 迁移包升级，再按本版本升级；0.5.1 / 0.5.2 / 0.5.3 不重新发布迁移包。
- 应用数据（`BB_HOME`，默认 `~/.browser-bridge`）在替换可执行文件或安装 Rust 单文件时保持不变。

## 6. 升级 CLI / daemon（Windows 单文件，0.5.1 → 0.5.2）

0.5.2 继续只发布 exe-only 包 `BridgeDeck-exe-0.5.2-win32-x64.zip`（包内仅 `bridge.exe`）；扩展与插件以同版本单独附件发布：`BridgeDeck-extension-0.5.2.zip`、`BridgeDeck-dsh-plugin-0.5.2.zip`。0.5.2 不提供 Setup 安装器、CLI 便携包与迁移包。

1. 下载 `BridgeDeck-exe-0.5.2-win32-x64.zip`，解压得到 `bridge.exe`（可用 Release 的 `release.json` / `SHA256SUMS` 校验下载文件）；
2. 停止旧 daemon：`bridge daemon stop`；
3. 用新的 `bridge.exe` 覆盖安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`）中的同名文件；
4. 启动新 daemon：`bridge daemon start`；
5. 验证：`bridge --version` 应输出 `0.5.2`；`bridge doctor` 的 `install-layout` 应为单文件；扩展 / 插件更新到 0.5.2 后，`bridge browsers --json` 的 `extVersion` 应为 `0.5.2`。

- **0.5.2 起移除 `--sandbox vm`**：`exec` 仍默认使用内置 QuickJS（`--sandbox quickjs`）；`--sandbox vm` 现在返回参数错误 `E_ARG_USAGE`，请改用 `--sandbox quickjs` 或 `--sandbox evaluate`。需要 `async/await`、timers 的页面脚本请走 `evaluate`。
- **跨平台修复**：0.5.2 修复 Linux/macOS 源码构建（`set_executable` 的 unix 分支）及跨平台测试断言；Linux x64 已实测 `gate` `passed=true`/`answer=matches`、`app lift` `lifted=true`/`blockers=[]`、workspace 786 passed/0 failed；macOS arm64 经 GitHub Actions 复验 unit/post-lift/re-lift 全部通过（macOS x64 与 Linux arm64 未测）。0.5.2 未发布 macOS/Linux 新包。
- 也可以重新运行在线安装脚本（`irm https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.ps1 | iex`）：它会优先安装最新 Release 的 exe-only 包，生成 `bin\bridge.cmd`；已有 `.bridge-install.json` 时同步版本记录（新安装不创建该文件）。
- 如果升级前通过 `update migrate` 写有 `.bridge-install.json`，手动覆盖 `bridge.exe` 后 `bridge doctor` 可能仍显示记录版本 v0.5.0；重新运行 `install-online.ps1` 会同步为当前版本（也可删除该记录文件，doctor 会直接显示当前 exe 版本）。
- 回退：`bridge daemon stop` → 用 0.5.1 的 `bridge.exe` 覆盖回去 → `bridge daemon start` → `bridge --version` 核对 `0.5.1`；扩展与插件同时回退到 0.5.1 Release 的对应附件，避免三者版本错配。若之前有 `update migrate` 备份，也可 `bridge update rollback <备份目录>` 后重启 daemon。
- 0.5.0/0.5.1 安装的扩展 / 插件与应用数据（`BB_HOME`，默认 `~/.browser-bridge`）在替换 `bridge.exe` 时保持不变。
- **2026-12-25 补传**：v0.5.2 Release 也补上了 4 个 macOS/Linux 单文件包（`BridgeDeck-exe-0.5.2-<系统>-<架构>.tar.gz`）；对应平台可用 `BRIDGEDECK_VERSION=0.5.2 sh install-online.sh` 安装。Linux x64/arm64 与 macOS x64 已完成安装/CLI/MCP 验证，macOS arm64 运行时待 runner；0.5.2 的 manifest/SHA 已重新签名。

## 7. 升级 CLI / daemon（Windows 单文件，0.5.0 → 0.5.1）

0.5.1 只发布 exe-only 包 `BridgeDeck-exe-0.5.1-win32-x64.zip`（包内仅 `bridge.exe`）；扩展与插件以同版本单独附件发布：`BridgeDeck-extension-0.5.1.zip`、`BridgeDeck-dsh-plugin-0.5.1.zip`。0.5.1 不提供 Setup 安装器、CLI 便携包与迁移包。

1. 下载 `BridgeDeck-exe-0.5.1-win32-x64.zip`，解压得到 `bridge.exe`（可用 Release 的 `release.json` / `SHA256SUMS` 校验下载文件）；
2. 停止旧 daemon：`bridge daemon stop`；
3. 用新的 `bridge.exe` 覆盖安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`）中的同名文件；
4. 启动新 daemon：`bridge daemon start`；
5. 验证：`bridge --version` 应输出 `0.5.1`；`bridge doctor` 的 `install-layout` 应为单文件；扩展 / 插件更新到 0.5.1 后，`bridge browsers --json` 的 `extVersion` 应为 `0.5.1`。

- 也可以重新运行在线安装脚本（`irm https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.ps1 | iex`）：它会优先安装最新 Release 的 exe-only 包，生成 `bin\bridge.cmd`；已有 `.bridge-install.json` 时同步版本记录（新安装不创建该文件）。
- 如果升级前通过 `update migrate` 写有 `.bridge-install.json`，手动覆盖 `bridge.exe` 后 `bridge doctor` 可能仍显示记录版本 v0.5.0；重新运行 `install-online.ps1` 会同步为当前版本（也可删除该记录文件，doctor 会直接显示当前 exe 版本）。
- 回退：`bridge daemon stop` → 用 0.5.0 的 `bridge.exe` 覆盖回去 → `bridge daemon start` → `bridge --version` 核对 `0.5.0`；扩展与插件同时回退到 0.5.0 Release 的对应附件，避免三者版本错配。若之前有 `update migrate` 备份，也可 `bridge update rollback <备份目录>` 后重启 daemon。
- 0.5.0 安装的扩展 / 插件与应用数据（`BB_HOME`，默认 `~/.browser-bridge`）在替换 `bridge.exe` 时保持不变。

## 8. 升级 CLI / daemon（Windows，0.4.6 及更早 → 0.5.0 单文件）

0.4.6 及更早的多文件或便携布局仍以 0.5.0 迁移包 `BridgeDeck-migration-0.5.0-win32-x64.zip` 为升级入口；0.5.1 / 0.5.2 / 0.5.3 不重新发布迁移包。

1. 从 [0.5.0 Release](https://github.com/iorl566/bridgedeck/releases/tag/v0.5.0) 下载迁移包与 `release.json`；
2. 在旧安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`）执行：

   ```powershell
   bridge update install --from BridgeDeck-migration-0.5.0-win32-x64.zip --manifest release.json
   bridge update migrate --dest <旧安装目录> --apply
   ```

   第一条命令由 0.4.6 更新器替换受管文件并启动新版 daemon；可执行文件先位于 `cli\bridge.exe`，daemon 兼容入口或首次通过 `bin\bridge.cmd` 运行时会把它复制到安装目录根。第二条用显式 `--dest` 清理旧文件与兼容入口、写入单文件安装记录；
3. 验证：

   ```powershell
   bridge --version          # 0.5.0
   bridge doctor             # install-layout 应为 single
   bridge mcp-install        # 把 MCP 客户端入口改写为 bridge.exe mcp
   ```

4. 完成 0.5.0 单文件布局后，再按第 6 节替换为 0.5.1 的 `bridge.exe`，按第 5 节升到 0.5.2，按第 4 节升到 0.5.3，最后按第 3 节升到 0.5.4。

也可以直接用新的 `bridge.exe` 迁移旧目录：

```powershell
bridge.exe update migrate --dest <旧安装目录>            # 只读计划
bridge.exe update migrate --dest <旧安装目录> --apply    # 执行
```

- 旧文件备份在 `.rollback/<时间戳>/`，保留最近 3 份；`BB_HOME`（`~/.browser-bridge`）与浏览器配置不变；
- 回滚：`bridge update rollback <备份目录>`；用升级前备份回滚会恢复 0.4.6 的旧文件，备份条目之外的 `bridge.exe` 与 `.bridge-install.json` 需手动移除；
- `update latest --check` 只报告版本，`--apply` 不会安装；安装请用 `update stage` + `update apply`、`update install --from` 或 `update migrate`；
- 新安装：解压 0.5.3 的 exe-only 包后直接运行 `bridge.exe`，或运行 `install-online.ps1`；旧布局先按 0.5.0 迁移包升级。

## 9. macOS / Linux（0.5.5 Rust 单文件包；旧版/未覆盖架构用 0.5.0 便携包）

0.5.5 起 macOS / Linux 提供 Rust 单文件包：`BridgeDeck-exe-0.5.5-linux-x64.tar.gz`、`BridgeDeck-exe-0.5.5-linux-arm64.tar.gz`、`BridgeDeck-exe-0.5.5-darwin-arm64.tar.gz`、`BridgeDeck-exe-0.5.5-darwin-x64.tar.gz`，包内仅 `bridge`，不需要 Node。Linux x64 与 macOS arm64 已完成 unit / lift / gate 实测；Linux arm64 与 macOS x64 为构建产物，尚未做完整运行时实测。0.5.1/0.5.2 没有 Unix 包；更早版本或未覆盖架构仍可使用 0.5.0 便携包（Node 运行时）。

- 一行安装：`curl -fsSL https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.sh | sh`。脚本会优先选择最新包含对应平台 Rust 单文件包的 Release（当前 0.5.5），安装到 `~/.local/bin/bridge`（可用 `BRIDGEDECK_DEST` 指定）；找不到时回退到最新 CLI 便携包（当前 0.5.0）；
- 手动安装：从 [0.5.5 Release](https://github.com/iorl566/bridgedeck/releases/tag/v0.5.5) 下载 `BridgeDeck-exe-0.5.5-<系统>-<架构>.tar.gz`，解压后 `install -m 755 bridge ~/.local/bin/bridge`；或回退到 [0.5.0 Release](https://github.com/iorl566/bridgedeck/releases/tag/v0.5.0) 的 `BridgeDeck-cli-0.5.0-<系统>-<架构>.tar.gz`，执行 `sh install.sh --add-to-path`；
- 固定版本：`curl -fsSL https://raw.githubusercontent.com/iorl566/bridgedeck/main/install-online.sh | BRIDGEDECK_VERSION=0.5.5 sh`（未提供 Rust 包的架构可固定 `0.5.0` 使用便携包）。

## 10. 升级 CLI（安装器版本）

若发布页提供 `BridgeDeckSetup-<version>.exe`（0.5.1/0.5.2/0.5.3/0.5.4/0.5.5 exe-only 发布不提供），运行它覆盖安装，然后：

```powershell
bridge daemon restart
```

## 11. 版本兼容规则

- **协议**：0.4.5 起 `protocolCurrent` = `minCompatible` = **2.0**（`protocol/manifest.json`）；1.9 及更旧的扩展会在握手阶段被直接拒绝，1.9 只保留在兼容矩阵中。升级顺序：先升级 CLI/daemon，再升级扩展。
- 0.5.1/0.5.2/0.5.3/0.5.4/0.5.5 的 `bridge` 与同版本扩展 / 插件一起发布；升级或回退时建议三者保持同一版本。
- 扩展与 CLI/daemon **不要求同时发布**，但建议在 `bridge doctor` 出现 `version-skew` 警告时尽快升级旧的一方；
- 协议版本（`protocol`）不一致时，`bridge status` / popup 会直接提示，按提示升级对应组件；
- 发布页的 `release.json` 与 `SHA256SUMS` 用于校验下载包完整性。
