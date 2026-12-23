# 版本记录

每个版本一个 Markdown 文件，文件名与 tag 一致（`v0.3.4` → `0.3.4.md`）。发版工作流会用它作为 GitHub Release 说明。

## 最近版本

| 版本 | 重点 |
| --- | --- |
| `0.4.6` | 录制 press 步骤与回放修复、Web Component 命中、read 字节上限、VOM token 折叠、错误码保持 |
| `0.4.5` | 协议 2.0、MCP 100 工具、录制等待、协作控制、整页截图恢复、MV3 按需注入 |
| `0.4.1` | 页面观察与动作增强、CLI 输出体积保护、多标签页控制 |
| `0.4.0` | 长截图、视频、调试、远程连接与操作审计 |
| `0.3.5` | 稳定性与协议修订 |

## 怎么写

1. 新建 `docs/releases/<version>.md`，包含：新增/改进、修复、验证、升级提示；
2. 发布前检查 `package.json`、`extension/manifest.json`、`dsh-plugin/package.json` 三处版本一致；
3. 打 tag 后运行 `release-all`（或分别运行 extension/CLI/plugin/sign 工作流）。
