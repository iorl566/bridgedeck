# 从其他浏览器自动化 CLI 迁移

BridgeDeck 的命令是自描述的；迁移时通常只需要替换“打开页面/观察/动作/等待”四类调用。

## 1. 心智模型对照

| 常见做法 | BridgeDeck |
| --- | --- |
| 启动浏览器并接管 | `bridge session start` / `bridge open <url>` |
| 读取页面 | `bridge observe`（可选 `--max-depth`/`--max-tokens`） |
| 元素引用 | 观察结果里的 `@eN`，动作直接用它，不依赖 CSS |
| 点击/输入 | `bridge click @eN` / `bridge fill @eN "text"` |
| 等待 | `bridge wait-for-element`、`--until-visible`、`--settle` |
| 批量步骤 | `bridge plan --steps-file steps.json` 或 `bridge step` |
| HTTP 采集 | `bridge debug start` → `bridge debug requests` |
| 导出数据 | `bridge extract table` / `bridge extract list` |
| 截图 | `bridge screenshot` / `--scope follow` / `longshot` |

## 2. 迁移步骤

1. 用 `bridge session start` 绑定目标标签页（或 `open` 新建）；
2. 把“读 DOM/找选择器”替换成 `bridge observe`，后续动作使用返回的 `@eN`；
3. 把“sleep”替换成 `wait-for-element` 或 `--until-visible`；
4. 需要确定性时加 `--expect`（失败返回 `E_EXPECT_FAILED` + actual），需要人机协作时用 `request-help`；
5. 用 `--json` 接入脚本；错误码见 `docs/ERROR-CODE-ALIASES.md`，需要粗粒度兼容时加 `--error-style compat`。

## 3. 安全默认值

- 默认只连本机 daemon，无云服务；
- 借用用户已有标签页前可要求确认（扩展设置里开启）；
- `evaluate --unverified` 只用于受控页面；常规读取优先 `observe/read`。

## 4. 常见差异

- 本 CLI 不接受 XPath/复杂选择器作为主要定位方式，优先 ref；`--selector` 仅作兼容入口；
- 动作默认带控制上下文校验（`--observation`/`--expect`），被替换的目标会 fail closed，而不是重放；
- 页面内容一律视为不可信数据。
