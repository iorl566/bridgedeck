# BSK 0.6.0 单二进制设计与维护/升级机制（源码级解析）

> 分析对象：`bsk.exe` 26.26MB（`bsk 0.6.0`），对应源码 `.ref/bsk-0.6.0-src`（crates/bsk-cli 等）。
> 方法：阅读该版本的完整 Rust 源码 + 现有实跑证据（生命周期/真机对比），**未做反汇编**；
> 所有结论都能在源码行号上复核。文中 `file:line` 均相对 `.ref/bsk-0.6.0-src/crates/bsk-cli/src/`。

---

## 0. 结论先行

1. **BSK 选单二进制不是"顺手"，而是刻意把 5 种角色编进同一个可执行文件**：
   CLI 客户端、daemon 服务端、MCP stdio 服务、自更新器、技能安装器
   （`main.rs:47-115` 的 `Command` 分派里同时有浏览器命令、`Daemon`、`Mcp`、`Update`、`InstallSkill`）。
2. **daemon 是"自己 spawn 自己"**：`ensure_daemon` 失败时才启动；启动命令就是当前 exe
   `daemon start`，通过 `BSK_DAEMONIZED=1` 告诉子进程"你是 daemon，去 detach 并长驻"
   （`daemon/start.rs:47`、`daemon/start.rs:144-167`、`daemon/start.rs:1617-1644`）。
3. **升级就是替换这一个 exe，然后让 daemon 换成新 exe 的进程**：
   下载 → 解包出单个 bsk → sha256 → Windows 上把运行中的 exe "改名让位" → 写新 exe →
   新 exe `--version` 自检 → 旧 daemon 拉起替代进程并等它 Ready → 失败自动回滚。
   （`cli/update.rs:398-500`、`cli/update/windows.rs:38-79`、`daemon/start/handover.rs:25-86`）
4. **维护靠 `~/.bsk` 下的一组状态文件 + 30 分钟自动检查 + `bsk doctor`**：
   `daemon.lock` 单实例、`daemon.json` 发现与版本/协议协商、`update-state.json` 升级状态机、
   `update-check.json` 升级提示缓存、滚动日志、遗留文件清理。
5. **升级安全边界只有 sha256，没有签名校验**（BSK 0.6.0 源码里没有 ed25519/hmac 验签）；
   这一点和我们后补的 Rust `update verify` 不同（我们多了 hmac/ed25519）。

---

## 1. 单二进制的代码证据

### 1.1 一个 `main` 分派五种角色

`main.rs` 用 clap 定义顶层 `Command`，同一份分派表里既有业务命令，也有 daemon/MCP/update/install-skill：

| 角色 | 证据 |
| --- | --- |
| 浏览器 CLI | `main.rs:47-115`（open/sync/close/click/… 全部 `cli::*::dispatch`） |
| daemon 管理 | `main.rs:56` → `Command::Daemon(cmd)`；`cli/daemon.rs:21-29` 有 `Start/Restart/Stop/Status/Logs` 等子命令 |
| MCP stdio 服务 | `cli/mod.rs` 中 `Command::Mcp(McpArgs)`（注释 "Serve BrowserSkill tools to MCP clients over stdio"） |
| 自更新 | `Command::Update(UpdateArgs)`；实现 `cli/update.rs` 2329 行 |
| 技能安装 | `Command::InstallSkill(...)`；`skill_install/mod.rs:24` 用 `include_str!("../../skill/SKILL.md")` **内嵌技能内容** |

> 这就是 26MB 的直接原因之一：CLI 的 133 个命令、daemon 的全部模块、MCP server、
> update/recipe/skill 全部编进同一个二进制，无法按使用路径裁剪。

### 1.2 daemon 就是同一个 exe

`daemon/start.rs` 顶部注释写得很直白：

- `--foreground`：当前进程直接跑 daemon 循环；
- 默认：**"fork-and-detach a child copy of the same binary"**，等 IPC 就绪再返回。
- 代码：`std::env::current_exe()` 取自身路径（`daemon/start.rs:164`、`:230`），
  `spawn_detached_at` 用 `Command::new(exe)` + `daemon start` + `BSK_DAEMONIZED=1`
  （`daemon/start.rs:1617-1644`、`apply_start_args`）。

### 1.3 MCP/技能/更新都以"当前 exe"为锚点

- MCP：MCP 客户端配置里写的就是 `bsk mcp`（同一 exe 的隐藏子命令）。
- 技能安装：`skill_install/harness.rs:488` 用 `std::env::current_exe()` 作为被安装/调用的入口；
  技能内容 `include_str!` 内嵌在二进制里（`skill_install/mod.rs:24`），
  所以升级 bsk 会同时升级技能包。
- 更新：`cli/update.rs:1108-1158` 把新二进制写回 `std::env::current_exe()` 的路径；
  `installed_executable()`（`cli/update.rs:1227`）缓存该路径，避免 Linux 上替换后
  `current_exe` 变成 `(deleted)` 路径。

---

## 2. 为什么选择单二进制（设计动机 + 代价）

### 2.1 收益（都能从代码行为反推）

1. **零运行时依赖、单文件部署**
   BSK 不使用 Node/npm；用户只需要一个 `bsk.exe`。CLI、daemon、MCP、更新器、技能安装器
   全部由这个文件提供，Windows 上不需要额外的进程启动器/脚本。
2. **升级是"一个文件的事务"**
   `ensure_replaceable` 只探测 exe 所在目录可写（`cli/update.rs:1160`）；
   `install_binary` 只替换一个文件（`cli/update.rs:1108`）；
   `verify_executable` 用新 exe 跑 `--version`（`cli/update.rs:1178`）。
   没有"CLI 升级了、daemon 还是旧版、MCP 又不同版本"的多产物一致性问题。
3. **CLI/daemon/MCP 共享同一份 `bsk-protocol` 与业务代码**
   版本常量 `DAEMON_VERSION = env!("CARGO_PKG_VERSION")`、`PROTOCOL_VERSION`
   （`daemon/state.rs:22-23`）在编译期固化，同一次构建的 CLI 和 daemon 天然同协议；
   `daemon.json` 再写 `version/protocol_version/ipc_envelope`
   （`daemon/info.rs:22-45`）供跨版本滚动升级时协商。
4. **分发/校验简单**
   发布清单按平台给一个产物（`cli/update/sources.rs`：`windows-x64 → bsk-windows-x64.zip` 等），
   manifest 里一个 sha256；下载后解包只取一个 exe（`extract_bsk_binary`，`cli/update.rs:996`）。
   签名/审计链只需覆盖一个文件（虽然 0.6.0 只做了 sha256）。
5. **维护面收敛**
   `bsk doctor` 只需检查一个版本号；`update-state.json` 记录一条升级记录；
   日志、锁、发现文件、升级缓存全部集中在 `~/.bsk`（`daemon/paths.rs:92-159`）。

### 2.2 代价

- **体积大**：单文件必须链入所有子系统依赖（tokio/hyper/reqwest/aws-lc/zip/clap/schemars 等，
  Cargo.lock 317 个包），26.26MB；无法像拆分二进制那样按入口裁剪。
- **任何子系统升级都要整体替换**：不能只修 daemon 或 MCP；26MB 的替换/自检/回滚成本更高。
- **构建/测试耦合**：一个 crate 的依赖树同时服务 CLI 与 daemon，编译时间长，
  且 CLI 启动会加载一个包含全部代码的镜像（BSK 冷启动 p50 仍 ~23ms，比我们拆分的 10~11ms 慢）。

### 2.3 一句话

BSK 把"**浏览器 agent 的完整运行时**"当作一个产品来发：一个文件、一个版本、一次替换；
用体积和耦合换部署/升级/版本一致性。我们的 BridgeDeck 是"Node 产品链 + Rust 拆分链"，
走的是相反取舍（小体积、多进程、各组件独立升级），所以 daemon 深度和升级机制都更薄。

---

## 3. 运行与维护模型（单实例、发现、IPC、探测）

### 3.1 进程模型

| 组件 | 生命周期 | 证据 |
| --- | --- | --- |
| CLI | 短命进程，每条命令一个 | `main.rs` 直接分派后退出 |
| daemon | 长驻后台（detached）或前台（`--foreground`） | `daemon/start.rs:1-15`、`:398` `run_foreground` |
| MCP | CLI 子命令，stdio 长连接 | `cli/mod.rs` `Command::Mcp` |
| 更新器 | 内嵌在 CLI/daemon 里，不单独部署 | `cli/update.rs` |

### 3.2 自动拉起（首次调用即可用）

`cli/ensure_daemon.rs`：

1. 先从 `daemon.json` 乐观发现（`protocol_version` 兼容 + endpoint 存在则直接连）；
2. 不可用时 probe IPC（`system.status`）；
3. 还没有就 `start_background` → spawn 当前 exe → 轮询 `probe::wait_for_ready`，
   `SPAWN_DEADLINE = 3s`（`cli/ensure_daemon.rs:25`）；
4. 成功后返回 daemon 信息；失败给启动错误提示（`daemon/start_error.rs`）。

### 3.3 单实例与"谁在服务"

- **文件锁**：`~/.bsk/daemon.lock`，`fs2::try_lock_exclusive()`，进程退出内核自动释放
  （`daemon/lockfile.rs:41-75`）；多个 CLI 同时拉起时，只有一个 daemon 拿到锁，
  失败的子进程自己退出（`daemon/start.rs:357`、`:483`）。
- **发现文件**：`~/.bsk/daemon.json`，原子写（tmp+rename，Unix 0600）：
  `pid / sock_path / ws_port / version / started_at / host_managed / protocol_version / ipc_envelope`
  （`daemon/info.rs:22-45`，写入 `:110-160`）。
- **IPC 端点**：
  - Windows：命名管道 `\\.\pipe\bsk-daemon-<hex>`，按 user + home 派生
    （`daemon/paths.rs:159-200`、`daemon/ipc_transport.rs:290-303`，`first_pipe_instance(true)` 防多实例）；
  - Unix：UDS。
  - 协议：JSON-line envelope，`protocol_version` 协商 + `ipc_envelope` 能力位兼容滚动升级
    （`daemon/info.rs:39-45`）。
- **探活**：`probe::probe` 发 `system.status`；启动/交接都以"probe 到预期 port+version"为成功条件
  （`daemon/start/handover.rs:172-260`）。

### 3.4 状态文件与日志（维护面）

`daemon/paths.rs` 列出的 `~/.bsk` 内容：

| 文件 | 用途 |
| --- | --- |
| `daemon.lock` | 单实例锁 |
| `daemon.json` | 发现 + 版本/协议协商 |
| `daemon.log`（滚动 appender） | 运行日志，`bsk logs` 查看 |
| `update-state.json` | 最近一次升级的状态机记录（stage/result/recovery/error） |
| `update-check.json` | daemon 独占写的升级检查缓存（CLI 只读并打印提示） |
| intent ledger / record recovery / replacement failure | 恢复与诊断 |
| 技能目录 | 内嵌技能包同步到各 agent harness |

`bsk doctor`（`cli/doctor.rs`）负责把这些暴露成可操作检查：
daemon 是否运行、版本 skew（daemon 跑 X、安装的是 Y）、自动更新记录（成功/失败/被跳过/遗留文件）、
扩展是否连接、技能是否最新（`check_skill_up_to_date` `:427`）等。

---

## 4. 升级机制（源码级全流程）

### 4.1 触发方式

| 方式 | 行为 | 证据 |
| --- | --- | --- |
| 手动 `bsk update` | 检查 → 下载 → 安装 → 切换/重启 daemon | `cli/update.rs:243-340` |
| daemon 自动更新 | 每 **30 分钟** tick；缓存 **25 分钟** freshness；默认开启，`BSK_AUTO_UPDATE=off` 关闭 | `cli/update.rs:35-51`、`daemon/start.rs:963-1180` |

自动更新的前置条件（缺一不可）：

- **必须是 detached daemon**（终端/宿主管理的 daemon 只提示，不自杀式重启）；
- exe 所在目录必须可写（否则 `SkipReason::NotWritable`，只写记录+提示）；
- **不能有活跃 agent session**（否则推迟到下一 tick，避免替换正在被使用的二进制）；
- 同一版本失败后 **6 小时**内不重试（`cli/update/state.rs:21`，`RETRY_AFTER_FAILURE`）；
- 服务端模式（`--server`）直接不参与自动更新。

### 4.2 清单与产物

`cli/update/sources.rs`：

- 默认国内 COS manifest：`.../browserskill/stable/version.json`，
  GitHub 作为 fallback；可用 `BSK_UPDATE_MANIFEST_URL` 覆盖；
- 平台键：`windows-x64` / `linux-x64` / `darwin-arm64` 等，对应
  `bsk-windows-x64.zip`、`bsk-linux-x64.tar.gz`…；
- **manifest 必须带 sha256**（64 位 hex），否则拒绝自动安装（"auto-update never installs unverifiable bytes"）；
- 下载后从 zip/tar.gz 里只提取**单个 bsk 可执行文件**（`extract_bsk_binary`，`cli/update.rs:996`）。

> 注意：0.6.0 只校验 sha256，**没有** ed25519/hmac 签名校验（grep 无签名实现）。
> 也就是说 BSK 的升级信任根 = TLS + manifest sha256 + 发布源可信；不防"发布源被篡改同时改 manifest"。

### 4.3 安装一个 exe（Windows 是难点）

`cli/update.rs:537-700` `install_verified` + `install_binary`：

1. `UpdateLock::try_acquire(target)`（`update/state.rs:286`）——防止两个更新并发；
2. `ensure_replaceable`——在 exe 目录创建探针文件，确认可写（`update.rs:1160`）；
3. 下载归档 → 解包 → 取单 exe → sha256 校验（`download_candidate_binary`）；
4. **Windows 替换**（`cli/update/windows.rs:38-79`）：
   - 把新 exe 写为同目录 `new-<suffix>`；
   - `rename(target, old-<suffix>)`——Windows 允许**重命名正在运行的镜像**（加载器用 delete-sharing 打开），
     正在跑的进程继续用旧镜像，但路径让出来了；
   - `rename(new-<suffix>, target)` 装入新 exe；
   - 两步 rename 都有 **5 秒重试窗口 / 50ms 间隔**（防杀软/索引器短暂占用）；
   - 任一步失败：把 `old-<suffix>` 改回 target，保证"路径上总有一个能跑的 exe"；
   - 非 Windows：硬链接旧 exe 到 `old-<suffix>`，再 rename staged 覆盖 target（`update.rs:1126`）。
5. 自检（`update.rs:1178` `verify_executable`）：运行新 exe `--version`，
   清除 `BSK_DAEMONIZED` / `BSK_DAEMON_REPLACES_PID` 环境变量，30 秒超时，
   输出必须精确等于 `bsk <version>`；失败则回滚。

### 4.4 切换 daemon（两条路径）

**路径 A：`bsk update` 主动重启**

- 若发现运行中的 daemon 是 **host-managed**（`daemon.json.host_managed=true`），
  不动它，记录 `LeftToHost`，只提示用户自己重启（`update.rs:398-500`）。
- 检查当前进程能否独立启动 daemon（Windows Job 不允许 breakaway 时不能，
  `check_independent_start`，`start.rs:180-200`）；不能则保留旧 daemon，记录 `LeftRunning`。
- 否则 `stop_if_running` → 用新 exe `start_owned` 启动，等 **20 秒**内 probe 到
  预期 port + 新 version（`handover::HANDOVER_TIMEOUT`，`start/handover.rs:25`）。
- 成功：`update-state.json` 记 succeeded；失败：回滚 exe，并用旧 exe 重启旧版本。

**路径 B：daemon 自动更新（自替换）**

1. `spawn_update_check_task` 每 30 分钟 tick（`start.rs:984`）；
2. `prepare_handover` 安装+自检（安装期间若有 session 启动 → 干净地放弃并恢复旧 exe）；
3. `start_replacement` 用 `spawn_detached_at(exe, args, Some(当前 pid))` 拉起**同一个 exe 的新进程**，
   子进程带 `BSK_DAEMON_REPLACES_PID=旧pid`（`start.rs:47-53`）；
4. 新 daemon 启动时看到该 env，**先等旧 pid 退出**（旧进程退出会释放 `daemon.lock`、命名管道、WS 端口），
   再接管同端口（`REPLACEMENT_LOCK_WAIT = 60s`，`start/handover.rs:29`）；
5. 旧进程进入 `handover::finish`：在 **20 秒**内反复 probe，确认有"非自己 pid + 预期 port + 新 version"
   的 daemon 在服务 → 退出；否则回滚 exe、重新拿锁、继续服务（`start/handover.rs:76-170`）；
6. 成功后写 `update-state.json`（stage=handover、succeeded）并清理遗留文件。

> 这个设计的精妙点：**运行中的旧 exe 不需要被删除/覆盖**，Windows 只允许 rename，
> 所以"替换 = 改名 + 新文件 + 新进程"，旧进程退出后旧镜像自然可删。

### 4.5 失败恢复与可诊断性

`cli/update/state.rs` 定义完整状态机：

- `UpdateStage`：`Download → Install → Handover/Restart`；
- `UpdateResult`：`InProgress / Succeeded / Failed / Skipped`；
- `Recovery`：`Unchanged`（什么都没改）/ `Restored{daemon_serving}`（旧 exe 已恢复，daemon 是否在服务）/
  `RestoreFailed{action}`（回滚失败，给出人工动作）；
- `SkipReason`：`HostManaged` / `NotWritable`；
- 每次状态迁移都原子写 `~/.bsk/update-state.json`，所以进程崩溃后还能知道卡在哪个阶段；
- daemon 每 tick 把检查结果写 `update-check.json`，CLI 每条命令启动时读它打印"有新版本"提示
  （`print_update_hint_from_cache`，`update.rs:904`）；
- `bsk doctor` 把上述记录 + 版本 skew + `old-*`/`new-*` 遗留文件都报出来
  （`doctor.rs:219-300`、`:872-1004`）。

### 4.6 残留清理

`remove_update_leftovers`（`update.rs:1242`）扫描 exe 旁边的 `old-<suffix>` / `new-<suffix>` /
旧脚本更新器文件；按 owner pid 是否存活、文件是否过期决定删除；
Windows 上仍被进程占用的旧镜像删不掉，就留给下一次（`windows.rs:1-30` 注释）。

### 4.7 安全与信任根（必须指出）

- 传输：TLS（reqwest rustls）。
- 完整性：manifest 里的 **sha256 是硬性要求**；下载后校验。
- **没有代码签名/清单签名校验**：0.6.0 不验证发布者身份，信任根是 HTTPS + 托管源 + sha256。
- 与我们的 Rust `update verify` 对比：我们额外支持 hmac-sha256 与 ed25519（`bb-remote ed25519-verify`），
  比 BSK 0.6.0 更严；但我们没有 BSK 的自动 tick/自替换/handover 等待/状态机。

---

## 5. 对 BridgeDeck 的启示（我们与它的取舍差异）

| 维度 | BSK 0.6.0 | 我们（Rust 链） |
| --- | --- | --- |
| 产物 | 单个 26.26MB exe | 4 个二进制：cli/daemon/mcp/remote（合计 ~4MB） |
| daemon 启动 | CLI 自动拉起（spawn 自身，3s 超时） | **无 Rust 侧自动拉起**（只读 daemon.json 发现） |
| daemon 替换 | 自动更新 + 自替换 + 20s handover 等待 + 回滚 | `daemon.handover` 手动 RPC，30s bind 重试，无自动 tick、无 update-state |
| 升级触发 | `bsk update` + daemon 每 30min 自动 | `bridge update` 手动；无自动检查/自动安装 |
| 升级状态 | `update-state.json` 状态机（stage/recovery/skip） | 无状态机（`update-stage.json` 只记录暂存） |
| 版本协商 | daemon.json `version/protocol_version/ipc_envelope` + probe | 有 daemon.json token/port；无 protocol_version 协商 |
| 单实例 | 文件锁 + Windows first pipe instance | 文件锁（daemon 侧），无 first-pipe 语义 |
| IPC | Windows 命名管道 / UDS JSON-line | HTTP `/rpc` |
| 技能升级 | 内嵌技能随 bsk 同版本，doctor 检查同步 | `install-skill` 内嵌技能，无自动同步检查 |
| 升级验签 | **仅 sha256** | sha256 + hmac + ed25519（更严） |
| 自动更新开关 | `BSK_AUTO_UPDATE=off` | 无自动更新 |

**如果要把我们的 Rust 链补成 BSK 同构**，按性价比排序：

1. **CLI 自动拉起 daemon**（低风险，收益大；BSK 已证明 3s 超时+probe 足够）；
2. **update 状态机 + 自动检查 tick + 失败 6h 重试**（中低风险，主要是新增状态文件与定时任务）；
3. **daemon 自替换 handover 等待/回滚**（中风险，需对齐 port/version probe 与旧进程退出时序）；
4. **单二进制合并**（高风险、高成本，只为部署形态；不建议为了"像 BSK"而做）。

---

## 6. 证据索引（file:line）

- 单二进制表面：`main.rs:47-115`、`cli/mod.rs`（`Command::Mcp/Update/Daemon/InstallSkill`）、`cli/daemon.rs:21-29`
- daemon 自 spawn：`daemon/start.rs:47`（env）、`:144-167`（run_start）、`:169-246`（start_detached/start_owned）、`:1617-1644`（spawn_detached_at）
- 自动拉起：`cli/ensure_daemon.rs:25`（SPAWN_DEADLINE）、`:121-195`
- 单实例/发现：`daemon/lockfile.rs:41-75`、`daemon/info.rs:22-45`、`:110-160`、`daemon/ipc_transport.rs:290-303`、`daemon/paths.rs:92-200`
- 自动更新循环：`daemon/start.rs:963-1180`、`:1188-1330`（handover 启动/回滚）
- 升级安装：`cli/update.rs:398-500`（install_candidate）、`:537-700`（install_verified）、`:1108-1158`（install_binary）、`:1126`（非 Windows 原子替换）、`:1160`（ensure_replaceable）、`:1178`（verify_executable）、`:1227`（installed_executable）、`:1242`（leftovers）
- Windows 替换：`cli/update/windows.rs:1-30`（原理注释）、`:38-79`（replace/install）、`:80-130`（restore）
- 升级清单/安全：`cli/update/sources.rs:6-110`（manifest/平台/sha256）、`cli/update.rs:31-51`（超时/30min/25min/开关）
- 升级状态机：`cli/update/state.rs:21`（6h 重试）、`:34-100`（stage/result/recovery/record）、`:286`（update lock）
- handover：`daemon/start/handover.rs:25-33`（20s/60s/4096）、`:76-170`（finish）、`:172-260`（wait_until_serving/observe）
- doctor：`cli/doctor.rs:219-300`（auto-update 检查）、`:427`（skill 同步检查）、`:511-560`（daemon 检查）、`:691`（扩展连接）
- 技能内嵌：`skill_install/mod.rs:24`、`skill_install/harness.rs:488`
- 版本/协议：`daemon/state.rs:22-23`

---

## 7. 最终回答（两句话）

- **为什么单二进制**：BSK 把"浏览器 agent 运行时"当成一个自包含产品——CLI/daemon/MCP/更新器/技能安装器
  共享同一份协议与代码，部署只需一个文件、升级只需替换一个文件、自检/签名/回滚都只针对一个产物；
  代价是体积 26MB（全异步重依赖全量链入）与子系统强耦合。
- **怎么维护和升级**：`~/.bsk` 的锁/发现/日志/升级状态文件负责单实例与可诊断；daemon 每 30 分钟
  检查清单（国内源 + GitHub 回退，sha256 必填），自动更新只对 detached、目录可写、无活跃 session 的
  daemon 执行；Windows 用"改名让位 + 新文件 + 新进程"替换运行中的 exe，新 exe 先 `--version` 自检，
  旧 daemon 拉起替代进程并在 20s 内确认新版本/同端口服务后才退出，失败则恢复旧 exe 并继续服务；
  全程记录 `update-state.json`，失败 6h 重试，`bsk doctor` 汇总版本 skew、自动更新记录和遗留文件。
