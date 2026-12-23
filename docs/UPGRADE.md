# 升级 BridgeDeck

BridgeDeck 由三部分组成，升级方式不同：

| 组件 | 升级方式 |
| --- | --- |
| 浏览器扩展 | 走 Edge 商店自动更新；也可在 `edge://extensions` 点“更新”或重启浏览器 |
| 本机 daemon | 随 CLI 包一起升级（便携包/安装器内置），升级后重启 daemon |
| CLI | 手动升级：替换便携包或运行安装器 |

## 1. 检查版本

```powershell
bridge --version                 # CLI 版本
bridge status --json             # daemon 版本 + extVersion
bridge doctor                    # 看 version-skew 一行
```

Popup 底部也会显示 `CLI x / Ext y / 协议 vN`。**扩展与 CLI/daemon 不一致时，以较旧的一方为准升级**，并重启 daemon。

## 2. 升级扩展

- 正常情况：Edge 商店会自动更新，通常几小时到一天内生效；
- 想立即更新：打开 `edge://extensions`，开启“开发人员模式”，点“更新”，或重启 Edge；
- 确认：`bridge browsers --json` 里的 `extVersion` 应为目标版本。

## 3. 升级 CLI / daemon（Windows，0.4.6 → 0.5.0 单文件）

0.5.0 起 CLI / daemon / MCP / 远程助手合并为一个 `bridge.exe`。从 0.4.6 升级使用迁移包 `BridgeDeck-migration-0.5.0-win32-x64.zip`：

1. 从 GitHub Release 下载迁移包与 `release.json`；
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

也可以直接用新的 `bridge.exe` 迁移旧目录：

```powershell
bridge.exe update migrate --dest <旧安装目录>            # 只读计划
bridge.exe update migrate --dest <旧安装目录> --apply    # 执行
```

- 旧文件备份在 `.rollback/<时间戳>/`，保留最近 3 份；`BB_HOME`（`~/.browser-bridge`）与浏览器配置不变；
- 回滚：`bridge update rollback <备份目录>`；用升级前备份回滚会恢复 0.4.6 的旧文件，备份条目之外的 `bridge.exe` 与 `.bridge-install.json` 需手动移除；
- `update latest --check` 只报告版本，`--apply` 不会安装；安装请用 `update stage` + `update apply`、`update install --from` 或 `update migrate`；
- 新安装：解压迁移包后直接运行 `bridge.exe`，或运行后续版本提供的 `BridgeDeckSetup-<version>.exe` 覆盖安装。

## 4. 升级 CLI（安装器版本）

若发布页提供 `BridgeDeckSetup-<version>.exe`，运行它覆盖安装，然后：

```powershell
bridge daemon restart
```

## 5. 版本兼容规则

- **协议**：0.4.5 起 `protocolCurrent` = `minCompatible` = **2.0**（`protocol/manifest.json`）；1.9 及更旧的扩展会在握手阶段被直接拒绝，1.9 只保留在兼容矩阵中。升级顺序：先升级 CLI/daemon，再升级扩展。
- 扩展与 CLI/daemon **不要求同时发布**，但建议在 `bridge doctor` 出现 `version-skew` 警告时尽快升级旧的一方；
- 协议版本（`protocol`）不一致时，`bridge status` / popup 会直接提示，按提示升级对应组件；
- 发布页的 `release.json` 与 `SHA256SUMS` 用于校验下载包完整性。
