# protocol/ —— 协议契约冻结（Phase 0 / WP0.2）

> 单一源：`lib/method-catalog.mjs`、`mcp/tool-methods.mjs`、`lib/error-codes.mjs`
> 生成器：`tools/protocol-freeze.mjs`（本目录所有 JSON 由它生成，**禁止手写**）
> 门禁：`node tools/protocol-freeze.mjs --check`（Gate **G0-2**，漂移 `exit 1`）
> 上游计划：`docs/RUST-MIGRATION-PHASE0-PLAN.md` §4 WP0.2、§5 G0-2

---

## 1. 冻结口径（一律以实测为准）

| 项 | 冻结值 | 单一源 |
| --- | --- | --- |
| 协议方法 | **165** | `METHOD_COUNT` / `METHOD_NAMES` / `CATALOG_BY_METHOD` |
| owner 分布 | local 39 / session 109 / instance 17（合计 165） | `METHOD_OWNER_TABLE` |
| 幂等方法 | 99 / 165 | `METHOD_IDEMPOTENT` |
| MCP 工具 | **95** | `TOOL_METHODS` |
| 错误码 | **161** | `ERROR_CODE_LIST` |
| 错误码别名 | **27** | `ERROR_CODE_ALIASES` |
| 恢复建议 | 51（仅记录在 `errors.json`，不参与五计数） | `ERROR_RECOVERY` |
| 特性门 | **15** | `FEATURE_NAMES` / `FEATURE_FLOORS` |
| 方法级门 | 29 | `METHOD_FEATURE` / `METHOD_FEATURE_FLOOR` |
| `PROTOCOL_CURRENT` | **2.0** | `lib/method-catalog.mjs` |
| `MIN_COMPATIBLE_PROTOCOL` | **2.0** | `lib/method-catalog.mjs` |
| `PROTOCOL_BASELINE` | 1.9（仅兼容基线，**不是**当前 wire version） | `lib/method-catalog.mjs` |

这五个数字（165 / 95 / 161 / 27 / 15）是硬口径，写在生成器的 `EXPECTED_COUNTS` 里：
单一源合法演进导致计数变化时，必须显式改这个常量并重新生成，**不允许**为了让门禁变绿而放宽。
生成/校验前还会做单一源自洽校验（各表键数一致、方法全覆盖、alias 指向已知码等），
自洽校验失败直接拒绝生成，不写任何文件。

生成器只读取以下导出（全部来自三个单一源文件，无任何手写清单）：

| 单一源 | 读取的导出 |
| --- | --- |
| `lib/method-catalog.mjs` | `METHOD_NAMES`、`METHOD_COUNT`、`METHOD_EFFECT_TABLE`、`METHOD_FEATURE`、`METHOD_FEATURE_FLOOR`、`METHOD_IDEMPOTENT`、`METHOD_STATE`、`METHOD_OWNER_TABLE`、`PROTOCOL_CURRENT`、`MIN_COMPATIBLE_PROTOCOL`、`FEATURE_NAMES`；另读同文件导出的 `FEATURE_FLOORS`（feature 级 floor）、`PROTOCOL_BASELINE`（漂移证据）、`CATALOG_BY_METHOD`（方法数交叉校验） |
| `mcp/tool-methods.mjs` | `TOOL_METHODS` |
| `lib/error-codes.mjs` | `ERROR_CODE_LIST`、`ERROR_CODE_ALIASES`、`ERROR_RECOVERY`；另读 `ERROR_CODE_SET` 做 alias 目标校验 |

## 2. 产物清单

| 文件 | 内容 |
| --- | --- |
| `manifest.json` | `generatedAt`、三个单一源文件的 `sha256`/字节数、其余四个契约文件的 `sha256`、`counts`、`protocolCurrent`、`minCompatible`、`documentedDrift` |
| `methods.json` | 165 方法的 `name/owner/effect/feature/floor/idempotent/state` 行，以及 effect/owner/feature/featureFloor/idempotent 各表与 owner 分布、幂等计数 |
| `tools.json` | 95 工具的 `name → methods` 映射、`method → tools` 反向映射、`methodsNotInCatalog`（当前为空） |
| `errors.json` | 161 个 canonical 错误码（按单一源声明顺序）、27 个 alias、51 条恢复建议 |
| `features.json` | 15 个 feature + floor、`METHOD_FEATURE`、`METHOD_FEATURE_FLOOR` |

`protocol/` 内的参考快照**不由本工作包生成**，由 daemon-agent 负责，
本目录的生成器与 `--check` 不触碰它。

## 3. 再生成与校验命令

在仓库根执行（Windows 下 `node` 在 `D:/tools/node`，需要时先
`$env:PATH='D:/tools/node;'+$env:PATH`）：

```powershell
node tools/protocol-freeze.mjs            # 生成 protocol/*.json
node tools/protocol-freeze.mjs --check    # 逐字节校验，漂移 exit 1
```

生成（本次实测输出）：

```text
protocol-freeze: 写入 protocol/errors.json（11599 字节，sha256 bbec4fb5354d9ae4…）
protocol-freeze: 写入 protocol/features.json（3596 字节，sha256 60224838300fa9cf…）
protocol-freeze: 写入 protocol/manifest.json（3685 字节，sha256 cb1dd3f00b15701a…）
protocol-freeze: 写入 protocol/methods.json（88286 字节，sha256 e4feb7f8db488787…）
protocol-freeze: 写入 protocol/tools.json（16607 字节，sha256 ca2e1f4388bb909e…）
protocol-freeze: counts methods=165 tools=95 errorCodes=161 aliases=27 features=15
protocol-freeze: protocolCurrent=2.0 minCompatible=2.0 documentedDrift=4 条
protocol-freeze: OK —— 契约已生成；用 `node tools/protocol-freeze.mjs --check` 做漂移门禁。
```

校验（本次实测输出，`exit 0`）：

```text
protocol-freeze --check: 单一源读取完成（methods=165 tools=95 errorCodes=161 aliases=27 features=15）
protocol-freeze --check: 比对 5 个契约文件（generatedAt 取磁盘值归一：…）
protocol-freeze --check: OK   protocol/errors.json（sha256 bbec4fb5354d9ae4…）
protocol-freeze --check: OK   protocol/features.json（sha256 60224838300fa9cf…）
protocol-freeze --check: OK   protocol/manifest.json（sha256 cb1dd3f00b15701a…）
protocol-freeze --check: OK   protocol/methods.json（sha256 e4feb7f8db488787…）
protocol-freeze --check: OK   protocol/tools.json（sha256 ca2e1f4388bb909e…）
protocol-freeze --check: OK —— 5/5 个契约文件逐字节一致（exit 0）
```

漂移时的行为（实测：向 `protocol/methods.json` 末尾注入 1 字节后）：

```text
protocol-freeze --check: DRIFT protocol/methods.json —— 第 3716 行：磁盘 "X" ≠ 生成 ""
protocol-freeze --check: FAIL —— 1/5 个文件漂移：protocol/methods.json
protocol-freeze --check: 修复后在仓库根运行 `node tools/protocol-freeze.mjs` 重新生成。
[exit code 1]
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

### 5.1 已登记文档漂移（`manifest.documentedDrift`，4 条实测）

| id | 文档 | 文档说法 | 实测 | 处置建议 |
| --- | --- | --- | --- | --- |
| `drift-01-method-count-172` | `docs/RUST-MIGRATION-PLAN.md` L103/L277 | 172 方法 | `methods=165`（`METHOD_COUNT`/`METHOD_NAMES`/`CATALOG_BY_METHOD` 均为 165） | 契约以 165 为唯一口径；该文档由 lead 修订，本 WP 只读 |
| `drift-02-wire-version-1.9` | 内部对齐文档（不随发布） L28 | “当前 wire version 为 1.9” | `PROTOCOL_CURRENT=2.0`、`MIN_COMPATIBLE_PROTOCOL=2.0`、`PROTOCOL_BASELINE=1.9` | 兼容矩阵按 2.0 重算；1.9 只是基线，不是当前版本 |
| `drift-03-error-codes-158` | `crates/bridge-cli/README.md` L14/L77/L106/L107 | 158 码 + 48 条恢复建议 | `ERROR_CODE_LIST=161`、`ERROR_CODE_ALIASES=27`、`ERROR_RECOVERY=51` | `crates/bridge-cli` 为 Phase 0 只读：只登记不修改；其 `src/generated/error_codes.rs` 需重新生成 |
| `drift-04-feature-floors-9` | `crates/bridge-cli/README.md` L78/L106/L108 | 9 个 feature floor | `FEATURE_NAMES=15`、`FEATURE_FLOORS=15`、`METHOD_FEATURE_FLOOR=29` | feature floor 以 15 为准（后 6 个是 0.5.0 兼容对齐门）；README 需更新 |

### 5.2 出现新漂移时的处置

1. **单一源合法变更**（新增方法/工具/错误码/特性）：同步修改生成器 `EXPECTED_COUNTS`、
   运行生成、审查生成物 diff、连同源文件改动一起提交；不允许只改 JSON 不改生成器。
2. **文档说法过期**：不在本工作包改文档（所有权矩阵里文档归 lead）。在
   `documentedDrift` 增改条目（doc 路径 + 文档说法 + 实测值 + 处置建议），并告知 lead 修订文档。
3. **运行时无意的漂移**（改了源却没改契约）：视为回归，先 revert；`--check` 的
   `exit 1` 就是防止这种漂移进入 Phase 1 的硬门禁。
4. **禁止**为了变绿而删除/放宽 `EXPECTED_COUNTS`，也**禁止**手工编辑 `protocol/*.json`
   —— 下一次 `--check` 会立刻把它判成漂移。

## 6. 为什么不手写清单

- 手写清单必然滞后：同一时间点上游文档里同时存在 `172`、`158`、`1.9` 三个过期数字，
  而代码实测是 `165`、`161`、`2.0`；靠人肉记数已经在产生漂移。
- 单一源已有运行时消费者（`lib/protocol.mjs`、`lib/methods.mjs`、`mcp/server.mjs`、
  `tools/gen-protocol.mjs` 等）。契约再手写一份，就等于制造第三个口径。
- 冻结产物需要被 Rust crate / MCP / 后续 Phase 复用，必须机器可校验、可复现：
  生成器单向依赖单一源（`method-catalog → protocol/`），不反向 `import` 运行时；
  运行时也**不** `import` 生成器或 `protocol/`。
- `--check` 把“文档/契约是否追上代码”变成一条可执行的硬门禁，而不是评审时的口头承诺。

## 7. 边界、红线与回退

- 本工作包只新增 `protocol/{manifest,methods,tools,errors,features}.json`、
  `protocol/README.md`、`tools/protocol-freeze.mjs`；不改 `package.json`、
  `tools/package-portable.mjs`、`extension/**`、`dist/**`、`lib/**`、`daemon/**`、`mcp/**`、`crates/**`。
- 生成器对 `lib/`、`mcp/` 只读；`protocol/` 是新增目录，不进入默认发布路径，也不打 tag。
- 回退：删除 `protocol/` 目录与 `tools/protocol-freeze.mjs`，或不在 CI 里接入 `--check`，
  即完全旁路；对现有运行时零影响。
