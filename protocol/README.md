# protocol/ —— 协议契约冻结

> 单一源：`lib/method-catalog.mjs`、`mcp/tool-methods.mjs`、`lib/error-codes.mjs`
> 生成器：`tools/protocol-freeze.mjs`（本目录 JSON 由它生成，**禁止手写**）
> 门禁：`node tools/protocol-freeze.mjs --check`（漂移 `exit 1`）

---

## 1. 冻结口径（一律以实测为准）

| 项 | 冻结值 | 单一源 |
| --- | --- | --- |
| 协议方法 | **166** | `METHOD_COUNT` / `METHOD_NAMES` / `CATALOG_BY_METHOD` |
| owner 分布 | local 39 / session 110 / instance 17（合计 166） | `METHOD_OWNER_TABLE` |
| 幂等方法 | 100 / 166 | `METHOD_IDEMPOTENT` |
| MCP 工具 | **100** | `TOOL_METHODS` |
| 错误码 | **161** | `ERROR_CODE_LIST` |
| 错误码别名 | **27** | `ERROR_CODE_ALIASES` |
| 恢复建议 | 51（仅记录在 `errors.json`，不参与五计数） | `ERROR_RECOVERY` |
| 特性门 | **15** | `FEATURE_NAMES` / `FEATURE_FLOORS` |
| 方法级门 | 29 | `METHOD_FEATURE` / `METHOD_FEATURE_FLOOR` |
| `PROTOCOL_CURRENT` | **2.0** | `lib/method-catalog.mjs` |
| `MIN_COMPATIBLE_PROTOCOL` | **2.0** | `lib/method-catalog.mjs` |
| `PROTOCOL_BASELINE` | 1.9（仅最低兼容协议，**不是**当前 wire version） | `lib/method-catalog.mjs` |

这五个数字（166 / 100 / 161 / 27 / 15）是硬口径，写在生成器的 `EXPECTED_COUNTS` 里：
单一源合法演进导致计数变化时，必须显式改这个常量并重新生成，**不允许**为了让门禁变绿而放宽。
生成/校验前还会做单一源自洽校验（各表键数一致、方法全覆盖、alias 指向已知码等），
自洽校验失败直接拒绝生成，不写任何文件。

## 2. 产物

| 文件 | 内容 |
| --- | --- |
| `methods.json` | 方法清单：owner / effect / idempotent / feature 等元数据 |
| `tools.json` | MCP 工具映射（工具 → 方法） |
| `errors.json` | 错误码、别名、恢复建议 |
| `features.json` | 特性门与方法级门 |
| `manifest.json` | 计数、来源文件 sha256、各产物 sha256、`generatedAt`、`documentedDrift` |

`manifest.json` 是契约索引；其他四个文件的哈希记录在 `manifest.artifacts`。

## 3. 生成与校验

```bash
node tools/protocol-freeze.mjs            # 生成 protocol/{methods,tools,errors,features}.json + manifest.json
node tools/protocol-freeze.mjs --check    # 重新生成并与磁盘逐字节比较，漂移 exit 1
```

`--check` 只比较、不写盘；漂移时打印**漂移文件名 + 首个差异行**并 `exit 1`。

## 4. 逐字节可复现口径

- 编码 UTF-8，缩进 2 空格，换行 **LF**，文件末尾恰好一个换行。
- 所有对象键**递归稳定排序**（`stabilize()`）；数组保持单一源声明顺序
  （方法/工具/错误码的声明顺序本身是语义，不排序）。
- `manifest.generatedAt` 是唯一允许的时间戳。`--check` 先读取磁盘 `manifest.json` 的
  `generatedAt` 再生成，因此**时间戳不会造成假漂移**；除该字段外任何字节差异都判定为漂移。
- `manifest.artifacts` 记录其余四个契约文件的 `sha256`；`manifest.json` 自身不入哈希，避免自引用。
- 同一份单一源 + 同一 `generatedAt` ⇒ 逐字节相同（已由 `--check` 的多次实测验证）。

## 5. 漂移策略

1. **单一源合法变更**（新增方法/工具/错误码/特性）：同步修改生成器 `EXPECTED_COUNTS`、
   运行生成、审查生成物 diff、连同源文件改动一起提交；不允许只改 JSON 不改生成器。
2. **运行时无意的漂移**（改了源却没改契约）：视为回归，先 revert；`--check` 的
   `exit 1` 就是防止这种漂移进入发布的硬门禁。
3. **禁止**为了变绿而删除/放宽 `EXPECTED_COUNTS`，也**禁止**手工编辑 `protocol/*.json`
   —— 下一次 `--check` 会立刻把它判成漂移。

## 6. 为什么以单一源生成

- 手写清单必然滞后：同一时间点不同文档里可能同时存在多个过期数字，靠人肉记数已经在产生漂移。
- 单一源已有运行时消费者（`lib/protocol.mjs`、`lib/methods.mjs`、`mcp/server.mjs`、
  `tools/gen-protocol.mjs` 等）。契约再手写一份，就等于制造第三个口径。
- 冻结产物需要被 MCP / CLI / SDK 复用，必须机器可校验、可复现：
  生成器单向依赖单一源（`method-catalog → protocol/`），不反向 `import` 运行时；
  运行时也**不** `import` 生成器或 `protocol/`。

## 7. 边界

- `protocol/` 只承载契约快照，不参与运行时加载；修改协议行为必须改单一源与运行时实现。
- 生成器对 `lib/`、`mcp/` 只读。
- 其他生成物：`extension/src/generated/protocol.js`、`docs/PROTOCOL-METHODS.md` 由
  `tools/gen-protocol.mjs` 生成，`protocol/schemas.json` 由 `tools/schema-freeze.mjs` 生成，各自有 `--check` 门禁。
