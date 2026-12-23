# 仓库结构（GitHub 只放产品与用户文档）

> 目标：仓库根干净——打开只看到产品目录、测试、工具链和用户文档；过程材料、旧架构目录、实测产物留在本地磁盘，不入库；仓库文本不出现参考/对照实现名称与第三方产品名称。

## 根目录

```text
bin/            CLI 启动器（bridge / bridge-core / mcp-core）
cli/            CLI 入口与命令
daemon/         本机 WebSocket daemon
mcp/            MCP server（100 工具）
lib/            共享库
rust/           单可执行实现（多角色入口、命令/守护进程/MCP 源码、行为用例与契约；过程记录本地忽略）
extension/      MV3 扩展（src/ 为逐模块镜像，injected/ 为页面库）
protocol/       协议清单与方法/CLI 冻结产物
skill/          内嵌 Agent 技能
sdk/            Node / Python SDK
translation/    多语言文案与动态文案目录
dsh-plugin/     DSH 宿主插件（独立 npm 包 dsh-browser-bridge）
vendor/quickjs/ 运行时依赖（bridge exec 沙箱），仅提交 dist 与类型
tests/          单测、浏览器测试、CLI/MCP/扩展自测
tools/          E2E、构建、签名、发布、质量门禁
docs/           用户文档、发布记录、站点页（GitHub Pages）
.github/        CI/release 流水线
.githooks/      提交信息检查钩子（git config core.hooksPath .githooks）
AGENT_INSTALL.md / install*.{sh,ps1} / uninstall*.{sh,ps1} / LICENSE / README.md
```

## 明确不入库（保留本地磁盘）

`node tools/repo-clean.mjs --list` 可随时列出仍被 Git 跟踪的条目。规则见 `.gitignore` 末尾「仓库卫生」段与 `tools/repo-clean.mjs`：

| 类别 | 路径 | 原因 |
| --- | --- | --- |
| 实测产物 | `reports/` | 门禁/性能/soak 的机器可读结果，可本地重跑 |
| 内部材料 | `docs/analysis/`（以及阶段/迁移/soak/性能/决策类报告） | 过程记录，不是用户文档；统一放 `docs/analysis/`（其下全部忽略） |
| 协议快照 | `protocol/internal-*/` | 内部迁移快照/元数据，不随产品发布 |
| 旧版镜像 | `apps/`、`crates/`、`packages/`、根目录 `Cargo.*`、`pnpm-lock.yaml`、`rust-*.toml`、根 `.cargo/`、`ci/rust/`、`tools/migration/`、`rust-ci.yml`、旧打包工具 | 旧版遗留栈；当前运行时仍为 Node，单可执行实现独立放在 `rust/`（不在上述旧目录内） |
| 设计过程图/未引用图 | `docs/assets/` 中未被 README/安装页/文档引用的图片 | 过程材料；`docs/assets` 只保留实际引用的 4 个文件（见 `repo-clean` 的 `DOC_ASSET_ALLOWLIST`） |
| 临时产物 | `.tmp*`、`*.log`、`ref/`、`.ref/`、`target/`、`.toolchains/`、`dist/`、`node_modules/`（`vendor/quickjs/node_modules/@jitl` 例外，属运行时） | 本地临时/依赖 |

## 校验（CI 与本地一致）

```bash
node tools/repo-clean.mjs --check      # 有应移除文件即失败
node tools/repo-clean.mjs --simulate   # 模拟清理后剩余命中（应为 0）
node tools/product-name-check.mjs      # 全部跟踪文本文件：参考/对照实现名称 + 第三方产品名称
node tools/check-vendor-leak.mjs       # 全部跟踪文本文件：参考/对照实现名称
node tools/release-brand-scan.mjs      # 跟踪文本；加 --dist 时额外扫描 dist 下已构建发布包
node tools/commit-msg-check.mjs --all  # 全部提交与 tag：第三方名称、外部版本口径、内部编号与过程用语、提交身份
git config core.hooksPath .githooks    # 可选：本地 commit-msg 钩子
npm run repo:check
```

`commit-msg-check` 复用同一词表并追加提交信息专用规则（第三方名称、对比口径、内部编号、过程用语、提交身份等）；CI 的 `commit-messages` 任务执行 `--all`，本地可用 `npm run msg:check` 与钩子提前拦截。

`product-name-check` / `check-vendor-leak` / `release-brand-scan` 共用 `tools/lib/brand-tokens.mjs`（base64 词表）与 `tools/lib/brand-scan.mjs`；扫描范围为 git 跟踪的文本文件（跳过 `vendor/` 运行时；第三方产品名组跳过 `translation/` 多语言词条）。命名类门禁已接入 `.github/workflows/quality.yml`。

## 一次性清理（Git 已跟踪的旧文件）

Git 的 `.gitignore` 不会自动取消已跟踪文件。仓库里由旧提交带入的过程材料/旧架构目录/未引用资产共 **624+ 个**，需要执行一次 `git rm --cached`（保留磁盘文件）：

```bash
# 在装有 git 的机器上、仓库根执行
git rm -r --cached --quiet -- <按 repo-clean-commands.txt 复制>
git add -A
git commit -m "chore: 仓库卫生：过程材料与旧架构目录不入库"
git push
```

`node tools/repo-clean.mjs --apply` 在有 git 时会直接执行上面的移除；没有 git 时会生成 `repo-clean-commands.txt`（已 gitignore）。

清理完成后：跟踪文件 **2756**（含 `rust/` 单可执行实现与行为用例），根目录只剩产品目录与用户文档；内部过程材料统一放本地 `docs/analysis/` 与 `rust/` 的本地忽略项（MAP/ADR/research 等）。
