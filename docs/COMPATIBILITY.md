# 兼容性说明（版本 / 协议 / 错误码）

BridgeDeck 的兼容性分三层：**协议版本**、**CLI↔扩展版本**、**错误码风格**。

## 1. 协议版本

- 当前协议：`1.9`（`protocol-version.js` / daemon `status.protocol`）。
- 扩展与 daemon 握手时比较协议；不一致会报 `protocolSkew`，popup 会提示升级对应组件。
- 小版本升级优先保持协议兼容；破坏性变更必须提升协议版本并在 `docs/PROTOCOL.md` 记录。

## 2. CLI / daemon 与扩展版本

- 扩展走 Edge 商店自动更新；CLI/daemon 是本地程序，需要手动升级（见 `docs/UPGRADE.md`）。
- `bridge doctor` 会增加 `version-skew` 检查；popup 会显示 `CLI x / Ext y` 并在不一致时提示。
- 建议保持两者同版本；至少保证协议版本一致。

## 3. 错误码风格

默认输出**细粒度错误码**（`E_*`，见 `lib/error-codes.mjs`），带恢复建议、可被 SDK/插件直接分支。

需要迁移外部脚本时，可用：

```bash
bridge <命令> --error-style compat --json
```

- 输出 15 个粗粒度 snake_case 码（`invalid_params` / `not_found` / `permission_denied` / `timeout` / `dialog_pending` / `cdp_failed` / `protocol_error` / `cancelled` / `user_aborted` / `version_too_old` / `unknown_method` / `unsupported` / `multiple_browsers_online` / `no_browser_connected` / `pairing_required`）；
- 原始 `E_*` 保留在 `error.bbCode`；
- 退出码仍按 BridgeDeck 规则；如需完全外层兼容，请包一层映射（`docs/ERROR-CODE-ALIASES.md`）。

## 4. 版本支持策略

| 组件 | 支持策略 |
| --- | --- |
| CLI ↔ daemon | 同版本最佳；协议一致即可跨小版本 |
| 扩展 ↔ daemon | 协议一致；不要求同版本，但 `doctor` 会警告 |
| SDK | 与 CLI 同包发布，版本号一致 |
| DSH 插件 | 与 CLI 同版本发版，协议向后兼容 |

## 5. 弃用流程

1. 文档标注 `deprecated` 与替代项；
2. 保留至少一个 minor 版本；
3. 下一个 major/协议版本移除，并在 `docs/releases/` 说明。
