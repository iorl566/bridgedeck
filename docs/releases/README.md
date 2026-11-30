# 版本记录

每个版本一个 Markdown 文件，文件名与 tag 一致（`v0.3.4` → `0.3.4.md`）。发版工作流会用它作为 GitHub Release 说明。

## 最近版本

| 版本 | 重点 |
| --- | --- |
| `0.3.4` | 多目标协助、emulate 触摸点/动作参数、compat 错误码 |
| `0.3.3` | 视频启动校验、CLI 参数修复、help --json 行为 |
| `0.3.2` | 协议 1.9、协助/借用安全策略、视频与长截图增强 |
| `0.3.1` | Linux/macOS CLI、skill 安装、MCP 安装 |
| `0.3.0` | 首个公开版本 |

## 怎么写

1. 新建 `docs/releases/<version>.md`，包含：新增/改进、修复、验证、升级提示；
2. 发布前检查 `package.json`、`extension/manifest.json`、`dsh-plugin/package.json` 三处版本一致；
3. 打 tag 后运行 `release-all`（或分别运行 extension/CLI/plugin/sign 工作流）。
