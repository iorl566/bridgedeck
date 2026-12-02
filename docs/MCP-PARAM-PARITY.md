# MCP 参数面对标（2026-12-02 更新，替代旧版"27 个真缺口"）

> 数据来源：`node tools/migration/mcp-surface.mjs --strict`（当前 **exit 0**，不变量全 OK）。
> 旧版本文件里"真缺口 27 个/覆盖 58%"是 round 34 前口径，已过时；以下为当前结果。

## 1. 当前口径

| 维度 | 结果 |
| --- | --- |
| 我方 MCP 工具 | **100**（`protocol/mcp-tools.json`，Node/Rust 逐字一致） |
| BSK 0.6.0 | 55 个 `tool_*_params.json`；11 个官方 MCP 工具；77 个 wire 方法 |
| 工具级覆盖 | exact 46 / alias 3（含 `record_await`）/ family 4 / definition-only 3 / **missing 0** |
| 协议参数面（384 BSK 参数） | `gap=0`；其余全部归入 **envelope / dispatch / renamed / shape / bsk-policy / tool-local**（有理由登记） |
| MCP 参数面 | `gap=0`；`mcp_not_exposed = []`（协议已支持但 MCP 没暴露：无） |
| MCP 超集 | `extra_in_ours` 39 个我方独有工具（BSK 无对应方法，如 pdf/video/debug/trace/recipe 等） |

## 2. 关于 `record_await`

- BSK 有 `tool.record_await`（等待录制步骤完成）；我们没有 `record.await` wire 方法。
- 我方用 **MCP `browser_record_await`**（映射 `record.status` + 本地轮询 `timeout_ms`）实现同一语义。
- 已在 `tools/migration/mcp-surface.mjs` 的 `METHOD_ALIASES` 显式登记为 alias；`--strict` 现在通过。
- 同一原因也在 `TOOL_LOCAL_PARAMS` 登记了 `timeout_ms` 为工具本地参数（不进协议）。

## 3. BSK 策略字段（100 个）：刻意不抄

`context_id`/`depends_on`/`expect`/`observation_id` 等属于 BSK 的目标/严格策略层；我方用
`cooperate.sync` + session 控制 + `E_CONTROL_CONTEXT_INVALID` 承担。它们不是"漏实现"，
`mcp-surface` 把其归入 `bsk-policy` 桶并给出理由。

## 4. TS 扩展整栈（独立于 MCP 参数面）

- **Rust 链 + TS 扩展**：`rust-real-extension-ts-e2e` = 11/11 PASS。
- **Node 产品链 + TS 扩展**：历史报告 78/222（JS 0.4.5 扩展为 222/222）。这意味着 TS 扩展
  还缺 Node 产品链的大量玩法；需要按 e2e 失败项逐个补 TS 处理器，不属于"暴露参数"。
- 本轮已把 e2e 重跑放到后台（`apps/extension/.output/chrome-mv3`），结果见
  `reports/phase3/`/`docs` 更新；未通过前不要把 TS 扩展当默认发布扩展。

## 5. 复跑

```powershell
node tools/migration/mcp-surface.mjs --strict   # 0 = 工具/参数/不变量全部对齐
node tools/migration/diff-mcp.mjs               # Node vs Rust MCP 工具面逐字 diff
```
