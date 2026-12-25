# 版本记录

每个版本一个 Markdown 文件，文件名与 tag 一致（`v0.3.4` → `0.3.4.md`）。发版工作流会用它作为 GitHub Release 说明。

## 最近版本

| 版本 | 重点 |
| --- | --- |
| `0.5.5` | 构建修复版：`rust/app` 独立 workspace 启用 strip/LTO，Windows exe 13.64MB→7.24MB；无行为变化；[行为记录](0.5.5-evidence.md) |
| `0.5.4` | 验证修复版：Intel macOS 远程 TLS 证书（重复 BasicConstraints）、Linux arm64 clippy、Intel macOS 性能门禁、install-online API 限流回退；四目标 Unix 全链路验证；[行为记录](0.5.4-evidence.md) |
| `0.5.3` | macOS/Linux 纳入 Rust 单文件发布（Linux x64/arm64、macOS arm64/x64）；Windows exe-only 不变；0.5.2 的跨平台修复与 `--sandbox vm` 移除；[行为记录](0.5.3-evidence.md) |
| `0.5.2` | 跨平台构建/测试修复（Linux 实测 gate/lift 全绿）；移除 `--sandbox vm` 别名，exec 保留 QuickJS 与 evaluate；exe-only + 同版本扩展与插件；2026-12-25 补传 macOS/Linux 单文件包；[行为记录](0.5.2-evidence.md) |
| `0.5.1` | 纯化入口与内置 QuickJS exec、单文件 exe-only 发布包 + 同版本扩展与插件；旧安装布局继续使用 0.5.0 迁移包；[行为记录](0.5.1-evidence.md) |
| `0.5.0` | 纯 Rust 单文件 `bridge.exe`、0.4.6 → 0.5.0 迁移包与迁移命令、应用入口收敛、行为记录关闭 |
| `0.4.6` | 录制 press 步骤与回放修复、Web Component 命中、read 字节上限、VOM 折叠、错误码保持 |
| `0.4.5` | 协议 2.0、MCP 100 工具、录制等待、协作控制、整页截图恢复、MV3 按需注入 |
| `0.3.4` | 多目标协助、emulate 触摸点/动作参数、compat 错误码 |
| `0.3.3` | 视频启动校验、CLI 参数修复、help --json 行为 |
| `0.3.2` | 协议 1.9、协助/借用安全策略、视频与长截图增强 |

## 怎么写

1. 新建 `docs/releases/<version>.md`，包含：新增/改进、修复、验证、升级提示；
2. 发布前检查 `package.json`、`extension/manifest.json`、`dsh-plugin/package.json`、`rust/app/Cargo.toml` 四处版本一致；
3. 打 tag 后运行 `release-all`（或分别运行 extension/CLI/plugin/sign 工作流）；exe-only 版本运行 `release-exe`，再运行 `sign-release`（传 `tag`、`version`、`release_id`）。
