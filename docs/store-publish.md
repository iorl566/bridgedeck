# Edge 商店发布 Runbook

> 目标：把当前版本的扩展包提交到 Microsoft Edge 加载项（Partner Center）。GitHub Release 与商店提交是两条独立链路。
> 商店 ID（公开）：CRX `ieflpefpmlmmlfgmpfakaglhgmcbcnig`；Product ID `0fc99cde-b63d-40a6-9101-1849797a0d8f`。
> 审核说明统一放在 `docs/releases/certification-notes-<version>.md`。

## 0. 前置

| 项 | 说明 |
| --- | --- |
| Node | `node` 在 PATH 上（Windows 若不在，用完整路径或设 `BRIDGEDECK_NODE`） |
| 扩展包 | `node tools/build-extension.mjs` 生成 `dist/BridgeDeck-extension-<version>.zip` |
| 凭据 | Partner Center → **Publish API** 的 API Key / Client ID / Product ID，**只放仓库外**（本地目录或 CI Secrets），不要提交 |
| 审核说明 | 新增/更新 `docs/releases/certification-notes-<version>.md`（权限理由、测试步骤、评审备注） |

## 1. 构建并校验扩展包

```powershell
node tools/build-extension.mjs
node tools/verify-extension-package.mjs dist/BridgeDeck-extension-<version>.zip
```

`build-extension` 会输出 `bytes` / `sha256` / `entries`；`verify-extension-package` 校验 manifest、页面库、
权限与打包白名单，两者任一失败都不要提交。

## 2. 上传 draft（不触发审核）

```powershell
# 凭据从仓库外读取（示例：本地目录里的三个 txt；CI 里用 Secrets）
$env:EDGE_API_KEY    = (Get-Content "<本地凭据目录>\edge-api-key.txt" -Raw).Trim()
$env:EDGE_CLIENT_ID  = (Get-Content "<本地凭据目录>\edge-client-id.txt" -Raw).Trim()
$env:EDGE_PRODUCT_ID = (Get-Content "<本地凭据目录>\edge-product-id.txt" -Raw).Trim()

node tools/edge-publish.mjs --draft-only `
  --package dist/BridgeDeck-extension-<version>.zip `
  --notes-file docs/releases/certification-notes-<version>.md
```

只替换 draft 包；输出里的 `uploadId` 是本次上传 operation ID。同一版本重复上传是安全的，以最后一次为准。

## 3. 填充商店 listing（Partner Center 网页）

Edge Add-ons API **不能改 listing**，只能在 Partner Center 网页里填；listing 不完整时 API 提交会返回
`ModuleStateUnPublishable` + `Invalid module : LISTING`。

1. 登录 <https://partner.microsoft.com/dashboard/microsoftedge/public/login>，进入 Edge → 对应扩展。
2. **Properties**：Category、Website、Support 用正式地址（不要留 `example.com` 占位），不勾 Mature content。
3. **Privacy**：按权限逐项填写理由；Remote code = No；隐私政策 URL 用线上地址。
4. **Store listings**：每种语言一行，`Description`（250–10,000 字符）、Logo、促销图、截图、Search terms 都要填，
   每行点 **Save draft** 直到状态为 `Complete`。图片在一个语言行上传后可 **Duplicate** 到其他语言。
5. 语言列表来自包内 `_locales/` + manifest 的 `__MSG_*`；新增语言会多出一行，必须填完才能发布。

## 4. 提交审核

listing 全部 `Complete` 后，执行完整提交（幂等重传同一包，然后创建 submission 并轮询到 `Succeeded`）：

```powershell
node tools/edge-publish.mjs `
  --package dist/BridgeDeck-extension-<version>.zip `
  --notes-file docs/releases/certification-notes-<version>.md
```

输出示例（真实 ID 以本次为准）：

```json
{ "ok": true, "uploadId": "<uuid>", "publishId": "<uuid>", "status": "Succeeded" }
```

也可以在 Partner Center 点 **Publish**，把同一份审核说明粘进 Notes for certification，效果相同。

## 5. 验证

```powershell
$j = curl.exe -s https://microsoftedge.microsoft.com/addons/getproductdetailsbycrxid/ieflpefpmlmmlfgmpfakaglhgmcbcnig | ConvertFrom-Json
$j | Select-Object name,version,publisherWebsiteUri,privacyUrl,@{n='langs';e={$_.availableLanguages -join ','}}
```

审核通过前商店页仍是旧版本，属于正常。Edge 审核 SLA 最长约 7 个工作日。

## 6. 故障对照

| 现象 | 原因 | 处理 |
| --- | --- | --- |
| `401 Unauthorized` | API Key 过期/吊销，或 Client ID 与 Key 不配对 | Partner Center → Publish API 重新生成，更新仓库外凭据 |
| `404 Resource not found` | Product ID 不是 GUID、不属于该账号，或调用了不存在的路由 | 只用上传/上传状态/提交/提交状态四个接口；核对 Product ID |
| `InProgressSubmission` | 已有一个提交在审 | 等审核结束再提交 |
| `NoModulesUpdated` | draft 包与已发布版本等价 | 确认本次包版本号已提升 |
| `SubmissionValidationError` | listing 缺字段（描述过短、缺 Logo、语言行未 Complete） | 回 Store listings 逐语言补齐 |
| `ModuleStateUnPublishable`（`Invalid module : LISTING`） | listing 模块不完整 | 补齐并 Save draft；确认每行都 `Complete` |
| `429` | 轮询过密 | 降低频率，间隔 ≥5 秒 |

## 7. 回滚与善后

- API 没有“撤销提交”：提交后要改只能等审核结束再发新版本。
- 已上架版本下架走 Partner Center 的 **Unpublish**。
- listing 每次修改都要重新提交才会生效。
- 日志里只有 Product ID 与 operation ID，不含 Key；Key 不要写进任何仓库文件或日志。

## 8. CI 自动化（可选）

仓库已有 `.github/workflows/release-store.yml`：Windows runner 构建扩展、校验后调用同一个
`tools/edge-publish.mjs` 上传并提交。启用前需要在仓库 **Settings → Secrets and variables → Actions** 配置：

```text
EDGE_API_KEY
EDGE_CLIENT_ID
EDGE_PRODUCT_ID
```

未配置时该 workflow 会在“Upload and submit”步骤明确报缺凭据，不影响 GitHub Release。

## 9. 每次发版检查清单

1. 提升 `package.json` 与 `extension/manifest.json` 版本（两者必须一致）。
2. 更新 `docs/releases/<version>.md` 与 `docs/releases/certification-notes-<version>.md`。
3. 构建 + 校验扩展包；确认 `dist/` 里对应该版本。
4. 如需上架：走本 Runbook 第 2–4 步（或配置 Secrets 后手动触发 `release-store.yml`，tag 填 `v<version>`）。
5. 审核通过后用第 5 步核对商店页版本。
