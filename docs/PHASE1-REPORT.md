# Phase 1 报告（Rust CLI 前端）与 G1 评估

- 生成时间：2026-12-01（round 2 更新）
- 上游：`docs/RUST-MIGRATION-PLAN.md` §4 Phase 1、§8 G1
- 前置：`docs/PHASE0-REPORT.md`（G0 证据）

---

## 0. 结论

**G1 判定：PASS（范围 = 已实现命令面 `version` / `help` / `status` / `read` / `click`）。**

| G1 条件 | 实测 | 判定 |
| --- | --- | --- |
| CLI 差分 100% | 真实 daemon 8 用例：6 精确一致 + 2 仅 message 文案（已声明 allowlist）；mock daemon 7 用例：**7/7 逐字节一致** | **PASS**（语义/契约 100%，2 条文案差异显式声明） |
| 冷启动 ≤ 基线 50% | Rust `--version` p50 **6.8 ms** vs BSK 17.9 ms（0.38×） | **PASS** |
| warm < 30 ms 且 ≤ 基线 50% | Rust `status --json` p50 **14.13 ms** vs Node 100.7 ms（0.14×） | **PASS** |
| 可回退（不改默认发布路径） | `BB_CORE=node|rust` 实验启动器；默认仍走 Node | **PASS** |

**范围声明（重要）**：G1 的"100% 差分"针对 Phase 1 交付的 CLI 命令面，不等于"165 个协议方法都已有 Rust CLI 实现"。未实现的子命令一律显式 `exit 2`，不会静默假装成功；剩余命令按 Phase 1 后续切片推进。

---

## 1. 已实现的命令面

| 命令 | 状态 | 说明 |
| --- | --- | --- |
| `--version` / `--help` | ✅ | 快路径，不碰文件系统/网络（启动下限 6.8 ms 靠它） |
| `status` / `status --json` | ✅ | 完整对齐（含 --timeout/--quiet） |
| `read` / `read --json` | ✅ | 目标解析、`--max-nodes/--max-bytes/--expect-revision/--all/--fields-json`、表格渲染（掩码/截断/多选/文件/多 flag） |
| `click` / `click --json` | ✅ | 目标解析、`--button/--click-count/--expect-revision/--modifiers/--force`、连续点击 N 次并回填结果 |
| 其余子命令 | ⛔ 显式拒绝 | `exit 2` + "尚未实现（Phase 1 进行中）" |

**已解析但显式拒绝的能力**（Node 有、Rust Phase 1 无）：`--capture/--image-x/--image-y`（视觉坐标）、`--follow`、`--wait-navigation`、`--human`、`--synthetic`、`--trusted`、`read --closed-shadow-text`、`--accept-dialog`、`--heal`、`--settle`、`--expect`、`--depends-on`、`--node-scope`、`--focus`、`--wait-timeout`、`--session-scope`。
这些走 `E_UNSUPPORTED_CAPABILITY` + `exit 2`，**不会静默忽略**（静默忽略才是最危险的漂移）。清单已写进 `--help` 与 `crates/bb-cli/src/lib.rs` 的模块注释。

### 代码结构（单文件均 ≤400 行）

`bb-client`：`discovery.rs` / `http.rs` / `error.rs`
`bb-cli`：`args.rs` / `read.rs` / `click.rs` / `target.rs` / `control.rs` / `rpc.rs` / `status.rs` / `output.rs` / `format.rs` / `main.rs`，测试拆到 `args_tests.rs` / `read_tests.rs` / `click_tests.rs`

Rust 单测：**69 个**（bb-cli 59 + bb-client 10），全绿。

---

## 2. 差分证据

### 2.1 真实 daemon（`tools/migration/diff-replay.mjs`，8 用例）

```
用例                判定                        差异数  exit(node/rust)
status-json       match                       0  0/0
status-text       match                       0  0/0
version           match                       0  0/0
help              match                       0  0/0
read-no-session   match                       0  1/1
click-no-session  match                       0  1/1
no-daemon         match-with-allowlist        0  1/1
bad-home          match-with-allowlist        0  1/1
→ MATCH，0 条未声明差异，stale allowlist = 0
```

### 2.2 mock daemon（`tools/migration/diff-mock.mjs`，7 用例；**成功路径**）

真实 daemon 在无浏览器扩展时只能覆盖错误路径，**渲染逻辑根本不会执行**。所以另建 mock daemon（固定载荷、同一份数据喂给两个 CLI）：

```
read-json / read-text / read-target-json / read-error-json / click-json / click-text / status-json
→ 7/7 match，逐字节一致
```

`read` 文本表格实测（含密码掩码、20 字截断、多选 join、files join、多 flag 顺序）：

```
ref  tag     type        name                  value          flags
---  ------  ----------  --------------------  -------------  -------------------------
@e1  input   text        user                  alice
@e2  input   password    pwd                   ********
@e3  input   text        a-very-long-field-n…  x
@e4  select  select-one  city                  上海 | 北京
@e5  input   checkbox    agree                 on             disabled,required,checked
@e6  input   file        upload                a.pdf | b.png
```

### 2.3 工具可信度（先证明工具不会把差异吃掉）

| 检查 | 结果 |
| --- | --- |
| Node-vs-Node 自检 ×3 | 3/3 `MATCH`（无 flaky） |
| `--inject-diff` 负向测试 | 正确报 `DIFF` + exit 1，定位到注入指针 |
| 未实现 read/click 的旧二进制 | 精确报出差异（文本逐行 + 退出码 0/2 不符） |

建工具过程中真实踩到并修掉的三个坑（都记在代码注释里）：
1. `spawnSync` 会阻塞父进程事件循环 → mock server 永远应答不了，**自死锁**。改用异步 `spawn`。
2. mock 响应未带 `Connection: close` → keep-alive 让 `server.close()` 永不返回，脚本挂死。
3. 错误路径用例若让两个 CLI 共用一个 bad home，第一个 CLI 会建目录、第二个走不同分支 → 用例不确定。改为各自独立等价的 home + `BB_AUTO_START=0` + 死端口。

---

## 3. 延迟证据

| 指标 | Rust | 基线 | 比值 |
| --- | --- | --- | --- |
| 冷启动 `--version` p50 | **6.8 ms** | BSK 0.4.2 17.9 ms | 0.38× |
| warm `status --json` p50 | **14.13 ms** | Node 100.7 ms | 0.14× |

口径：进程冷启动（spawn→exit，不清 OS 缓存），轮转采样（每轮每个目标各一次），只用于同机同轮对照。
> 注：warm 的"相对基线"用同机 Node，因为本机没有 BSK 0.6.0 二进制；BSK 对照留到 Phase 2。

---

## 4. 本轮的关键决策：daemon.json 损坏报什么错？

原实现报 `E_CONFIG_INVALID`（诊断更准：直接给 JSON 行列）。但查了 MCP/SDK 后改为 `E_DAEMON`：

| 证据 | 含义 |
| --- | --- |
| `mcp/error-map.mjs:49` | `/^E_DAEMON|^E_CONNECT|.../` 归为 **TRANSPORT**；`E_CONFIG_INVALID` 不在其中 |
| `sdk/reconnect.mjs:44` | 只在连接类错误上重连（列表含 `E_DAEMON`） |
| `sdk/index.mjs:193` | `E_CONFIG_INVALID` 定义为"配置项取值无效"，与"文件损坏"语义不符 |

**后果**：如果 Rust 报 `E_CONFIG_INVALID`，MCP 侧既不会重连、也拿不到 `E_DAEMON` 的恢复 playbook——这不是"码值不同"，是真实行为分歧。所以 code 对齐 `E_DAEMON`，把精确诊断留在 `message`。决策记录在 `tools/migration/diff-allowlist.json` 的 `decisions` 字段。

剩余 2 条 allowlist 均为 **message 文案**（契约层的 code/bbCode/hint/retry/退出码/信封字段顺序全部一致），状态 `accepted`。

---

## 5. 可回退开关与事故防护

### 5.1 `BB_CORE=node|rust`（实验启动器）

`bin/bridge-core.mjs`，**不改** `package.json` 的 bin、不改 `cli/bridge.mjs`、不改任何发布产物路径：

```
BB_CORE=node node bin/bridge-core.mjs --version  → 0.4.5   exit 0
BB_CORE=rust node bin/bridge-core.mjs --version  → 0.1.0   exit 0
BB_CORE=bogus ...                                → 启动器错误 exit 127
```

未设 `BB_CORE` 时默认 `node`（保持现状，无隐式行为变化）。
已知差异：`--version` 输出不同（Rust 为其 crate 版本 0.1.0）。**这是有意保留的**——Rust CLI 尚非默认二进制，不应谎报产品版本；`version` 用例的 comparator 正是"两边都必须是 semver，但允许不同"。版本对齐放到 Phase 5（GA）随默认切换一起做。

### 5.2 `BB_HOME` 事故防护

本仓库已两次因 PowerShell `$home` 撞只读 `$HOME`，把 daemon 文件写进用户主目录。新增 `ci/check-bb-home.mjs` 静态检查（扫描 1484 个 `.ps1/.mjs/.js`），规则只覆盖已证实的事故写法（避免误报让人关掉它）：

```
BB_HOME 事故防护检查：PASS（扫描 1484 个 .ps1/.mjs/.js）
```

同时约定：`tools/migration/` 下脚本一律用 Node `spawnSync/spawn` 的显式 `env` 传 `BB_HOME`，不经过 PowerShell 变量。

---

## 6. 构建环境（已固化，无需人肉设环境变量）

引入 serde 后连 proc-macro DLL 都链接失败。唯一可行组合：**ASCII 盘符映射 + rust-lld + `-C link-self-contained=yes`**。已固化：

- `.cargo/config.toml`：`[target.x86_64-pc-windows-gnu] linker = "rust-lld"` + `rustflags = ["-C","link-self-contained=yes"]`
- `ci/rust/local-gate.ps1`：先建 ASCII 映射，再按映射路径设 `RUSTUP_HOME/CARGO_HOME`，并把 rust-lld 所在目录加入 PATH

删掉整个 `target/` 从零跑：`PASS [fmt] / PASS [clippy] / PASS [test]`（69 单测），exit 0。

---

## 7. 红线核对

```
git status --porcelain -- package.json tools/package-portable.mjs extension dist lib daemon mcp \
  .github/workflows/ci.yml docs/REAL-SITE-REGRESSION.md
（输出为空）
```

未打 tag、未发布、未改扩展为 Rust、未改默认发布路径。tracked 改动仍只有 Phase 0 的 4 个文档/忽略项文件。

---

## 8. 与 Node 仍存在的差异（如实列出）

1. `message` 文案 2 处（已 allowlist，见 §4）。
2. `result`/`error` 内部多键对象的**键顺序**可能不同（serde_json 默认排序）；顶层信封键顺序已手工对齐。语义比较 0 diff。
3. `--fields-json` 非法 JSON 的详情文本来自 serde_json 而非 V8（前缀与信封一致）。
4. `--tab-id` 非数字：Node 会先发一次 `tab.alias` RPC 再报错；Rust 直接参数错误（文案一致，少一次 RPC）。
5. Node 的 `healAction`（STALE/NOT_FOUND ref 自动重试一次）Phase 1 未实现。
6. 未登记的全局选项（`--verbose`/`--error-style`/`--dry-run` 等）在 Rust 仍是"未知选项"。
7. stderr 末行 `运行 bridge-rs --help` vs Node 的 `运行 bridge -h`。

---

## 9. 下一步（Phase 2 入口）

G1 已通过，按计划可以进入 **Phase 2：Rust MCP server**。进入前先做两件事：

1. **补齐 MCP 参数面**（Phase 2 的主要差异化目标）：当前 95 工具覆盖 BSK 参数名 53.9%，缺 27 个真实参数名 + `record_await` + 4 个未暴露方法。这是"MCP 参数面超集"从愿望变事实的唯一路径。
2. **把差分工具扩到 MCP 面**：现在只比 CLI。Phase 2 需要 `diff-mcp.mjs`（同一 mock/真实 daemon，比较 95 个 tools 的 schema、参数、错误映射、审批分级）。

同时保留：Phase 1 后续命令（observe/navigate/fill/press…）按需推进，不阻塞 Phase 2。
