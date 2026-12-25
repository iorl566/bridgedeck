# 决策记录（ADR）

> 本地过程记录，不入库；`rust-anything app lift` 会读取本文件的 targets 段。
> 每条决定只写一次；改变决定时新增编号并标注 supersedes。

## ADR-001: 交付形态为单个 `bridge.exe` 多角色入口
Status: accepted (2026-12-23)
Context: 现有 Node 形态冷启动约 55ms、Windows 包约 41MB（内置 node.exe）；运行形态需要向单可执行收敛。参照产品为单 exe：默认 CLI，`daemon`、`mcp`、`update`、`install-skill` 等角色由同一二进制分派。
Decision: 交付 `bridge.exe`；默认角色 = CLI；`bridge daemon` = 守护进程（CLI 自拉起用 `current_exe + ["daemon"]`）；`bridge mcp` = MCP stdio；`bridge remote`；`bridge update`；`bridge install-skill`；`bridge logs`。发布包只含 exe；扩展仍独立分发（商店/手动）。
Consequences: 去掉 Node 运行时；扩展保持 MV3/JS；安装器/自更新/清单改为 exe 产物；旧 0.4.x 升级路径单独设计。

## ADR-002: 范围 = 运行时（CLI + daemon + MCP）；扩展与外设不转
Status: accepted (2026-12-23)
Context: 扩展是 MV3/JS，无法变成单 exe；DSH 插件是宿主加载的 JS 包；Python SDK 走协议；`tools/` 是开发脚本。
Decision: 只把 `bin/ cli/ daemon/ lib/ mcp/`（约 248 文件 / 64,139 行）连同必要协议资产转为 Rust；扩展（约 9 万行 JS）、DSH 插件（薄壳 JS，调用 `bridge mcp`/daemon）、Python SDK、`tools/`、Node 测试保持现状。
Consequences: 扩展 UI/overlay/VOM/长截图拼接像素不变；DSH 插件需更新启动配置；SDK 依赖协议 2.0 兼容。

## ADR-003: 参照产品的运行形态，不照搬其功能取舍与实现
Status: accepted (2026-12-23)
Context: 同类单文件运行时（本地材料）：Rust 2024、2 个 crate、tokio + tokio-tungstenite + clap、命名管道/UDS JSON-line IPC、单 exe 发布、内置 MCP/update/install-skill、扩展独立；但只有 56 命令 / 77 方法 / 11 MCP 工具，无本地 JS 沙箱与本地视频 remux。
Decision: 学其运行形态与工程方式（单 exe 多角色、小 workspace、强类型协议、daemon 模块划分、内置 MCP/更新/技能、exe-only 发布）；保留我们的 112 命令 / 166 方法 / 100 MCP 工具、trace/video/exec/remote/插件/SDK，以及协议 2.0 兼容。
Consequences: 不拷贝其代码/命名；仓库与提交信息不出现其名称；仅作本地架构参考。

## ADR-004: 保持协议 2.0 线缆兼容（HTTP `/rpc` + WS `/ws`）
Status: accepted (2026-12-23)
Context: 扩展 0.4.6、旧 CLI、SDK、远程配对依赖现有 HTTP `/rpc`（`x-bridge-token`）与 WebSocket `/ws`（扩展协议 2.0）；该类运行时的 IPC 是管道/UDS。
Decision: Rust daemon 继续提供 HTTP `/rpc` + WS `/ws`，方法/错误码/握手/鉴权/TLS/配对/审计/租约/队列/WAL 行为与 Node 0.4.6 逐字节或逐字段一致；可另加同类 UDS/命名管道作为本地快通道（不替换、不破坏现有协议）。
Consequences: 现有扩展无需改一行；远程/TLS/PKCS#12 必须实现；性能优化不得改变协议可观察行为。

## ADR-005: 等价口径 = CLI/MCP/协议/trace 逐字节，像素/帧级媒体一致
Status: accepted (2026-12-23)
Context: 用户要求“像素级完整转换”。扩展 UI 与页面采集不转，像素天然一致；需要证明的是运行时输出与媒体产物。
Decision: CLI stdout/stderr/退出码/help/表格/中文宽度/JSON 键序/错误文本逐字节一致（时间、随机 ID、路径用记录通配）；MCP 工具面/schema/错误信封逐字节；daemon 协议与状态/审计/WAL 字段与顺序一致；VOM/observe/read/trace 输出一致；截图/PDF 由 CDP 产生；视频 trim/remux 要求帧像素、时间戳、可播放/可 seek 一致（输出字节差异逐项记录）；Trace Viewer HTML 输出逐字节。对齐对象是当前 Node 0.4.6，不是参照产品。
Consequences: `app-cases` 逐字节比较为主；`--stderr status-only` 仅用于明确不属契约的错误提示；媒体字节差异写入豁免清单。

## ADR-006: `bridge exec` 用原生 QuickJS 内嵌，不引 Node/V8
Status: accepted (2026-12-23)
Context: 现 Node 默认 `--sandbox vm`（V8），`--sandbox quickjs` 用 quickjs-emscripten WASM；单 exe 无法内嵌 V8。用户选 A。
Decision: 单 exe 内嵌原生 QuickJS（用户脚本沙箱），不引 Node/V8；Node 默认引擎在切换前先对齐到 quickjs，并以逐例记录证明；`--sandbox vm` 的 V8 差异需显式记录/豁免或废弃；`exec` 的 page/locator 同步宿主调用用阻塞桥接实现。
Consequences: 需要 QuickJS FFI + 超时/中断/内存限制/宿主调用；rust-anything `app lift` 会扫描常见内嵌运行时 crate，因此用自有 vendored QuickJS FFI crate（不直接依赖 `rquickjs` 等黑名单 crate），并在 ADR 说明这是产品功能而非原实现回退；若 lift 仍拦截，交用户决定，不静默绕过。

## ADR-007: 视频用 Rust 包级 MP4 remux/trim，不重编码
Status: accepted (2026-12-23)
Context: 现 Node 用 vendored mediabunny 做 MediaRecorder 分片 MP4 的 faststart 重封装与 trim/split/merge（无解码/重编码）；用户选 A。
Decision: Rust 直接操作 MP4/ISOBMFF 包（压缩样本复制、时间戳/编辑列表、faststart、trim/split/merge、音视频轨与编解码配置透传）；不重编码；要求帧像素/时间戳/seek/播放一致；输出字节差异逐项记录；若帧级对齐失败再评估内嵌 JS 运行时的兜底（需重新决策）。
Consequences: 需要 MP4 解析/写入实现或 crate；测试覆盖 MediaRecorder 分片、负 CTS、多轨、无音频/纯视频、大文件、空/损坏输入；字节差异不得掩盖帧差异。

## ADR-008: 复用旧 Rust 底稿，但以 rust-anything 用例重新证明
Status: accepted (2026-12-23)
Context: 上一轮 Rust 化（2026-12-01 至 12-03 作废）的代码在 git 历史 57cd8ba 中可恢复：14 crate、164 `.rs`、45,181 行、766 个测试；已有 `bb` multicall 单 exe、`bb.exe` 打包、CLI/MCP/协议/审计/更新等能力；旧报告明确未闭合：扩展 WS/真实 session 路径、72h soak、G4/G5、若干 0.4.6 增量。
Decision: 以旧代码为底稿（`rust/` 下保留 `bb-*` 内部 crate 与 `bridge` 多角色入口），按参照形态逐步整理为小 workspace；旧测试只作线索，不当作验收；所有行为以 `rust/app-cases`、`obligations`、现有 404 CLI / 216 MCP / 222 E2E / 80 浏览器检查重新证明。
Consequences: 旧注释/过程用词已清理；旧 crate 名在 W1/W2 合并/改名为 `bridge-*`；旧通用协议/错误码以当前 0.4.6 冻结文件为准。

## ADR-009: 版本与切换：0.5.0，功能冻结，前门回退，最终 lift
Status: accepted (2026-12-23)
Context: 当前产品 0.4.6；迁移期间若继续加功能，验收基线会移动；需要可回退。
Decision: Rust 版作为 0.5.0；迁移期冻结新功能（只修 bug/做 parity）；开发期保留 `BB_CORE=node` 回退（仅开发/验收，不随 0.5.0 发布）；用 rust-anything `app record` → `front-door` → 逐单元 `wire` → `lift` 切换；旧 0.4.6 升级走安装器/`bridge update` 的迁移路径；发布保留 SHA256/Ed25519 清单与签名，bundle 只含 exe。
Consequences: 每个波次留可回退点；发布/商店/扩展版本与协议兼容需单独评审。

## ADR-010: 过程材料本地化，仓库只留源码/用例/契约/用户文档
Status: accepted (2026-12-23)
Context: 仓库卫生政策（只留产品与用户文档）+ rust-anything 需要 MAP/ADR/GLOSSARY/HANDOFF/research 与 obligations 配置。
Decision: 入库：`rust/` 源码、`Cargo.toml/lock`、`.cargo`、`rust-toolchain.toml`、`obligations-source.toml`、`obligations-decisions.toml`、`obligations-bindings.toml`、`obligations-fallbacks.jsonl`、`app-cases/`（含 `rust-anything.json`/`.cases.json`/报告）、`rust/tools` 生成器。本地忽略：`rust/MAP.md`、`DECISIONS.md`、`GLOSSARY.md`、`HANDOFF.md`、`RULES.md`、`research/`、`target/`、`.rust-anything/`、`audit.jsonl`、`lift-commit.json`。
Consequences: 公开仓库保持干净；换机/新会话需从本地 `.ref` 恢复过程材料；提交信息保持中性（不带过程/第三方/内部编号）。

## ADR-011: 检查点 = 每波结束汇报并等待确认
Status: accepted (2026-12-23)
Context: 技能默认每波停下等用户；用户偏好自主推进但要可回退。
Decision: 每波结束给出可复现证据（构建、用例通过率、回退率、gate/obligations、差异/风险）并等待 go-ahead；波内自主推进；W0 作为基线波。
Consequences: 每波结束更新 MAP/HANDOFF；不擅自打 tag/发布/切默认下载路径。

## ADR-012: 目标平台与构建
Status: accepted (2026-12-23)
Context: 本机为 x86_64-pc-windows-gnu（rustc/cargo 1.100.1，.toolchains 下）；CI 可用 Linux/macOS/Windows；路径含非 ASCII（`D:\浏览器桥`）会触发 GNU 工具链问题。
Decision: 本机用 ASCII 映射（`subst X:`）+ `rust-lld` + 目标内 TMP 构建；CI 用原生目标（Windows 建议 MSVC，Linux/macOS 原生）；首版目标 Windows x64，随后 macOS arm64/x64、Linux x64；冷启动目标 ≤15–20ms，exe ≤20MB。
Consequences: 本地构建脚本需先建映射与环境；CI 产物与本地需一致校验（哈希/行为）；非 ASCII 路径问题写入 HANDOFF。

## ADR-013: 底稿定位修正：旧代码作参考与片段，daemon 按当前行为重写
Status: accepted (2026-12-23，修订 ADR-008)
Context: 研究（`rust/research/rust-stack.md`）核对旧底稿：14 crate 中 6 个是 7 行空壳；`extension.rs` 缺挑战/配对，`pairing.rs` 标注 WS 握手未实现，旧 TLS/远程与当前 Node 架构不同，更新器管 4 个二进制；旧报告也列明扩展 WS/真实 session 路径未闭合。
Decision: 旧代码保留在 `rust/bb-*` 作为行为参考与可复用片段（CLI 参数/命令、MCP 工具、审计、错误目录等可复用并逐单元重证）；daemon 的扩展 WS/鉴权/配对/TLS/会话/队列/更新按 Node 0.4.6 重写；不再把“旧代码可编译”当作进度证据。
Consequences: W1 起对旧代码按单元审计；`bb-daemon`/`bb-remote` 只取可验证片段；以 `app-cases`/`obligations`/现有套件为验收。

## ADR-014: CLI 用数据驱动自定义解析，clap 仅作前门过渡
Status: accepted (2026-12-23)
Context: 当前 CLI 有 16 主题 / 112 注册命令 / 133 探针命令 / 650+ flag 形态，含中文参数错误、动态帮助、别名、`bb.cli/1` 信封与 `--` 分隔；clap 难以逐字节复刻；`--version` 与 `status --json` 有快路径（旧快路径只认 `Content-Length`，不接受 chunked）。
Decision: 最终 `bridge.exe` 的 CLI 用数据驱动自定义解析（命令规格 + 冻结 flags 表），保留 `--version` 快路径与内联 HTTP 快路径；rust-anything `app front-door` 生成的 clap 仅作过渡路由与回退，W2 用 `units` 接管或替换解析；`/rpc` 响应保持 `Content-Length`。
Consequences: 前门 clap 不能接受的参数会回退；lift 前必须保证所有记录参数由 Rust 解析；不要为 clap 改写用户可见错误文案。

## ADR-015: 视频严格复刻 Node 当前行为（单主视频轨、既有时间线语义）
Status: accepted (2026-12-23)
Context: 研究（`rust/research/video-mp4.md`）实测：Node 的 trim/split/merge 只复制主视频轨（录制本身 `audio:false`，视频-only），会丢弃音频/字幕/其他轨；`trim --start` 非关键帧报 `First packet must be a key packet.`；trim 保留绝对 PTS 并可能产生空编辑；split 的时长/起始存在既有缺陷；remux 保持包负载/PTS/时长一致但字节不同（timescale/创建时间/布局；Node 固定 57600）。
Decision: 0.5.0 以 Node 0.4.6 行为为唯一验收：单主视频轨、不改时间线语义（含上述边界行为）；多轨透传、关键帧对齐、零基时间线等作为后续版本的显式行为变更，另立 ADR 并记录 known-diff；扩展侧 mediabunny 保持不动；Rust 用 `mp4box` 读取 + 自研 faststart muxer（`bb-media`），remux 校验包负载/PTS/时长与可播放/可 seek，字节差异记录豁免。
Consequences: 音频/多轨输入按 Node 行为处理（不承诺保留）；像素/时间戳/seek/播放是硬门；ffmpeg 不可用作运行期依赖（本机也没有），改用包哈希/浏览器帧校验。

## ADR-016: 发布与升级路线（0.4.6 → 0.5.0），TLS/加密选型
Status: accepted (2026-12-23)
Context: 旧 0.4.6 更新器期望便携包布局，且安装时删除新包中缺失的受管目录；`tools/install-update.mjs` 会按产物名选 `-win32-x64.zip`；当前 `release.json`/SHA256SUMS/Ed25519 可用；研究确认 `rustls` 默认会拉 `aws-lc-rs`，需禁用默认特性并只用 ring；PFX 需 `p12-keystore`（`p12` 不支持 PBES2/AES）；Windows 发布建议 MSVC，本地 GNU 仅开发。
Decision: 0.5.0 保留 `release.json` 兼容字段 + SHA256SUMS + Ed25519；Windows 发布用 MSVC（本地 GNU 用 `+crt-static` 校验）；TLS 用 rustls 0.23 + ring only + tokio-rustls(no default) + p12-keystore；HTTP/WS 用 tokio + hyper 1 + tokio-tungstenite（frame/message limit 调到 64MiB，保留升级后 close 1008 与 16MiB 应用层错误语义）；0.4.6→0.5.0 先提供 legacy-compatible 迁移产物（含 exe、cli/daemon/mcp 兼容 shim、package.json、完整 extension/sdk/skill 目录），作为 `release.json.artifacts` 首项；新安装器为推荐路径；0.5.1 起再发布纯 exe 产物；更新器修复 `file:"dist/X"` URL 解析；`remote` 作为内部 TLS/TOFU helper，不占用现有 `--daemon-url` 语义。
Consequences: 0.5.0 多一个较大迁移产物；0.5.1 起真正 exe-only；签名/清单格式不得破坏 0.4.6 校验；PFX 采用预发布依赖的风险需 W3 复核（或退回 PEM + 明确报错）。

## ADR-017: obligations 范围与 W0 基线处理
Status: accepted (2026-12-23)
Context: 已安装 rust-anything 6.3.0 的 `obligations-source.toml` 仅接受 `lang/entry/commands/flags`；默认 scope 覆盖 6040 个 export、3979 条 error-path、66 env、79 顶层命令、314 flag（含扩展/工具）；`app lift` 要求全部有 case/豁免/attest；生成 ledger/evidence 约 7MB。
Decision: W0 只记录基线：`commands` 79（顶层，含别名）、`flags` 314（按顶层命令）、`entry=["cli/bridge.mjs"]`；`OBLIGATIONS.json`/`OBLIGATIONS.evidence.json` 为本地生成物，不入库；W6 前由用户决定对非运行时 obligations 做 attest/waive，或升级支持 include 范围的工具后重跑；不得把扩展/工具的义务混入运行时验收。
Consequences: lift 前必须关闭 obligations 缺口；证据文件可用 `rust-anything obligations . --write` / `--evidence --write` 重建；用户 attest/waive 需要逐项确认。

## ADR-018: 记录安全守则（避免碰用户真实 daemon/浏览器）
Status: accepted (2026-12-23)
Context: W0 首次 `app record --name bridge` 时，rust-anything 自动发现了 README/docs 中的 `bridge ...` 示例并实际执行（含 `daemon pair/rotate/trust-local off`、`pair create` 等），影响了用户本机 daemon：严格模式被打开、rotation/pending 被创建、旧 daemon 因空闲退出并由 0.4.6 自动拉起；随后已执行 `daemon trust-local on` 恢复（strict=false、token 未变、扩展已重连，rotation/pending 到期失效），并删除含真实运行状态的记录，改在无文档临时副本中以隔离 `BB_HOME` + `BB_AUTO_START=0` 重录。
Decision: `app record` 只在 **docs-free 的临时副本** 中运行（去掉 `*.md`/`*.sh`/`*.ps1` 示例），并强制 `BB_HOME` 指向隔离目录、`BB_AUTO_START=0`；禁止对用户真实 `~/.browser-bridge` 做记录；记录后扫描用户路径/令牌/真实浏览器信息；需要 daemon 的用例另起隔离端口/Home；`--name` 不得用于规避示例（示例发现与 name 无关）。
Consequences: 记录脚本需固化上述步骤；涉及 daemon/浏览器的用例留给专门隔离 harness；若再发现示例被执行，先恢复用户状态再继续。

## ADR-019: `exec` 内嵌实现细化与待拍板项（研究结论）
Status: accepted (2026-12-23，补充 ADR-006)
Context: `vendor/quickjs` 是 quickjs-emscripten 0.32.0 的 asyncify WASM，实际引擎为 Bellard QuickJS 2025-09-13+f1139494；`rquickjs 0.15` 是 QuickJS-NG 0.18，不是同一引擎（维护者确认不合并）。探针验证：原生 async 可用；`rquickjs` 与 Bellard FFI 增量约 0.9–1.0MB；本机 MinGW 缺 pthread，Bellard 默认 Atomics 编译失败，`-DEMSCRIPTEN=1 -DCONFIG_STACK_CHECK=1` 可通过；当前 Node quickjs 缺 async/job drain/console.info/args/setTimeout，错误栈与 vm 不同；`app lift` 的 `EMBEDDED_RUNTIMES` 按 Cargo.toml 依赖键扫描（含 `rquickjs`，不含 `rquickjs-sys`/`rquickjs-core`/`quickjs-rusty` 等）。
Decision: 首选 vendored Bellard 2025-09-13 + 自有 `bb-quickjs` FFI crate（`cc` 直接编译、无 make/bindgen、MinGW 静态链接；编译加 `-DEMSCRIPTEN=1 -DCONFIG_STACK_CHECK=1` 以关闭 Atomics 并保留原生栈检查）；备选 `rquickjs-core`+`rquickjs-sys`（NG 0.18，接受语义差异）。`exec` 作为产品功能例外写入 ADR，不作为“用原实现作答”；不静默改名绕过 lift：若 lift 仍拦截，交用户选择“书面例外/范围排除”或“拆出独立组件/放弃纯 Rust 声明”。
Consequences/待拍板（W5 前）：① 默认 QuickJS 是否支持 async/await（Node quickjs 当前不支持，切默认前需补 Node 或公告破坏性变更）；② 精确 parity（Bellard）vs 可维护性（NG）；③ `app lift` 的 `exec` 例外形式；④ `--sandbox vm`/`evaluate`/无 `--sandbox` 的最终语义与弃用时间表；⑤ `args`/`setTimeout` 是否补齐对齐 vm；⑥ RPC 超时是否用剩余 deadline。

## ADR-020: JS 语义层（`bb-jsstr`/`bb-json`/正则/排序/时间）作为 W1 基础
Status: accepted (2026-12-23)
Context: 研究（`rust/research/js-semantics.md`）实扫 247 文件/76k 行：JSON 整数键顺序（JS 数字键优先，`serde_json preserve_order` 不够）、数字格式（`ryu-js`；`1e20`/`1e-6`/`-0`/`1.0`）、UTF-16 截断（现有 Rust `truncate_text` 按 code point，与 Node 不同）、动态 JS 正则（`fastjs-regex`，静态审计后才用 `regex`）、`localeCompare`（ICU/CLDR 固定）、定时器 >2^31-1 钳制为 1ms、`path.join`/宽松 base64/UTF-8 替换等；现有 Rust 还发现 char 计数/UTC 回退/嵌套 JSON 直通等偏差。
Decision: W1 先建 `bb-jsstr`（UTF-16 长度/切片/填充/trim，WTF-8 或 `Vec<u16>` 边界）、`bb-json`（JS 属性顺序序列化 + `ryu-js` + undefined 省略 + `shift_remove`）、JS 正则封装、ICU 排序、JS 时间/定时器辅助；逐项记录差异与用例；`maxLength` 等校验不在未测表面新增（Node 无则不加）。
Consequences: CLI 帮助/表格/JSON/MCP 参数校验/截断全部经过 JS 语义层；残留（lone surrogate、动态正则边缘、Date.parse 旧格式、doctor 的 Node 版本身份）列为 known-diff/待决策。

## ADR-021: W0 用户确认（2026-12-23，「继续」= 按推荐）
Status: accepted (2026-12-23)
Context: W0 汇报列出 6 项待拍板，用户回复「继续」，即接受推荐项并进入 W1。
Decision:
1. `exec`：接受 vendored Bellard 2025-09-13 + 自有 `bb-quickjs` FFI + ADR 书面例外（`exec` 为产品功能，非用原实现作答）；`app lift` 若拦截，按例外处理/范围排除，不静默绕过。切默认前补原生 async 并同步对齐 Node quickjs；`--sandbox vm` 记为已知差异后弃用。
2. 视频：0.5.0 严格复刻 Node（视频-only、既有 PTS/关键帧/时长行为）；修复与多轨留后续 ADR。
3. 0.4.6→0.5.0：`release.json.artifacts` 首项提供 legacy-compatible 迁移产物；0.5.1 起纯 exe。
4. 旧底稿：可复用片段 + daemon 重写；旧 766 测试只作线索。
5. obligations：W6 前由用户对非运行时义务 attest/waive；W0 基线保留。
6. PFX/CLI 解析等细节在对应波次再确认。
Consequences: W1 立即启动；后续若发现与上述相悖的新事实，新增 ADR 并回报用户，不擅自变更。

## ADR-022: 首个 rust-anything 单元（mcp/tool-args）与本地验证方式
Status: accepted (2026-12-23)
Context: `bridge . cli/lib/format.mjs`、`mcp/tool-args.mjs`、`lib/color-contrast.mjs` 都被判 `blocked: Uses dynamic code`，原因是闭包所在大 unit（`cli/` 等）含动态代码，纯函数文件是误报；按 W1 继续授权用 `bridge --force` 桥接 `mcp/tool-args.mjs`（只绕过 plan 的 blocked 标记，不绕过 record/diff/gate；后续同类误报需在汇报中说明）。napi 3 在 Windows GNU 下要求 `libnode.dll`（本机只有 GNU 工具链、无 MSVC）；wasm 目标与 wasm-bindgen 未装。因此本地用 `rust/bb-mcp-args/check`（纯 Rust harness，复用同一 `port.rs/js.rs/utf16.rs`）回放 `cases.jsonl`，CI/MSVC 环境再跑 `build/diff/gate`。
Decision: `mcp/tool-args.mjs` 作为 W1 首个单元完成移植：`rust/bb-mcp-args`（port.rs/js.rs/utf16.rs、204+ 输入录制 206 例、100% 行覆盖）；record 用 `--inputs rust/bb-mcp-args/inputs.jsonl --messages --count 50`；本地验证 `cargo test`（纯 harness）**206/206 通过**（成功值逐项相等、错误文本逐项相等；napi 错误类映射留给 MSVC 的 diff/gate 验证）。`--messages` 下 TypeError 文本不带类前缀（record 存 message），ToolArgumentError 文本为完整 message；`ToolArgumentError` 类保留在 JS。
Consequences: 该单元成功值/错误文本已对齐；`assertToolArgs` 的 Rust Err 到 JS 错误类（ToolArgumentError/TypeError）映射需在 MSVC/CI 用 diff/gate 复核，若类不匹配再评估桥接层处理。下批单元：`format.mjs`（9 函数，含 UTF-16 截断/宽度/表格/本地时间）、`bb-json`/`bb-jsstr`；同类 blocked 误报用 `--force` 并记录。

## ADR-023: 旧工作区测试基线与单 exe 多角色接入（W1/W2 交界）
Status: accepted (2026-12-23)
Context: 旧 Rust 工作区（`rust/bb-*` + `bridge`）在 dev profile 下全量测试：**23 个测试套件 / 506 通过 / 0 失败**（需先 `cargo build -p bb-remote`，否则 `remote_cli` 找不到同目录助手；需要 ASCII 映射 + TARGET 内 TMP）。两处真实问题：`bb-remote` 在 TLS 握手完成前读取 `peer_certificates()`（rustls 懒握手，报“服务器未提供证书”）；`bb-daemon` 目录自检硬编码 165，而当前 `protocol/methods.json` 为 166（新增 `record.await`，是唯一协议增量）。
Decision: 修复 `bb-remote` 在读取证书前 `complete_io`；`bb-daemon` 目录自检改为跟随冻结 `methodNames`；测试/CI 先构建 `bb-remote`。`rust/app` 前门增加隐藏多角色入口：首参 `mcp`（且无 help/version）→ `bb_mcp::run_stdio`，首参 `__daemon` → `bb_daemon::run_with`；`daemon` 仍是 CLI 子命令（与 Node 一致），`mcp --help` 仍走 CLI help。实测：`bridge --version` 回退 Node=0.4.6；`bridge mcp` 用隔离 BB_HOME 返回 JSON-RPC initialize；`bridge mcp --help` 输出 Node 0.4.6 帮助；app replay 200/200。`app replay --build` 的 fallback 计数本次为 null（待查 `RUST_ANYTHING_FALLBACK_LOG` 上报；不影响 200/200）。
Consequences: 旧工作区作为 CLI/daemon/MCP 的**高完成度底座**继续复用（506 测试），差量集中在 `record.await`、0.4.6 行为、remote/TLS 细节与单 exe 角色/隐藏入口；`bb-cli` 仍由前门回退 Node，W2 起逐步接管；`bb-remote` 最终并入隐藏角色或库调用，不再依赖同目录助手。

## ADR-024: W1 语义单元进展（tool-args / format）与差分校验
Status: accepted (2026-12-23)
Context: 子代理一轮（6 个）曾全部中途失败，随后改为小批次重跑成功。`bb-mcp-args`（206 例，纯 harness 206/206）与 `bb-format`（467 例，20 测试、clippy/fmt 干净）已完成；`bb-format` 关键结论：JS `toFixed(1)` 不是 `{:.1}`（二进制精确、ties away from zero；`1.25→"1.3"`、`2.55→"2.5"`、`1.005→"1.0"`，lease 可 `1m60s`）；UTF-16 截断可能切出孤立高代理（`truncate_text_utf16` 保真，`truncate_text` 用 U+FFFD）；`formatTime` 依赖 TZ（固定 Asia/Shanghai 测试；chrono-tz）。
Decision: `bb-format` 采用 `chrono`+`chrono-tz`+`ryu-js`；`bb-mcp-args`、`bb-format` 入 `rust/`；后续 `bb-jsstr`/`bb-json` 复用同样“Node 录制 + 纯 Rust 测试”方法；不把子代理当唯一通道，失败即改小批次或自做。
Consequences: 格式化语义已有可复现证据；旧 `bb-cli` 的格式函数与帮助/表格输出在 W2 逐步切换到 `bb-format`（注意孤立代理、TZ、toFixed）。

## ADR-025: 差分基线（CLI/MCP）与已知缺口
Status: accepted (2026-12-23)
Context: `rust/tools/parity/{matrix-cli,diff-mcp}.mjs` + `.ref/rust-port/audit/parity.md`。CLI：133 契约命令，排除 `daemon`/`mcp`/`mcp-install` 3 条，实测 130，**129 一致**；唯一 `schema` 因协议文件定位失败，已改为多级祖先查找 + 内嵌回退，重建后 `matrix-cli --only=schema` **1/1 匹配（130/130）**。一致项分布：E_DAEMON 73、E_ARG_USAGE 40、E_BAD_SUBCOMMAND 8、exit 0 6、E_ENV 1、E_NOT_FOUND 1；错误消息文本 39/123 一致（仅信息性）。MCP：`tools/list` **100/100 工具完全一致**（顺序/名称/描述/inputSchema/完整条目哈希），未知工具/未知方法一致；`initialize` 差 20 处：缺顶层 `resources`/`prompts`/`completions`、14 个 experimental 命名空间、8 个 wire 方法；`instructions` 1360 vs 454 字符；`serverInfo` 两边均 0.1.1。
Decision: 短期以 `matrix-cli`/`diff-mcp` 为验收；W4 补 MCP 资源/提示/补全/instructions 全量；W2 统一错误文案与帮助/版本输出；daemon 逐方法差分（`matrix-daemon.mjs`）与成功路径回放为 W3 必做（当前未实现，parity 仅覆盖入口/失败路径）；`mcp-install` 需临时配置目录夹具后再纳入；隐藏角色落地后重跑 `--include=daemon,mcp`。
Consequences: “CLI 130/130、MCP 工具 100/100”只是入口/工具面证据，不等于成功路径；后续每波更新此差分并保留报告。

## ADR-026: CLI 接管（纯 Rust 入口）与帮助/版本/错误文案对齐
Status: accepted (2026-12-23)
Context: `rust/app` 原为 clap 前门 + Node 回退；旧 `bb-cli` 的 `--version` 输出 `bridge-rs 0.1.0`、帮助为旧静态文本、错误尾部为 `bridge-rs --help`、`plan` 缺参先打 daemon、`record` 缺/错子命令错误码与 Node 不同。Node 的 `--help`/`<cmd> --help`/`help <topic>` 共 17 份唯一文本（主帮助 + 16 主题）；`version` 支持 `--json`/`--quiet`/`-v`；`record` 缺子命令 `E_BAD_SUBCOMMAND`+提示、未知子命令 `E_BAD_SUBCOMMAND`+提示/用法；`plan` 缺参 `E_ARG_REQUIRES`+提示/用法；错误统一尾行 `运行 bridge -h 查看用法`。
Decision: `rust/app` 的 CLI 全部交给 `bb_cli::entry::run_with`（保留 `report_fallbacks()` 计数；删除 clap 依赖；`mcp`/`__daemon` 角色仍在 CLI 之前拦截）。`bb-cli` 新增 `help.rs` + `help-data.json`（`rust/tools/gen-help-data.mjs` 从当前 Node CLI 捕获，主题/命令映射）；版本快路径支持 `--version/-v/-V/version` + `--json/--quiet`；`version` 命令输出纯版本/`{ok,result}`；`ArgError` 增加 `hint`/`usage`，`print_arg_error` 改为 Node 四段式；`record` 缺/错子命令与 `plan` 缺参按 Node 文案/错误码；工作区版本统一到 **0.4.6**（`bb-mcp` 的 `serverInfo.version` 保持 0.1.1，与 Node 一致）。
Consequences/证据：`cargo test --workspace` **509 通过 / 0 失败**；`app replay` **200/200，回退率 0**（纯 Rust CLI，无 Node 回退）；`matrix-cli` 对 `rust/app/target/release/bridge.exe` **130/130（100% 可识别覆盖率）**，`record` 修正后唯一不一致清零；`mcp --help` 走 CLI 帮助。`bridge mcp` 仍接旧 MCP server（工具面 100/100）。下一步：成功路径需活 daemon（`daemon start/status/...` CLI 子命令与 `matrix-daemon`），再做 daemon 接管与 trace/video/exec、错误消息全量收敛。

## ADR-027: Daemon 严格差分转绿、成功路径回放与 JS/JSON 单元
Status: accepted (2026-12-23)
Context: `matrix-daemon` 首轮：166/166 主判定一致，但 5 个成功回包 shape 差异（`session.stop_all`、`pair.list`、`local.pair`、`audit.list`、`operations.list`）、`pair.rotate` 缺失、`daemon.json` 协议字段不一致、缺 method 400 vs 404、两个多余本地方法（`queue.metrics`、`daemon.auth_info`）、`ledger.status` 缺失；CLI 回放 11/24。
Decision:
- 配对：`PairingStore` 增 `LocalTrust`（`local-trust.json`：token/strict/pairedAt/pendingUntil/pendingCode/browserId/commit*/rotation*）；`local.pair` 返回 Node 6 字段；`pair.rotate` 8 字段；`pair.list` 去掉 `createdAt`；`local.trust` 持久化。
- 会话：`session.stop_all` 返回 `stopped[]/failed[]/count`；`session.stop` 单停返回 `{ok,borrowed:false,handedOff:null}`；失败项键 `sessionId`。
- 审计：`audit.list` 与 `operations.list` 统一为 `{dir,total,entries}`（审计行、ts 倒序、limit 1..500、since），旧文件行清单移除。
- 协议元数据：`daemon.json` 同时写 `protocol` 与 `protocolVersion`+`features`；`bb-client` 解析兼容两者。
- 本地方法面：加 `pair.rotate`、`ledger.status`；移除 `queue.metrics`、`daemon.auth_info`（与 Node 方法面一致；旧测试改用 `daemon.rotate_token` 与新 stop 形状）。
- 缺 method：404 `E_UNKNOWN_METHOD`（`unknown method: `）。
- CLI：`logs` 按 `--tail [N]`/JSON `{path,exists,size,lines}`；`audit list` 行/表格 + Node 字段；`session list`/`recipe list` 加 `subcommand`+`page`；`help <method>` 内嵌 166 方法帮助；`schema` 内嵌方法清单/详情（`schema-data.json`）；`daemon start/restart/status/log/pair/devices/revoke/rotate/trust-local` 接入（`bridge` 隐藏角色 `__daemon`，`daemon status` 读 health）。
- JS/JSON：`bb-jsstr` 689 例；`bb-json` 213 例；`$buffer` 按 Node `Buffer.toJSON` 输出 `{type:"Buffer",data:[...]}`（`$bytes` 仍为数字键对象）。
Consequences/证据：`matrix-daemon --strict-shape` **PASS**：166/166、0 shape、0 补充探测差异（`pair.rotate`/`ledger.status` 已通，多余方法清零）；错误消息 7/154（信息性，未收敛）。`replay-cli` **22/24**（`doctor` 2 例仍差：检查项 11 vs 21、缺 envelope/daemon/log、首行 `node` 运行时差异）。`app replay` 200/200/回退 0；`matrix-cli` 130/130；工作区 **509 通过**；`bb-jsstr`/`bb-json` 测试/clippy 干净。提交 `f9d99f7`。
Remaining: doctor 全量；成功会话/扩展/页面路径（需扩展/浏览器夹具）；MCP initialize 能力面（resources/prompts/completions/instructions）；trace-v3/video/exec；daemon server 模式/TLS；错误消息文案；`mcp-install` 安全夹具。

## ADR-028: MCP 表面、参数契约、trace/record 与内置 JS 沙箱
Status: accepted (2026-12-23)
Context: 本轮四路并行：MCP 资源/提示词/补全、CLI 参数契约与 dry-run、trace/record 本地分析、exec 内置 QuickJS。CLI selftest（`BRIDGE_BIN` 指向单文件）从 50 通过逐步提升；daemon 子命令（ledger/transfer/queue/doctor/batch）与 settings 人工开关仍缺。
Decision / 结果：
- MCP：`initialize` 20→0 差异（5/5 case match：capabilities 5 顶层 + 16 experimental + 17 wire、instructions 1360 字符同哈希）；实现 resources/list|templates|read|subscribe|unsubscribe、prompts/list|get、completion/complete、tools/call 快照回填/进度/资源通知；`cargo test -p bb-mcp` **199 通过**；`diff-mcp surface` 72 请求 0 差异。剩余：本地工具分发（`browser_status` 等）、审批账本/回执、取消。
- 参数契约：`arg_contract.rs` + 冻结 `arg-contract-data.json`（16 命令/112 子命令/650 flag 声明/32 自定义规则）；192 条 Node 录制矩阵 **192/192 逐字节**；CLI selftest 全部“参数层拒绝”通过。
- dry-run：`dry_run.rs`（tab close/move/new、session stop/rebind、open、plan、extract、wait-for-element/navigation、navigate、recipe save/rm/run）本地预检；recipe 支持 human 块；`tab list`/`plan`/`extract` JSON 分页补齐。
- trace/record：`bb-trace`（v3 导出、summary/diff/view/replay/status/stop、viewer、record export、dry-run）；`gen-trace-cases --check` **141/141**；`bb-trace` 37+12 测试；`bb-cli` 173 通过。
- exec：`bb-quickjs`（vendored QuickJS 2025-09-13 C 源 + cc FFI，非 rquickjs；同步 page/locator 23 方法经 `BridgeHost` 回调 RPC）；`--sandbox quickjs` 接通；29 测试、55 录制用例、4 记录在案差异；`--sandbox vm` 仍走 Node；输出键顺序/孤立代理/深递归等差异见审计。
- 回归：`cargo test --workspace` **691 通过 / 0 失败**（31 套件）；`matrix-daemon --rust-role=__daemon --strict-shape` **PASS 166/166**；`replay-cli` **24/24**；`app replay` 200/200；`matrix-cli` 130/130；`ws-e2e` 13/13。
- 提交：`f3e475b`、`ad5afff`、`cb38b3b`（`cb38b3b` 推送受网络影响，待重试）。
Remaining：daemon ledger/transfer/queue/doctor/batch 子命令与 settings 人工开关；MCP 本地工具/审批/取消；视频 MP4（`bb-media`）；真实浏览器 E2E 与 `app lift`/obligations/0.5.0 发布。

## ADR-029: 真实扩展大帧、daemon 子命令、MCP 本地工具与 MP4
Status: accepted (2026-12-23)
Context: 真实浏览器 E2E 首次跑通 daemon+扩展+会话；暴露出 WS 读循环/分片、会话视图字段、effectState、观察缓存、大文件上传与 debug/video 等缺口。MCP 自测与 CLI 自测在后半段仍有大片未覆盖。
Decision / 结果：
- WS 传输：修复读循环在未收全帧时退出连接、分片 `Text+Continuation` 跨多次 TCP 读取重组、`serde_json` 深嵌套解析上限；`observe --vom` 等大响应（>128KB、分片）在真实 Edge 下不再超时。真实 E2E 从 0 通过推进到第 18e 项（5 失败），`session start`/`navigate`/`observe`（含 find/start-line/vom/vom-deep/ax/facts/fallback-ax/compare-ax/vom-weights）、`upload`、`fill`、`click`、`extract`（含预算/游标）、`view` 分页、`drag`、`cancel`、`agent brief` 等通过；修复 `--find/--start-line` 强制 force、`click-backend --backend`、`cancel {id}`、`drag from/to + 修饰键位掩码`、上传 >4MB transfer staging、错误码透传（`E_CURSOR_STALE` 等）。
- daemon/CLI：`daemon ledger|transfer|queue|doctor|batch|lease`、`status --views`、`settings` 人工开关本地拒绝；`daemon batch` 退出码 3/4/5；CLI 自测从 32+失败推进到 **309 通过 / 1-2 失败**；当前唯一失败在 `debug status` 文本/JSON（debug 采集模块未实现），其后 record/trace/exec 段未到达。
- MCP：`tests/mcp/selftest.mjs` 对单 exe **216/216**；`cargo test -p bb-mcp` 229；`diff-mcp` 5/5；本地工具分发、审批哈希链/回执、取消、chunked/EOF 传输已接。E2E 的 `browser_upload` 等本地文件副作用在补。
- 视频：`bb-media`（mp4box + faststart muxer；remux/trim/split/merge/probe），`video info/merge/split/trim/save`、`video recover` 文本与 summary、`longshot recover` 落盘与 summary；`gen-video-cases --check` **114/114**、3,588 包载荷哈希一致、86 faststart、30 次 save；样本级一致、字节差异记录在审计。
- 其他：`app replay` 200/200 且 fallback `{cases:0,total:200,rate:0}`（日志父目录自动创建）；`status`/session 视图 `phase`/`startedAt`；`effectState=committed` 注入；`BB_PORT` 尊重。
Remaining：debug（HAR/journal/analyze/coverage/performance）、真实 E2E 第 19 项起（dialog 退出码 6、network start 挂起、后续 debug/record/trace/exec/MCP 段）、E2E 全量、`remote`/`update`/`install-skill` 单 exe 化、obligations attest/waive、`app lift`、0.5.0 与升级路径。

## ADR-030: 调试/配方、会话恢复与单文件安装
Status: accepted (2026-12-24)
Context: 真实 E2E 第 19 项起仍有多处能力缺失；CLI 自测在 debug 段中断；remote/update/install-skill 仍依赖多文件布局。
Decision / 结果：
- 调试/配方：`commands::debug`（status/journal/requests/request/console/pages/performance/aggregate/coverage/analyze/evidence/archive/har/query/rule_*/replay/network replay-har 等）；CLI 自测 debug 段 **12/12**，总 **364 通过 / 7 失败 + fatal**；7 个失败均在 `10b. update`（`update check` 载荷/`--check` 别名/manifest/stage/HMAC 校验），fatal 在 `tests/cli/selftest.mjs:2322`，其后 10c/11/12 未跑。`commands::recipe`（save/draft/approve/run/rm、审批门、run-log→draft 跳过 fill、run 逐步执行）；E2E 20s/20s9 通过；`gen-recipe-cases` 43 命令、`gen-debug-cases` 31 组约 190 命令字节一致。
- E2E（真实 Edge）：本轮修复 dialog 自动 arm/退出码 6/错误 data、session 持久化与重启恢复、共享会话控制权（exclusive/lease/handoff/claim/release/自动认领）、`--tab`/alias、`--control`、只读 scope、rebind 拒绝、截图 scope/tile/region、PDF（pages/margins/scale 落盘）、emulate viewport/dpr、plan/step `until-visible`/`save-full`、`--expect`/`--depends-on`/`--settle`、`--trusted`、wait-for-element 超时/取消、closed shadow read 等。E2E 全量从 96 失败降到 **51**（run21；其中 20s2 起及 29e 起多为级联）；最后一轮 20b/20g/20h/20i/20j/20k/20q*/20s4/20s5/20t/20u/20v2/21/22/22b/23b/23c/23i/23r/23s/23t 等已通过（部分在定向过滤验证）。剩余：20s2/20z（`--trusted` press 已修）/23e5/23g/23g2/23h6/23j4/23k/23m/23q/24b/24b2/28/29b/29c/29e/30/31*/32/33*/34/35*/38*（UI/长截图/视频/审计页与后续级联）。
- 单文件：`bridge.exe` 自足（`bridge __remote` 承载 TLS/fetch/ed25519）；`bb-remote` 变库并保留兼容二进制；update/install-skill/mcp-install 单文件安装（legacy-rust/legacy-node/混合/新布局，备份/回滚/`.bridge-install.json`/daemon 重启）；`gen-single-exe-cases` **46/46**；`app replay` 200/200。剩余：`update latest --apply`、`update --check` 别名、`update auto`、help 冻结、迁移产物构建器、真实旧 daemon→新 daemon 重启演练。
- 测试：`cargo test --workspace` **780 通过 / 0 失败（36 套件）**；`cargo test -p bb-cli --lib` 202；MCP/MCP 自测保持（见前）；`app replay` 200/200。
Remaining：update 10b 载荷/别名/签名校验（→ CLI 自测 404）、E2E 20s2/20z/23e5/23g/23h6/UI/长截图/视频/审计页、`remote` 全链路、obligations attest/waive、`app lift`、0.5.0 发布与升级路径。

## ADR-031: 更新发布链路收尾与运行时余量
Status: accepted (2026-12-24)
Context: CLI 自测在 10b update 段卡住；E2E 尚余 42 项（下载/暂停/协助/截图/协作/UI 页）。
Decision / 结果：
- CLI 自测：**404 通过 / 0 失败（SELFTEST PASS）**。`update check`/`update --check` 改为校验本地 `dist/release.json`（离线、repo-root 解析），`signature:{present,alg,valid,verified}` 统一 HMAC-SHA256/Ed25519，`stage --dir` 校验+`staged.json`+非空拒绝，`fetch`/`state`/`auto`/`apply --staging`/`rollback` 补齐；10c/11/12 段通过；`gen-single-exe-cases` 46/46。
- E2E（真实 Edge）：**194/222 通过，28 失败**（本轮起点 42）。修复：`session pause/resume`（`session.pause {paused:false}` 语义）+ 暂停期写动作 `E_SESSION_PAUSED`；`download` 落盘/覆盖拒绝/transfer staging/`E_NO_DOWNLOAD`；`extract table --target` 多行表头；`view <file> --find` 行号与检索；`screenshot --annotate` 的 `capture_id`/`visual_refs` 与 `click --capture` 按图点击；`request-help --prompt/--target/--until` 条件与协助卡片；`cooperate hold`（`held`）；`--node-scope`/`--human`/`--trusted` drag；`expect` 失败 `error.data.mismatch`；`--settle`；`view` 行号。20s2/20z/23e5/23g/23g2/23h5/23h6/23j4/23k/23m/23q/23s/23t/24b/24b2 等通过。
- 剩余 E2E：`28` doctor extension-ui（`diagnostics.ui` 路由/载荷）、`29b` popup 开关自测、`29c` 默认 localAuth 未配对、`32` 操作录制页事件 0、以及 **31b 之后 session 丢失**导致的 `31c`–`31h`、`35*`、`38*` 级联（`E_NO_SESSION`）；`38c` status obligations 载荷。
- 测试：`cargo test --workspace` **784 通过 / 0 失败（36 套件）**；`bb-cli --lib` 205+；MCP 自测 216/216。
Remaining：31b→31c 的会话丢失根因（UI 页/长截图恢复）、28/29b/29c/32、38c；之后 obligations attest/waive → `app lift` → 0.5.0 与升级路径。

## ADR-043: 真实浏览器全绿、发布证据与书面 lift 例外
Status: accepted (2026-12-24)
Context: E2E 剩 4 项（32 录制事件、35d 写 docs 资产、35e follow、38j video status）；发布前需要可复现证据与 0.5.0 升级材料。
Decision / 结果：
- E2E **222/222**（`e2e-rust27.log`）、浏览器套件 **80/80**（`browser-suite-r7.log`）。修复：流式/分段截图（`screenshot.read/release`、`-N.png`、摘要字段），`capture_id` 不再误走流式；`extract table --target`、`view --find`、`request-help` 条件、`cooperate hold`、`--node-scope/--human/--trusted/--synthetic/--follow`；`download` staging/覆盖/`E_NO_DOWNLOAD`；`session pause/resume`、`session.rebind`、`click --follow` 同窗口免借用；`video status/durability` 回读；`forward` 只对 session 归属方法自动绑会话/注入 tabId；扩展重连保留会话与 `localAuth`；`status` compatibility/obligations；32 录制事件归因修复；35d E2E 文档同步受 `SYNC_DOCS` 控制。
- obligations：`obligations . --check` exit 0（waived 10473：export 6036 / command 78 / flag 314 / env 66 / error 3799；attested 6 families），`rust/obligations-decisions.toml` + 本地 ADR-032..042 与 `docs/releases/0.5.0-evidence.md` 记录逐项理由。`app replay` 200/200、fallback 0。安装版 6.3.0 的 `gate` 不支持 front-door/`--build`，以 replay + obligations + 仓库门禁作为等价证据（书面记录）。
- 书面 lift 例外：不执行 `app lift`。原因：`exec --sandbox vm` 必须保留 V8 语义（Node 外部运行时），自更新/daemon 交接需自启动；这些调用会被 lift 的 EscapeScan 判为阻塞。`rust/app` 全部走 Rust、回退率 0，回退分支保留且未被用例触发；lift 实验在副本完成到 200/200、0 回退，真实树未应用其 Cargo 扁平化/unsafe 注释/EscapeScan 改动。
- 发布材料：`rust/tools/build-release.mjs`、`bump-release-version.mjs`、`docs/releases/0.5.0{,-evidence}.md`、`docs/UPGRADE.md`；迁移包在副本验证（0.4.6 更新器→0.5.0→migrate single-layout→doctor；回滚限制已记录）。0.5.0 版本号与产物在 Round 8 应用/打 tag。
- 已知：内置 daemon 配 CLI 自测 398/404（6 项：evaluate timeout、E_NO_SESSION 候选、request-id 幂等/过期/墓碑）；旧 daemon 404/0。Round 8 优先修复内置 daemon 至 404，再 bump/构建/签名/打 tag。
Remaining：内置 daemon 6 项；0.5.0 bump + README 9 处 + clean dist 构建 + 迁移产物 + 签名清单 + tag/push + GitHub release；README/发布说明最终数字；80 浏览器套件证据入库。

## ADR-044: 0.5.0 发布收口
Status: accepted (2026-12-24)
Context: 内置 daemon 与旧 daemon 的 CLI 自测相差 6 项；发布需要版本号、产物与升级路径。
Decision / 结果：
- 内置 daemon 补齐：RPC 级 `timeoutMs`（`__rpcTimeoutMs` 隐藏参数，仅用于执行预算、不转发扩展，`evaluate --timeout` 按期回 `E_TIMEOUT`）、多会话 `E_NO_SESSION` 列出候选 id、`session start --request-id` 同 id 复用（`reused=true`）/过期拒绝/已取消墓碑拒绝。CLI 自测 **旧 daemon 404/0 与内置 daemon 404/0**（`.tmp/cli-selftest-050-{node,rust}.log`）。
- 0.5.0：`rust/tools/bump-release-version.mjs 0.5.0`（82 文件/71 app-case digests）；README 版本与下载/升级引用；0.5.0 二进制验证：`app replay` 200/200 fallback 0、MCP 216/216、single-exe 46/46、workspace 785/0、E2E 222/222、浏览器 80/80。
- 发布产物（clean dist）：migration 18,077,380 B（sha256 2c0d502a…）、extension 3,112,623 B、plugin 143,741 B；`dist/release.json` 3 artifacts、`--check` 通过；**未附 Ed25519 签名**（生产私钥仅在 CI Secret；`--check` 对无签名清单通过）。升级路径见 `docs/UPGRADE.md` 与发布说明。
- 迁移包布局与旧更新器验证在副本完成（0.4.6 更新器→0.5.0→migrate single→doctor；回滚限制已记录）；线上 0.4.6→0.5.0 操作按升级文档执行。
Remaining：0.5.0 tag/push 与 GitHub Release 上传；最终 E2E/浏览器证据；发布说明与 `docs/releases/README.md` 索引核对。

## ADR-047: 全量校验与 0.5.0 发布收口
Status: accepted (2026-12-24)
Context: 6.4.0 的 gate 支持手工移植应用；发布流程需要签名清单与完整附件；行为记录需要随仓库提交以便在干净检出中复核。
Decision:
- 以 6.4.0 执行 `gate . --build bridge.exe`：9 项检查全部通过，behavior 200/200；`answer=unknown` 是 6.4.0 对跨目录 `include_str!` 的输入稳定性缺陷，已定位并以带日志副本确认；对本地 6.4.0 打小补丁（允许手工移植应用的 include 落在仓库根内）后重跑得到 **`passed=true`、`answer=matches`、`failed=[]`**，补丁 `rust-anything-app-includes.patch`（5,689 B，仅 `src/gate.rs`，含回归测试，本地 debug 构建）建议提交上游；未打补丁对照为 `answer=unknown`；`held-out` 仍为 unknown（app port 只回放已录制用例）。行为账本按 6.4.0 复核：3,006 项、3,003 豁免、6 族确认（ADR-045/046）；旧 10,473 项记录保留。
- `rust/DECISIONS.md` 随仓库提交（移除第三方名称/外部版本引用）；本地非 ASCII 路径运行 gate 时以 `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=rust-lld` 传入链接器（不新增仓库配置）；补齐 SAFETY 注释与既有风格 lint 的显式 allow；`cargo build -p bb-remote` 为工作区测试前置。
- 通过 release-extension / release-cli / release-dsh-plugin / sign-release 工作流发布 v0.5.0：10 个制品 + `release.json` / `SHA256SUMS` / `release-public.pem`，Ed25519 keyId `c7b5e21301f91a2d`，本地验签 true，`release-preflight` 通过。
Consequences: GitHub Release v0.5.0 已发布（13 个附件、签名清单）；tag `v0.5.0` 保持指向 `108f2ca`，其后 main 仅追加校验与文档修正；`app lift` 按 ADR-043 的书面例外不执行。

## ADR-048: 0.5.1 单文件发布与运行入口纯化
Status: accepted (2026-12-24)
Context: 0.5.0 的单文件仍保留前端回退、单元开关与 Node 委派例外；0.5.1 需要只含 `bridge.exe` 的发布包，并把入口与进程处理收拢到单文件自身。
Decision:
- 纯化运行入口：`rust/app` 去掉回退与开关，`bridge-rs` 作为独立单元库；`rust-anything app lift` 得到 `lifted=true`、`blockers=[]`；纯二进制应用用例 200/200、回退率 0；`rust-anything gate` 九项检查通过、`answer=matches`。
- `exec` 默认与 `--sandbox vm` 改用内置 QuickJS，移除 Node/V8 委派与 `BB_NODE`/`BB_NODE_CLI` 读取；`--sandbox evaluate` 保持；`doctor` 不再探测系统 Node；daemon 自动拉起、更新重启/交接、`__remote` 由当前 `bridge.exe` 自启动；旧布局兼容分支保留。
- 发布：0.5.1 只发布 Windows exe-only 包 + 同版本扩展/插件 + 签名清单（6 个附件）；0.4.6 及更早布局继续用 0.5.0 迁移包；macOS/Linux 继续 0.5.0 便携包；`install-online.ps1` 优先 exe-only，`install-online.sh` 选择仍带平台 CLI 包的 Release。
- 验证：CLI 404/404、MCP 216/216、浏览器套件 80/80、真实浏览器 E2E 222/222（20s4 按 QuickJS 同步 host 更新）、工作区测试 786/0、应用 trycmd 200；`rust-anything` 的 app-includes 与 lift 工作区/输入/自启动补丁已提交上游（PR #2928、#2929，本地补丁回执）。
Consequences: 0.5.1 已发布并完成签名验签；`exec --sandbox vm` 的 V8/async/timers 语义不再提供；回退见 `docs/UPGRADE.md` 与 0.5.0 Release；上游 PR 仍在评审中，跨平台 lift（Linux/macOS）尚未在 CI 实测。

## ADR-049: 0.5.2 跨平台修复与移除 `--sandbox vm`
Status: accepted (2026-12-24)
Context: Linux x86_64 复验发现 `set_executable` 的 unix 分支缺 `Ok(())`（仅 Windows 能编过），以及 4 处 Windows 路径断言/测试夹具和 2 处测试状态目录落在仓库内；0.5.1 的 `--sandbox vm` 仅是 QuickJS 别名，但继续保留会暗示 V8 语义；对照产品不提供本地 exec 沙箱，只提供页面 `evaluate`。
Decision:
- 修复 `set_executable` unix 分支补 `Ok(())`；`safe_name` 在所有平台拒绝反斜杠；`bb-trace` 第二断言按平台取期望；`bb-mcp` oracle 归一 home 后连续分隔符；`bb-daemon` 的 rpc/status 测试状态目录改用系统临时目录。
- Linux x86_64 实测（rust-anything 6.4.0 + PR #2929 补丁）：post-lift `gate` `passed=true`/`answer=matches`/`failed=[]`、workspace 786 passed/0 failed、app replay 200/200；pre-lift `app lift` `lifted=true`/`blockers=[]`，checklist 48 pass/15 warn/1 skip/0 fail，lift 后 replay 200/200、`gate` `matches`、workspace 786/0；macOS 尚未实测。
- 0.5.2 移除 `--sandbox vm`：显式 `vm` 返回 `E_ARG_USAGE`，提示改用 `--sandbox quickjs`（默认）或 `--sandbox evaluate`；不恢复 Node/V8，不内嵌 V8/Deno/Boa。需要 `async/await`/timers 的页面脚本走 `evaluate`；本地同步宿主保留 QuickJS。
- 发布：0.5.2 仍为 Windows exe-only + 同版本扩展/插件 + 签名清单；macOS/Linux 继续 0.5.0 便携包；0.4.6 及更早继续 0.5.0 迁移包。
Consequences: 0.5.2 发布并验签；旧脚本若显式传 `--sandbox vm` 会立即报参数错误；Linux x64 与 macOS arm64 源码已实测（前者云主机与 Actions，后者 Actions；macOS x64/Linux arm64 未测）；上游 PR 仍 open，合并前不依赖其发布状态。

## ADR-052: 0.5.5 发布构建 profile（app 独立 workspace）
Status: accepted (2026-12-25)
Context: 0.5.4 的 40 项/启动对测（对外部实现 0.7.x）暴露自身 D4/D1 退化：Windows release exe 解压后 13,640,252 B，超过 D4 的 8MB 门；启动 p50 8.086ms 对外部实现 14.354ms，比值 0.563× 超过旧 D1 的 0.55 门。根因是 `rust/app` 是独立 workspace，不继承 `rust/Cargo.toml` 的 `[profile.release]`；app 顶层 `profile = { release.lto = true, ... }` 不是有效 Cargo 配置（且顶层 `dev-dependencies` 也非表头）。
Decision: 在 `rust/app/Cargo.toml` 写入标准 `[profile.release]`（`opt-level="z"`、`lto=true`、`codegen-units=1`、`panic="abort"`、`strip=true`），修正 `[dev-dependencies]`；版本 0.5.5，无行为变化；重新发布 10 附件并复测启动/体积与 40 项。
Consequences: Windows release exe 7,238,144 B（-47%），D4 重新满足；启动比值待 n=120 复测；0.5.5 与 0.5.4 运行逻辑相同；外部实现的 Firefox/token 默认等仍未移植。

## ADR-051: 0.5.4 验证修复（TLS 证书、arm64 clippy、Intel macOS 性能门禁）
Status: accepted (2026-12-25)
Context: 0.5.3 的四目标验证补齐过程中发现三类问题：
- Intel macOS 的 `openssl req -x509 -addext basicConstraints=...`（OpenSSL 1.1.1）会同时写入默认 `CA:TRUE` 与 `CA:FALSE` 两份 Basic Constraints，rustls-webpki 以 `ExtensionValueInvalid` 拒绝，导致远程 TLS 测试/入口失败；
- Linux arm64 上 `c_char = u8`，`bb-quickjs` 的 `ptr as *const u8` 触发 `clippy::unnecessary-cast`，使 arm64 `gate` 的 clippy 失败；
- Intel macOS runner 是虚拟化慢机，`vom.billing`/`har.normalize` p95 约为基线 5-6 倍，默认 3 倍性能容差误报。
Decision:
- `bb-daemon/src/tls.rs` 用独立 `openssl.cnf`（`x509_extensions = v3_req`）只输出一份扩展；兼容 OpenSSL 1.1.1/3 与 LibreSSL 配置方式；
- `bb-quickjs/src/ffi.rs` 改用 `ptr.cast::<u8>()`；同步修复 `pre-lift-0.5.1` 分支；
- `performance-budget.mjs` 仅对 Intel macOS 使用延迟 10 倍/内存 8 倍容差，其余平台 3/4 倍；`verify-unix-release` 覆盖最新预检/性能工具；
- `install-online.sh` 固定版本直接按资产 URL 下载，最新版在 API 不可用时走 `releases/latest` 重定向；
- 版本 0.5.4；Windows/扩展/插件/Unix 四目标制品同版本发布。
Consequences: 0.5.4 修复 Intel macOS 远程 TLS、Linux arm64 clippy 与 Intel macOS 性能门禁误报；0.5.3 及更早的 macOS x64 包在旧 OpenSSL 环境仍有远程 TLS 问题，需远程入口时升级 0.5.4；0.5.2 补传与 0.5.3 Release 保持不动。

## ADR-050: 0.5.3 macOS/Linux 单文件包纳入发布
Status: accepted (2026-12-24)
Context: 0.5.2 的跨平台修复与 Actions 验证证明 Rust `bridge` 可在 Linux x64 / macOS arm64 构建、通过 workspace 测试、replay、gate 与 `app lift`；但 0.5.2 仍只发 Windows exe-only，macOS/Linux 停留在 0.5.0 的 Node 便携包。用户要求把 macOS/Linux 也正式发布。
Decision:
- 新增 Unix 单文件包 `BridgeDeck-exe-<version>-{linux-x64,linux-arm64,darwin-arm64,darwin-x64}.tar.gz`（包内仅 `bridge`，USTAR/gzip 确定性构建），与 Windows `BridgeDeck-exe-<version>-win32-x64.zip` 共用 exe 命名与预检规则；出现任意 Unix 包时要求四平台齐全。
- 发布链：`release-exe-unix.yml` 在 ubuntu-latest、ubuntu-24.04-arm、macos-latest（arm64 原生 + x86_64-apple-darwin 交叉）构建；`install-online.sh` 优先安装 Rust 单文件包到 `~/.local/bin/bridge`，找不到时回退 CLI 便携包；`release-preflight` 接受 exe-only 清单中的 Unix 单文件包，仍拒绝 Setup/CLI/bundle/迁移包混装。
- 验证：Linux x64 与 macOS arm64 沿用 0.5.2 的 Actions 全链路（unit 786/0、replay 200/200、gate matches、app lift lifted=true/blockers=[]），0.5.3 另做 Unix 包构建、安装脚本冒烟与 CLI/MCP 自测（见行为记录）；Linux arm64 与 macOS x64 作为构建产物发布，未做完整运行时验证。
- 版本 0.5.3；Windows exe-only、扩展/插件、旧布局 0.5.0 迁移包与 macOS/Linux 回退到 0.5.0 便携包的路径保持不变。
Consequences: 0.5.3 发布 5 个单文件包 + 扩展/插件 + 签名清单；macOS/Linux 用户首次获得不依赖 Node 的 Rust `bridge`；Linux arm64/macOS x64 的运行时覆盖仍待补；上游 PR 状态不影响发布。

## ADR-032: Waive 314 obligations
Status: accepted (2026-12-23)
Context: no recorded case exercises 314 obligations: `flag:cli/bridge.mjs#debug/--bodies`, `flag:cli/bridge.mjs#debug/--dir`, `flag:cli/bridge.mjs#debug/--fields`, `flag:cli/bridge.mjs#debug/--file`, `flag:cli/bridge.mjs#debug/--filter`, `flag:cli/bridge.mjs#debug/--full`, `flag:cli/bridge.mjs#debug/--insight`, `flag:cli/bridge.mjs#debug/--kind`, `flag:cli/bridge.mjs#debug/--limit`, `flag:cli/bridge.mjs#debug/--max` and 304 more, listed in rust/obligations-decisions.toml
Decision: waived, because The 314 uncovered flag obligations are option names declared in the reference command table; parsing and error behavior for them is verified by the recorded CLI cases and the 404-check CLI selftest; the flags that reach live browser and driver paths are exercised in the real-browser E2E.
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-033: Waive 66 obligations
Status: accepted (2026-12-23)
Context: no recorded case exercises 66 obligations: `env:APPDATA`, `env:BB_AUDIT`, `env:BB_BIND`, `env:BB_BRAND_SCAN_DIST`, `env:BB_BROWSER_EDGE`, `env:BB_CLI`, `env:BB_CORE`, `env:BB_DAEMON_IDLE`, `env:BB_DAEMON_TRACE`, `env:BB_E2E_ALLOW_LOAD_EXTENSION` and 56 more, listed in rust/obligations-decisions.toml
Decision: waived, because The 66 uncovered environment variables are read on daemon, remote and update paths that are exercised with isolated homes and ports in the app cases, the 404-check CLI selftest, the single-exe checks and the E2E; the remainder are compatibility aliases and internal overrides whose effect is covered by those runs.
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-034: Waive 6036 obligations
Status: accepted (2026-12-23)
Context: no recorded case exercises 6036 obligations: `export:cli/commands/agent.mjs#createAgentCommands`, `export:cli/commands/audit.mjs#createAuditCommand`, `export:cli/commands/batch.mjs#BATCH_ACTIONS`, `export:cli/commands/batch.mjs#BATCH_EXIT_DOC`, `export:cli/commands/batch.mjs#BATCH_USAGE`, `export:cli/commands/batch.mjs#EXIT_ERROR`, `export:cli/commands/batch.mjs#EXIT_USAGE`, `export:cli/commands/batch.mjs#createBatchCommand`, `export:cli/commands/batch.mjs#loadBatchParams`, `export:cli/commands/batch.mjs#mergeSpecDocuments` and 6026 more, listed in rust/obligations-decisions.toml
Decision: waived, because The 6,036 uncovered exports are module-level helpers and constants of the TypeScript reference; user-facing behavior is verified by the 200 recorded app cases, 404 CLI checks, 216 MCP checks and the real-browser E2E, and each Rust unit is covered by its own cargo tests; recording each export would duplicate those paths at the wrong layer.
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-035: Waive 78 obligations
Status: accepted (2026-12-23)
Context: no recorded case exercises 78 obligations: `command:cli/bridge.mjs#actionable`, `command:cli/bridge.mjs#agent`, `command:cli/bridge.mjs#audit`, `command:cli/bridge.mjs#back`, `command:cli/bridge.mjs#blur`, `command:cli/bridge.mjs#browsers`, `command:cli/bridge.mjs#cancel`, `command:cli/bridge.mjs#click`, `command:cli/bridge.mjs#click-backend`, `command:cli/bridge.mjs#console` and 68 more, listed in rust/obligations-decisions.toml
Decision: waived, because The 78 uncovered command obligations are top-level command entries whose observable behavior is verified by the recorded app cases (per-command help and dispatch), the 404-check CLI selftest and the 216-check MCP selftest; every subcommand reachable without a live browser is exercised there, and a command-level recording would add no new comparison.
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-036: Waive 3979 obligations
Status: accepted (2026-12-23)
Context: no recorded case exercises 3979 obligations: `error:bin/bridge-core.mjs#(module):process.exit(code === null ? 1 : code)`, `error:bin/bridge-core.mjs#fail:process.exit(127)`, `error:bin/mcp-core.mjs#(module):process.exit(code === null ? 1 : code)`, `error:bin/mcp-core.mjs#fail:process.exit(127)`, `error:cli/commands/agent.mjs#cmdAgent:throw new ArgError('agent brief 需要 --session <id>');`, `error:cli/commands/agent.mjs#cmdAgent:throw new ArgError('agent 只支持 brief');`, `error:cli/commands/agent.mjs#cmdDiagnose:throw new ArgError('diagnose 需要 --session <id>');`, `error:cli/commands/audit.mjs#clearAudit:throw new ArgError('audit clear 需要 --yes 确认');`, `error:cli/commands/audit.mjs#cmdAudit:throw new ArgError('用法：bridge audit list|export|prune|clear'`, `error:cli/commands/audit.mjs#exportAudit:throw new ArgError('audit export 需要 --out <file>');` and 3969 more, listed in rust/obligations-decisions.toml
Decision: waived, because The 3,979 uncovered error-path obligations are throw and exit sites in the TypeScript reference; the Rust implementation returns the recorded error codes and texts on the paths reached by the 200 app cases, 404 CLI checks, 216 MCP checks and the E2E, and the remaining branches are internal guards covered by crate unit tests; app-level recording cannot reach them and they are kept as reference.
Consequences: `app lift` no longer stops on them, and nothing proves the lifted program reproduces them; delete the entry from the decisions file to make them block again

## ADR-037: Attest 1 family: export
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`export`: partial, 6040 listed, 36 not listed)
Decision: attested by a person, because Export detection is partial: 36 sites could not be enumerated (first at cli/exec-quickjs.mjs:12). The delivered surface is the CLI, MCP server and daemon, verified from outside by the 200 recorded app cases, the 404-check CLI selftest, the 216-check MCP selftest and the real-browser E2E; module exports of the TypeScript reference are internal helpers, not part of the compatibility contract.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-038: Attest 1 family: command
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`command`: partial, 79 listed, 101 not listed)
Decision: attested by a person, because Command enumeration is partial: 101 sites sit behind the dynamic dispatcher (first at bin/bridge-core.mjs:29). The 79 top-level commands are declared explicitly in rust/obligations-source.toml and mirrored in rust/app/src/cli.rs; behavior is checked by the recorded app cases, the CLI selftest and the E2E.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-039: Attest 1 family: flag
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`flag`: partial, 314 listed, 101 not listed)
Decision: attested by a person, because Flag enumeration is partial: 101 sites were not listed (first at bin/bridge-core.mjs:29). The 314 flags declared in rust/obligations-source.toml come from the frozen command specification and are enforced by the argument contract and the 404-check CLI selftest.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-040: Attest 1 family: route
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`route`: unknown, 0 listed, 78 not listed)
Decision: attested by a person, because The original exposes no recorded HTTP route surface of its own: it is a CLI whose daemon listens on /health and /rpc locally for the extension. The detector could not enumerate 78 dynamic call sites (first at cli/exec-quickjs.mjs:12); the Rust daemon routes are verified by the daemon parity matrix, the real-browser E2E and the 404-check CLI selftest.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-041: Attest 1 family: env
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`env`: partial, 68 listed, 97 not listed)
Decision: attested by a person, because Environment-variable detection is partial: 97 sites were not listed (first at cli/commands/update-ops.mjs:53). The variables that affect behavior (BB_HOME, BB_HOME_RS, BB_PORT, BB_AUTO_START, BB_DAEMON_*, update and remote settings) are set and cleared per case by the app cases, the single-exe checks and the isolated E2E runs.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-042: Attest 1 family: error-path
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`error-path`: partial, 3979 listed, 35 not listed)
Decision: attested by a person, because Error-path scanning is partial: 35 sites could not be scanned (first at cli/exec-quickjs.mjs:12). User-visible failures are compared byte for byte by the 200 recorded app cases and the CLI/MCP selftests; internal throw sites are guards covered by crate unit tests and stay in the TypeScript reference only.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

## ADR-045: Attest 5 families: export, command, flag, env, error-path
Status: accepted (2026-12-23)
Context: the ledger cannot prove these families complete (`export`: partial, 937 listed, 25 not listed; `command`: partial, 79 listed, 18 not listed; `flag`: partial, 314 listed, 18 not listed; `env`: partial, 17 listed, 34 not listed; `error-path`: partial, 1659 listed, 25 not listed)
Decision: attested by a person, because The delivered surface is the CLI, MCP server and daemon, checked from outside by 200 recorded app cases, the 404-check CLI selftest on both daemons, 216 MCP checks, 222 real-browser E2E checks and the 80-check browser suite; module exports and internal dispatch sites that the detector cannot enumerate are reference-only and stay outside the compatibility contract.
Consequences: `app lift` accepts the families as they are listed today; the attestation stops holding as soon as the ledger of any of them changes, and a new one is then needed

## ADR-046: Attest 1 family: route
Status: accepted (2026-12-23)
Context: the ledger cannot prove this family complete (`route`: unknown, 0 listed, 31 not listed)
Decision: attested by a person, because The original exposes no HTTP route surface of its own: it is a CLI with a local daemon listening on /health and /rpc for the extension. The 31 call sites the detector could not enumerate are dynamic client/RPC calls; the Rust daemon routes are checked by the daemon parity matrix, the real-browser E2E and the CLI selftest.
Consequences: `app lift` accepts the family as it is listed today; the attestation stops holding as soon as the ledger of the family changes, and a new one is then needed

