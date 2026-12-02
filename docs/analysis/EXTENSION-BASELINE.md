# 扩展注入面基线（WP0.6 / browser-agent）

> 上游：`docs/RUST-MIGRATION-PHASE0-PLAN.md` §1.1（扩展静态注入 392 B / 1 文件）、§4 WP0.6、§5 G0-6。
> 工具：`tools/migration/extension-baseline.mjs`（只读，不写任何文件）。
> 本文件只**登记事实**：不修改 `extension/**`，不修改 `docs/REAL-SITE-REGRESSION.md`，不改任何发布路径。
> 数据采集时间：2026-12-01（Asia/Shanghai），采集时工作树 HEAD 未变更。

---

## 1. 目的与范围

Phase 0 要把「扩展给用户浏览的每个站点打多少静态税、按需注入多大」变成可复现数字，而不是文档里手写的「约几百字节」。本 WP 的范围：

| 在范围内 | 不在范围内 |
| --- | --- |
| `extension/manifest.json` 的静态 `content_scripts` 事实 | 修改扩展代码（Phase 0 红线） |
| 按需注入（`chrome.scripting.executeScript` 的 `files:`）文件清单与字节 | 修改 `docs/REAL-SITE-REGRESSION.md` 的 TODO 状态（只登记） |
| `injected/page-lib.js` 与 `injected/parts/*.part` 的合并一致性 | 运行时注入次数/耗时（属 Phase 1 行为差分，需 E2E 埋点） |
| BSK 0.6.0 按需注入面的静态事实对照 | BSK 源码落地到本仓库（红线：只登记派生事实） |

---

## 2. 统计口径与复现命令

### 2.1 口径

1. **静态注入** = `extension/manifest.json` 中 `content_scripts[].js` 列出的文件，按 `fs.statSync().size` 计字节（不是 gzip、不是行数）。静态注入对**每个 frame、每个 document** 生效。
2. **按需注入** = `extension/**/*.js` 中所有 `chrome.scripting.executeScript({...})` 调用的 `files:` 实参，解到具体文件后计字节。支持三种写法：
   - 字面量：`files: ['injected/page-lib.js']`；
   - 同文件字符串常量：`files: [TRANSPORT_FILE]`；
   - 形参转发：`injectFile(tabId, file, ...)` + `files: [file]`，工具会反解同文件里该函数的调用点，并展开 `SESSION_FILES.map((file) => ...)` 这类集合常量。
3. **内联函数注入** = `func:`/`args:` 形态（源码模块被序列化进页面执行），只登记调用点数与所属模块，不统计函数体字节。
4. **page-lib 合并一致性** = 按 `tools/build-page-lib.mjs` 的规则（`injected/parts/*.part` 按文件名排序后直接拼接）复核 `injected/page-lib.js`。
5. **排除**：`extension/vendor/**`（第三方 mbed/词表二进制，不参与页面注入）、`*.test.*` 与 `__tests__/`（测试代码不是注入面）。
6. **BSK 参考**：只读 `.ref/bsk-0.6.0-src`（提取 entrypoint 注册事实与调用点）与 `.ref/ext`（历史构建产物，实测版本见 §4.3）。

> 工具不写文件；`--check` 用冻结口径做漂移判定，不一致时 `exit 1`。

### 2.2 复现命令（PowerShell，仓库根）

```powershell
$env:PATH='D:/tools/node;'+$env:PATH
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
node tools/migration/extension-baseline.mjs            # 人读摘要
node tools/migration/extension-baseline.mjs --json     # 机器可读
node tools/migration/extension-baseline.mjs --check    # 漂移判定（当前 exit 0）
```

---

## 3. 基线表

### 3.1 `extension/manifest.json`

| 项 | 实测值 |
| --- | --- |
| `manifest_version` | 3 |
| `version` | 0.4.5 |
| `minimum_chrome_version` | 111 |
| `permissions` / `host_permissions` | 14 / 1（`<all_urls>`） |
| `background.service_worker` | `background.js`，76 B，`type=module`（内容只有一行 `import './src/bridge.js';`，真正入口 `src/bridge.js` 40822 B，属后台面、非页面注入面） |
| 静态 `content_scripts` 条目数 | **1** |
| 静态 js 文件数 | **1** |
| `matches` 数 | **1**（`<all_urls>`） |
| `run_at` | `document_start` |
| `all_frames` | `true` |
| `world` | `ISOLATED` |
| **静态注入总字节** | **392 B** |

静态注入明细：

| 文件 | 字节 | run_at | all_frames | world | matches |
| --- | --- | --- | --- | --- | --- |
| `content/bootstrap.js` | 392 | `document_start` | true | ISOLATED | `<all_urls>` |

`content/bootstrap.js` 的职责只有一件事：`document_start` 时发一条 `chrome.runtime.sendMessage({ type: 'bb.page.ensure' })`，由后台决定是否注入 `injected/page-lib.js`（见 `content/bootstrap.js` 第 6 行、`src/bridge.js` 第 594–598 行）。**392 B 就是「信号通道」的成本**，不是能力库本体。

### 3.2 `injected/page-lib.js` 与分块

| 项 | 实测值 |
| --- | --- |
| 合并产物 | `injected/page-lib.js` = **206824 B** |
| 分块数 | 23 个 `*.part` |
| 分块字节合计 | **206824 B**（与合并产物逐字节相等） |
| 拼接一致性 | **true**（工具按 `tools/build-page-lib.mjs` 规则重算比对通过） |

分块明细（按合并顺序）：

| # | 分块 | 字节 | # | 分块 | 字节 |
| --- | --- | --- | --- | --- | --- |
| 1 | `00-head.part` | 4606 | 13 | `51-key-fill.part` | 7949 |
| 2 | `10-state-util.part` | 7255 | 14 | `52-select-facts.part` | 10048 |
| 3 | `20-observe.part` | 27745 | 15 | `60-signature.part` | 3191 |
| 4 | `25-color-graph.part` | 3783 | 16 | `61-perf-human.part` | 7309 |
| 5 | `25b-stealth-walk.part` | 14644 | 17 | `70-extract.part` | 7441 |
| 6 | `26-action-graph.part` | 2738 | 18 | `80-pointer.part` | 10587 |
| 7 | `27-visual-hit.part` | 14951 | 19 | `81-grid-extract.part` | 3274 |
| 8 | `30-resolve.part` | 9163 | 20 | `82-extract-discovery.part` | 12310 |
| 9 | `31-graph-format.part` | 14116 | 21 | `90-dispatch.part` | 6550 |
| 10 | `40-actions.part` | 6193 | 22 | `91-wheel-upload.part` | 5429 |
| 11 | `41-deep.part` | 9684 | 23 | `99-close.part` | 7039 |
| 12 | `50-visual.part` | 10819 | | **合计** | **206824** |

> 分块只改善源码组织；运行时仍是单文件单 IIFE 一次注入（`tools/build-page-lib.mjs` 注释即此口径）。

### 3.3 按需注入模块清单（`chrome.scripting.executeScript` 的 `files:`）

**6 个文件 / 合计 262402 B**：

| # | 文件 | 字节 | 注入世界 | 调用点（源码位置） | 触发场景 |
| --- | --- | --- | --- | --- | --- |
| 1 | `injected/page-lib.js` | 206824 | ISOLATED | `src/bridge.js:598`、`src/inject.js:137`、`src/inject.js:268` | observe/动作页面能力库 |
| 2 | `content/record-capture.js` | 23362 | ISOLATED | `src/content-inject.js:19`（`RECORD_FILE`） | 录制 |
| 3 | `content/cooperation.js` | 21441 | ISOLATED | `src/content-inject.js:19`（`SESSION_FILES[1]`） | 会话/借用协作 UI |
| 4 | `injected/main-console.js` | 6377 | **MAIN** | `src/page-hooks.js:44` | console/调试采集才注入主世界钩子 |
| 5 | `content/human-watch.js` | 3731 | ISOLATED | `src/content-inject.js:19`（`SESSION_FILES[0]`） | 人工输入监听 |
| 6 | `injected/main-console-restore.js` | 667 | **MAIN** | `src/page-hooks.js:64` | 还原主世界补丁 |
| | **合计** | **262402** | | | |

注入点分布（同一文件可被多处注入，工具按文件聚合）：

- `injected/page-lib.js` 由 3 个调用点注入：
  - `bb.page.ensure` 消息回执（`src/bridge.js:598`，按 `sender.frameId` 做 frame 级 `frameIds` 注入）；
  - `injectPageLib()` 兜底补注入（`src/inject.js:137`，注释口径为「content script 缺失时，例如扩展重载后的旧页面」）；
  - `execPageAllFrames()` 检测到返回 `__bbMissing` 后，按同一 `target` 补注入（`src/inject.js:268`）。
- `content/*.js` 三个文件都由 `src/content-inject.js` 的 `injectFile()` 注入，且都传 `allFrames: true`、`injectImmediately: true`。
- 两个 MAIN world 文件只在 console/调试采集路径注入，命令结束可主动还原（`src/page-hooks.js` 头注释的设计意图）。

### 3.4 内联函数注入与 `chrome.scripting` API 面

| 项 | 实测值 |
| --- | --- |
| `chrome.scripting.executeScript(...)` 调用点（含 `files:` 与 `func:`） | 36 |
| 其中 `files:` 注入点 | 6 |
| 其中内联 `func:`/`args:` 注入点 | **30** |
| 内联注入涉及的源码模块 | 15 个：`src/borrow-ui.js`、`src/bridge.js`、`src/cooperation.js`、`src/inject.js`、`src/ops.js`、`src/overlay-suppress.js`、`src/quick.js`、`src/record-overlay.js`、`src/rules.js`、`src/tabs-help.js`、`src/takeover.js`、`src/target-marker-client.js`、`src/video-status-chip.js`、`ui/debug.js`、`ui/ops.js` |
| `chrome.scripting.registerContentScripts` | **0** |
| `chrome.scripting.updateContentScripts` / `removeContentScripts` | 0 / 0 |
| `chrome.scripting.insertCSS` | **0** |

> 内联注入是「源码模块的闭包被序列化进页面执行」，不产生文件字节，但会产生**可审计性与版本一致性成本**（如 `src/inject.js:12` 要求 `LIB_VERSION` 与 `page-lib.js` 手工同步）。本基线只登记数量与来源模块。

---

## 4. 与 BSK 0.6.0「按需 `chrome.scripting` 注入」的差距

### 4.1 BSK 0.6.0 实测事实（工具 `[7]` 段，来源 `.ref/bsk-0.6.0-src`，`apps/extension/package.json` version=0.6.0）

**4 个 content script entrypoint，全部 `registration: "runtime"`（不写进 manifest 的 `content_scripts`）**：

| entrypoint | registration | run_at | all_frames | matches 数 |
| --- | --- | --- | --- | --- |
| `content.ts` | `runtime` | `document_end` | false | 1（`<all_urls>`） |
| `cooperation.content.ts` | `runtime` | `document_start` | true | 1（`<all_urls>`） |
| `record-frame.content.ts` | `runtime` | `document_start` | true | 1（`<all_urls>`） |
| `long-screenshot-page.content.ts` | `runtime` | `document_end` | false | 2（`http://*/*`、`https://*/*`） |

**2 个 `chrome.scripting.registerContentScripts` 注册常量（声明式按需注册，由浏览器管生命周期）**：

| id | js | run_at | all_frames | persistAcrossSessions |
| --- | --- | --- | --- | --- |
| `bsk-tier-b-cooperation` | `content-scripts/cooperation.js` | `document_start` | true | false |
| `bsk-tier-b-record-frame` | `content-scripts/record-frame.js` | `document_start` | true | false |

**7 个 `executeScript` 文件注入调用点，覆盖 4 个构建产物文件**（`content-scripts/content.js`、`cooperation.js`、`record-frame.js`、`long-screenshot-page.js`）；**内联 `func:` 注入点 = 0**；`insertCSS` = 0（工具同口径扫描）。

> 推论：BSK 0.6.0 的「按需注入」是**两层**——声明式 runtime 注册（浏览器保证 `document_start` 与导航重挂）+ 命令级 `executeScript` 补注入，且**没有内联函数注入面**。0.6.0 本地无构建产物（`.ref/ext` 实为 0.4.2，见 §4.3），因此 0.6.0 的构建后 `manifest.json` 无法实测；「静态 `content_scripts` = 0」来自两条源码证据：4 个 entrypoint 全为 `registration: "runtime"`，且 `wxt.config.ts` 在 `content_scripts` 为空时删除该字段（不是实测构建产物，已如实标注）。

### 4.2 逐项差距

| # | 维度 | 我们（0.4.5 实测） | BSK 0.6.0（静态事实） | 差距定性 |
| --- | --- | --- | --- | --- |
| 1 | 静态注入税（每 frame/每 document） | **1 文件 / 392 B**（`content/bootstrap.js`，`document_start`、`all_frames`、`<all_urls>`） | 推断 **0 文件**（全部 runtime 注册） | 我们多 392 B **常量成本**；换来不依赖 runtime 注册时序的「可发送信号」，后台再决定是否注入 page-lib。属**有意识取舍**，不是能力缺口 |
| 2 | 按需注入的声明方式 | 一次性 `executeScript` + 自建 `Map` 缓存 + `webNavigation.onCommitted` 清理（`src/content-inject.js`、`src/page-hooks.js`） | `registerContentScripts`（2 个注册常量）+ 命令级 `executeScript` 补注入 | **真实差距**：导航竞态与时序由我们自己兜（`forgetContentScripts`、`forgetHooks`）；BSK 由浏览器保证 `document_start` 重挂与撤销 |
| 3 | 注入文件集合 | 6 文件 / 262402 B（page-lib 占 78.8%） | 4 文件（0.4.2 构建产物口径：`content.js` 807878 / `cooperation.js` 15557 / `record-frame.js` 31837 / `long-screenshot-page.js` 12624；0.6.0 构建字节本地不可得） | 文件数我方更多、单文件更小；**0.6.0 字节无法对标**，不做体积结论 |
| 4 | 内联函数注入面 | **30 个调用点 / 15 个源码模块**（overlay、status-chip、help、takeover、ops 等） | **0**（7 个注入点全部走 `files:`） | **真实差距**：我们的注入面更宽、审计粒度更粗（源码模块被序列化进页面）；后续 Rust 化时这是要收敛的点 |
| 5 | 主世界（MAIN）注入 | 2 文件：`injected/main-console.js`（6377 B）、`main-console-restore.js`（667 B），仅 console/调试采集时按需注入 | 7 个文件注入点均未声明 `world`（默认 ISOLATED），**0 处主世界文件注入** | **真实差距**：主世界补丁面（console/fetch/XHR）我们更宽；已在 `src/page-hooks.js` 里做成按需 + 可还原，但仍是差异 |
| 6 | 注入超时护栏 | 36 个调用点均未被 `withTimeout` 包裹（`src/timeout.js` 存在且被大量使用，但未用于 `chrome.scripting` 注入；`inject.js` 内无 timeout/deadline） | `executeScriptBounded()`（3s）统一包裹 4 个注入点 | **真实差距**：注入悬挂时我们只能靠上层命令 deadline 兜底 |

> 结论一句话：**静态税已达标（392 B，比 BSK 0.4.2 的 867896 B 低约 99.95%），但「按需注入」的组织度不如 BSK 0.6.0**（无声明式注册、内联注入面 30 vs 0、无注入超时护栏、主世界注入面更宽）。Phase 0 只登记，不在本阶段修。

### 4.3 明确不用于 BSK 0.6.0 对标的数据

`.ref/ext/manifest.json` 实测 `version = 0.4.2`，包含 **3 个静态 `content_scripts` 条目 / 4 个 js 文件 / 合计 867896 B**（`content.js` 807878、`record-frame.js` 31837、`cooperation.js` 15557、`long-screenshot-page.js` 12624）。

它的用途只有两个：

1. 说明 BSK 自己从 0.4.2 的「静态全量注入」演进到了 0.6.0 的「runtime 注册 + 按需注入」，我们 392 B 的静态税是**相对 0.4.2 的 99.95% 降幅**；
2. 给 0.6.0 构建字节缺失时提供**同文件历史趋势**参考。

**不得**把 `.ref/ext` 的数字写成「BSK 0.6.0 实测」，工具输出里也已用 `version=0.4.2` 和「不是 0.6.0 事实」显式标注。

---

## 5. `docs/REAL-SITE-REGRESSION.md` 仍为 `TODO` 的项（只登记，不修）

采集时该文件共 16 行表格项：`已覆盖` 4 项、`部分` 6 项、`TODO` 6 项。以下按原文行号登记 **6 个 `TODO` 项**，本 WP **不修改**该文件、不改实现、不改状态：

| 原文件行号 | 0.6 项 | 状态 | 原表说明 | 与注入面的关系（只备注） |
| --- | --- | --- | --- | --- |
| L9 | 迟到 `RECORD_QUERY` / `HELP_QUERY` | TODO | 需要 content overlay 生命周期夹具 | 依赖 `content/cooperation.js` / `content/record-capture.js` 注入后 overlay 的消息时序 |
| L10 | toast `timedOut` 语义 | TODO | 需要借用确认超时夹具 | 依赖借用确认 UI 的注入生命周期 |
| L13 | VOM 负 z-index 背景 | TODO | 未实现 BSK 的 root stacking context 规则 | `injected/page-lib.js` 的可见性判定内部逻辑 |
| L16 | ProseMirror caret 接受规则 | TODO | 未复刻 BSK 的 caret 位置接受逻辑 | `injected/page-lib.js`（`51-key-fill` / `40-actions` 分块） |
| L18 | file chooser fencing | TODO | 需要原生选择器拦截时序夹具 | 页面动作 + 主世界/隔离世界协作时序 |
| L21 | press 每步 abort | TODO | 未做每 key 事件 pre-dispatch abort 夹具 | `injected/page-lib.js` 按键派发路径 |

> `部分` 状态 6 项与 `已覆盖` 4 项不在本 WP 登记范围，保持原文件不变。以上 6 项全部是**行为语义/夹具**缺口，与「注入面字节与组织方式」正交：Phase 0 不修，Phase 1–3 Rust 化时需保持语义等价，夹具补齐后再由原文件 owner 改状态。

---

## 6. Gate G0-6 扩展部分判定

G0-6 在 `docs/RUST-MIGRATION-PHASE0-PLAN.md` §5 中定义为**软门禁**：「BSK 0.6.0 对比有据」。本 WP 承担的扩展部分判定如下：

| 判定项 | 证据 | 结论 |
| --- | --- | --- |
| 静态注入基线可复现 | `node tools/migration/extension-baseline.mjs --check` → `exit 0`，静态 = 1 文件 / 392 B | **PASS** |
| 静态注入数字与计划一致 | 计划 §1.1「1 个文件 / 392 字节」= 实测 `actual=392` | **PASS** |
| 按需注入面全量登记 | 6 文件 / 262402 B，每个文件可追到调用点行号 | **PASS** |
| page-lib 分块一致性 | 23 分块合计 206824 B = 合并产物 206824 B，`concatMatches=true` | **PASS** |
| BSK 0.6.0 对照有据 | 4 个 runtime entrypoint + 2 个 `registerContentScripts` 常量 + 7 个文件注入调用点，6 条差距成文（§4.2） | **PASS（软门禁内）** |
| 数字标注诚实性 | 0.6.0 无本地构建产物 → 静态 `content_scripts`=0 标注为「源码推断」；`.ref/ext` 标注为 0.4.2 | **PASS** |

**红线合规**（采集与写盘期间核对）：

- 只写 `tools/migration/extension-baseline.mjs`、`docs/analysis/EXTENSION-BASELINE.md`；
- `git status --porcelain -- extension docs/REAL-SITE-REGRESSION.md` 输出为空 → `extension/**` 与回归清单**零改动**；
- 未改 `package.json`、`tools/package-portable.mjs`、`dist/**`、`lib/**`、`daemon/**`、`mcp/**`、`crates/**`；未打 tag、未发布、未删除既有文件；
- 未把 BSK 源码复制进仓库：`.ref/` 只在本地只读，本文件与工具输出只含派生事实（文件名、字节、注册参数）。

---

## 7. 已知局限与后续（Phase 1 再动）

| # | 局限 | 影响 | 后续 |
| --- | --- | --- | --- |
| L1 | 只统计 `chrome.scripting` 面；`insertCSS` 实测 0，但不覆盖 offscreen / service worker 等非页面注入 | 后台体积不在本基线 | 归 WP0.1 包体基线 |
| L2 | 形参转发反解是静态启发式（识别 `sink(tab, param)` / `COLL.map((x) => sink(..., x))`）；新增间接注入形态可能漏统计 | 清单可能少计 | `--check` 会因清单与 `EXPECTED_ON_DEMAND` 不一致而 FAIL，需人工确认后更新常量 |
| L3 | 不统计运行时实际注入次数与耗时 | 无法回答「每站点平均注入多少字节」 | Phase 1 行为差分（E2E 埋点） |
| L4 | BSK 0.6.0 无本地构建产物，按需文件字节不可得 | 体积不能对标 0.6.0 | Phase 1 用 0.6.0 源码本地构建或 CI 下载后补测 |
| L5 | 内联注入只计调用点数，不计函数体序列化字节 | 注入面实际体积被低估 | Phase 1 用打包产物字节衡量 |

---

## 8. 复现命令的真实输出（2026-12-01 采集）

命令：

```powershell
$env:PATH='D:/tools/node;'+$env:PATH
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
node tools/migration/extension-baseline.mjs
```

真实输出：

```text
扩展注入面基线（WP0.6）
生成时间：2026-12-01T03:50:28.759Z

[1] extension/manifest.json
  manifest_version          = 3
  version                   = 0.4.5
  minimum_chrome_version    = 111
  permissions / host        = 14 / 1
  background.service_worker = background.js (76 B, type=module)

[2] 静态 content_scripts（每个 frame/每个 document 都注入）
  条目数 = 1；js 文件数 = 1；matches 数 = 1
  run_at = document_start；all_frames = true；world = ISOLATED
   - content/bootstrap.js  392 B  run_at=document_start all_frames=true world=ISOLATED
  静态注入总字节 = 392 B

[3] injected/page-lib.js（合并产物）
  injected/page-lib.js = 206824 B；分块 23 个，分块合计 206824 B；拼接一致 = true

[4] 按需注入（chrome.scripting.executeScript 的 files:）
  文件数 = 6；按需注入总字节 = 262402（相对静态 66939.3%）
   - content/cooperation.js  21441 B  exists=true
       ← src/content-inject.js:19  world=ISOLATED
   - content/human-watch.js  3731 B  exists=true
       ← src/content-inject.js:19  world=ISOLATED
   - content/record-capture.js  23362 B  exists=true
       ← src/content-inject.js:19  world=ISOLATED
   - injected/main-console-restore.js  667 B  exists=true
       ← src/page-hooks.js:64  world=MAIN
   - injected/main-console.js  6377 B  exists=true
       ← src/page-hooks.js:44  world=MAIN
   - injected/page-lib.js  206824 B  exists=true
       ← src/bridge.js:598  world=ISOLATED
       ← src/inject.js:137  world=ISOLATED
       ← src/inject.js:268  world=ISOLATED

[5] 内联函数注入（func:/args:）
  调用点 = 30
   - src/borrow-ui.js
   - src/bridge.js
   - src/cooperation.js
   - src/inject.js
   - src/ops.js
   - src/overlay-suppress.js
   - src/quick.js
   - src/record-overlay.js
   - src/rules.js
   - src/tabs-help.js
   - src/takeover.js
   - src/target-marker-client.js
   - src/video-status-chip.js
   - ui/debug.js
   - ui/ops.js

[6] chrome.scripting API 使用计数
  executeScript            = 36
  registerContentScripts   = 0
  updateContentScripts     = 0
  removeContentScripts     = 0
  insertCSS                = 0

[7] BSK 0.6.0 参考（可选）
  版本 = 0.6.0；ref = .ref/bsk-0.6.0-src
  content script entrypoints = 4
   - content.ts  registration=runtime runAt=document_end allFrames=false matches=1
   - cooperation.content.ts  registration=runtime runAt=document_start allFrames=true matches=1
   - long-screenshot-page.content.ts  registration=runtime runAt=document_end allFrames=false matches=2
   - record-frame.content.ts  registration=runtime runAt=document_start allFrames=true matches=1
  chrome.scripting.registerContentScripts 注册常量 = 2
   - COOPERATION_SCRIPT_ID  js=content-scripts/cooperation.js runAt=document_start allFrames=true persistAcrossSessions=false
   - RECORD_FRAME_SCRIPT_ID  js=content-scripts/record-frame.js runAt=document_start allFrames=true persistAcrossSessions=false
  文件注入调用点 = 7；内联 func 调用点 = 0
   - content-scripts/content.js  builtArtifact=807878 B
   - content-scripts/cooperation.js  builtArtifact=15557 B
   - content-scripts/long-screenshot-page.js  builtArtifact=12624 B
   - content-scripts/record-frame.js  builtArtifact=31837 B
  历史构建产物 .ref/ext/manifest.json：version=0.4.2 content_scripts 条目=3 js 文件=4 合计=867896 B（不是 0.6.0 事实，仅作演进对照）

[8] 基线判定
  PASS  静态 content_scripts 条目数  expected=1 actual=1
  PASS  静态注入文件清单  expected=["content/bootstrap.js"] actual=["content/bootstrap.js"]
  PASS  静态注入总字节  expected=392 actual=392
  PASS  按需注入文件清单  expected=["content/cooperation.js","content/human-watch.js","content/record-capture.js","injected/main-console-restore.js","injected/main-console.js","injected/page-lib.js"] actual=["content/cooperation.js","content/human-watch.js","content/record-capture.js","injected/main-console-restore.js","injected/main-console.js","injected/page-lib.js"]
  PASS  page-lib 合并产物与分块一致  expected=true actual=true
  PASS  按需注入文件均可解析  expected=[] actual=[]

结论：基线一致（PASS）
```

> 说明：`[4]` 段中的「相对静态 66939.3%」只是字节比值的机械输出（按需总量 / 静态总量），**不代表**每次访问页面的实际注入量；实际注入量取决于命令路径，最大单次注入是 `injected/page-lib.js`（206824 B）一次。

`--check` 退出码：`0`（当前基线无漂移）。

---

## 9. 回退

纯新增文件：

```text
删除 tools/migration/extension-baseline.mjs
删除 docs/analysis/EXTENSION-BASELINE.md
```

零影响：不改运行时、不改发布路径、不改 `extension/**`。`docs/analysis/` 若为本 WP 首次创建，目录可一并删除（其他 WP 若已向该目录写入文件则只删本文件）。
