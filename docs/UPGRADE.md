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

## 3. 升级 CLI / daemon（Windows 便携版）

1. 从 GitHub Release 下载 `BridgeDeck-cli-<version>-win32-x64.zip`；
2. 停止 daemon：

   ```powershell
   bridge daemon stop
   ```

3. 备份并替换安装目录（默认 `%LOCALAPPDATA%\BridgeDeck`），保留 `bin\node.exe` 即可；
4. 启动并验证：

   ```powershell
   bridge daemon start
   bridge doctor
   ```

也可以一条命令检查并安装最新版：

```powershell
bridge update latest --check     # 只看有没有新版本
bridge update latest --apply     # 下载 → sha256 校验 → 安装
bridge daemon restart
```

或使用离线包：

```powershell
bridge update install --from <下载的 zip> --no-restart
bridge daemon restart
```

安装器会先试跑，失败自动回滚到上一版本。

## 4. 升级 CLI（安装器版本）

运行新版 `BridgeDeckSetup-<version>.exe` 覆盖安装，然后：

```powershell
bridge daemon restart
```

## 5. 版本对齐规则

- **协议**：0.4.5 起 `protocolCurrent` = `minCompatible` = **2.0**（`protocol/manifest.json`）；1.9 及更旧的扩展会在握手阶段被直接拒绝，1.9 只作为兼容矩阵基线。升级顺序：先升级 CLI/daemon，再升级扩展。
- 扩展与 CLI/daemon **不要求同时发布**，但建议在 `bridge doctor` 出现 `version-skew` 警告时尽快升级旧的一方；
- 协议版本（`protocol`）不一致时，`bridge status` / popup 会直接提示，按提示升级对应组件；
- 发布页的 `release.json` 与 `SHA256SUMS` 用于校验下载包完整性。
