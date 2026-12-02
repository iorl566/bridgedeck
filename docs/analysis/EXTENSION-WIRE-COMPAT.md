# 扩展 ↔ Rust daemon 线协议兼容性审计

- 生成时间：2026-12-01（round 28）
- 对照对象：`apps/extension/src/daemon/ws.ts`（真实扩展源码）vs `crates/bb-daemon/src/{extension,ws,bridge}.rs`
- 目的：MCP/CLI 都能"自测通过"却与真扩展连不上——所以逐帧对照源码，而不是相信 mock。

---

## 1. 帧类型总表

| 帧 | 方向 | 扩展定义（源码位置） | Node daemon | Rust daemon | 状态 |
| --- | --- | --- | --- | --- | --- |
| `hello` | 扩展 → daemon | `ws.ts` 握手首帧（protocol/extVersion/browser/capabilities…） | 校验协议版本 → hello-ack | 接受，取 browserId/browser/versions | ✅ |
| `hello-ack` | daemon → 扩展 | `DaemonHelloAck`：`instanceId/daemonVersion/protocol/capabilities: string[]/localAuth/deviceToken/commitTxn` | 完整 | 有 instanceId/daemonVersion/protocol/**capabilities 数组**（round 46 起只上报真正实现的能力，不再宣称 pairing/tls）/localAuth；deviceToken/commitTxn 缺省（解析为 null） | ✅ 字段子集可用（能力清单已如实） |
| `hello-error` | daemon → 扩展 | `DaemonHelloErrorFrame` | 多种 code | 未发送（认证/配对未实现） | ⚠️ 缺认证路径 |
| `auth-challenge` | daemon → 扩展 | `DaemonAuthChallengeFrame` | 配对/严格模式下发 | 未实现 | ⚠️ **扩展侧也不实现**（`onAuthChallenge` 明确拒绝，见 §5.3） |
| `commit-ack` / `commit-error` | daemon → 扩展 | `DaemonCommitFrame` | 认证提交阶段 | 未实现 | ❌ 同上 |
| `cmd` | daemon → 扩展 | `DaemonCommandFrame`：`{type:'cmd', id, method, params, timeoutMs}` | 发送 | **round 27 前误用 `call`**；现为 `cmd` 并带 timeoutMs | ✅（本轮修） |
| `call-res` | 扩展 → daemon | `DaemonCallResultFrame`：`id: string`（`normalizeId` 把数字转字符串） | 按 id 匹配 | 字符串/数字都接受 | ✅（本轮修） |
| `call` | 扩展 → daemon（反向只读调用） | 扩展可发起 `call`，daemon 回 `call-res` | 白名单方法 | 未实现（扩展目前不主动发） | ⚠️ 未实现，无实际影响 |
| `event` | daemon → 扩展 | `DaemonEventFrame`：`{type:'event', event, params}` | **封装 `sendInstanceEvent` 已定义但全仓无调用点** | 未实现 | ⚠️ **双方都未使用**（不是 Rust 单方面缺口） |
| `ping` / `pong` | 双向 | 扩展收到 ping 回 pong | 保活 | 收到 ping 回 pong；不主动 ping | ✅（不主动 ping 暂无影响） |

## 2. 关闭码对照

| 场景 | Node | Rust | 说明 |
| --- | --- | --- | --- |
| 帧超限（>16 MiB） | 4009 | 4009 | ✅ 一致 |
| 协议错误（保留位/未掩码/保留操作码/分片控制帧） | ws 库 1002 | **1002**（round 28 由自造码 4002 修正） | ✅ 标准码 |
| 5s 内没收到 hello | 4008 | **4008**（round 28 新增，含 5s 读超时） | ✅ |
| 认证失败 / 需要配对 | 4003 | — | ❌ 认证未实现 |
| 协议版本不支持 | 4004 | — | ❌ 未做版本协商（会直接 ack） |
| 限流 | 4029 | — | ❌ 未实现（无握手限流） |
| 正常关闭 | 1000 | 回显对端 code | ✅ |

## 3. 已实现的端到端验证（`tools/migration/ws-e2e.mjs`，13/13）

1. RFC 6455 握手（独立算 `Sec-WebSocket-Accept` 比对）
2. `hello` → `hello-ack`
3. `/rpc browsers` 看到实例
4. `ping` → `pong`
5. `session.start` 转发 → 拿到 `sessionId`
6. 带 session 的 `click` 路由到同一实例
7. 未知 session 拒绝（`E_NO_SESSION`）
8. 结果 + 参数往返（`observe` 回显 params）
9. instance 归属方法路由（`tab.list`）
10. 扩展业务错误透传（`E_NOT_FOUND`）
11. 转发超时（`E_TIMEOUT`）
12. **hello 超时关闭 4008**
13. 断开后注销

## 4. 仍未对齐的部分（如实列出）

| 缺口 | 影响 | 关闭条件 |
| --- | --- | --- |
| challenge-response 认证 / 配对（`auth-challenge`、`commit-*`、4003/4004/4029 关闭码） | 只支持本机回环非严格模式 | **扩展侧当前批次同样未实现（`onAuthChallenge` 明确拒绝）**，所以这不是"连不上"的原因；要开严格模式必须**两侧一起做** |
| `event` 帧（会话/控制事件） | 双方都未发送，实际无行为差异 | Node 先启用后 Rust 再跟（封装已在 Node 定义但无调用点，round 30 核对） |
| 扩展发起的反向 `call`（只读白名单） | 扩展目前不主动调用 daemon，暂无影响 | 按 Node `WS_CALL_METHODS` 白名单实现 |
| 握手限流/协议版本协商 | 恶意连接可反复握手；不兼容扩展版本不会被拒 | 加 4004/4029 逻辑 |

**结论**：控制面（连上、发命令、收结果、超时、关闭）**已与真实扩展线协议一致**；
认证/事件/限流这四块明确未实现，不能声称"扩展桥完整"。

## 5. round 29 补充：扩展侧发现与 URL 形状

### 5.1 扩展怎么找到 daemon（`apps/extension/src/daemon/discovery.ts`）

候选端口优先级（源码明确）：

1. 设置里显式配置的 `daemonPort`（最高）
2. `storage.session` 里上次成功连接的端口
3. **部署锚点** `src/ws-client.js` 里的 `const PORTS = [...]`（构建产物里的单行常量，E2E/运维可改写）
4. 默认候选 **52900–52909**

**对 Phase 4 的意义**：Rust daemon 按红线**绝不监听 52900–52909**，但扩展支持通过
设置或部署锚点指向任意端口——所以"让真实扩展连 Rust daemon"**不需要改扩展源码**，
只需要部署配置（设置项/锚点）。这是 Phase 4 本地联调可行的关键前提。

### 5.2 扩展的 WS URL 形状

`ws://host:port/ws?role=extension&v=<extVersion>`（`daemon/types.ts:161`）。

Rust daemon 的 HTTP 解析在路由前**剥离 query**（`http.rs:87`），实测
`GET /ws?role=extension&v=0.4.5` → **101 Switching Protocols**，`Sec-WebSocket-Accept` 正确。

### 5.3 认证：扩展侧同样未实现

`ws.ts:874 onAuthChallenge()` 的注释写着"本批不实现配对 HMAC（见报告 D）：明确拒绝而不是静默挂起"。

因此当前双方都只支持**本机回环 + 非严格模式**。把"认证缺失"算成 Rust 单方面缺口是不准确的；
要开严格模式，必须 **daemon 与扩展两侧一起实现**。

### 5.4 round 46–49：能力清单与认证握手

**round 46** 起初 Rust daemon 的 `hello-ack.capabilities` 从 Node 照抄了 `pairing` 与 `tls`，
但当时两者都没实现——属于"宣称了没做的事"，已先改为只上报真正支持的能力。

**round 47–49** 把配对与认证补齐后，能力清单恢复 `pairing`，`tls` 仍不宣称：

| 能力 | 现状 |
| --- | --- |
| `pairing` | **已实现**：`pair.create/list/redeem/renew/revoke`、`local.pair/local.trust`、HMAC-SHA256 证明、`pairings.json`/`devices.json` 持久化、WS 挑战-应答（`auth-challenge`/`auth-response` + 双向 `serverProof`） |
| `tls` | **未实现**：离线环境没有 rustls/ring 依赖，手写 TLS 不现实（唯一剩余的能力缺口） |
| `transfer.*` | **已实现**：begin/chunk（offset 连续性、resume 重叠比对、单块 sha256）/finish（整文件 sha256，失败释放）/read/release；**配额策略已实现**（`maxConcurrent=16`、`maxTotalBytes=512MiB`、`maxPerSession=8`、`maxSessionBytes=256MiB`，拒绝码 `E_TRANSFER_LIMIT` + 具体 reason，可用 `BB_TRANSFER_*` 覆盖）；**TTL sweep 已实现**（未完成 idle 10 分钟 / 已完成 10 分钟自动清理，TTL=0 关闭该维度） |
| `session.request_*` | **已实现**：prepare/claim/cancel/status + `session-starts.json`；`session.start` 成功且带 `requestId` 时回填 ready |
| `operations.get` | **已实现**：扫 `<home>/audit/*.jsonl` 按 id 取单条 |
| `auth-commit`（分阶段激活 pending→active） | **已实现**：`pair.renew` 生成 pending txn → hello-ack 带 `deviceStatus:pending/commitTxn/commitProof` → 扩展回 `auth-commit{txn,proof}`（HMAC(token, `bridgedeck-commit-v1\n`+txn)）→ 校验后清 pending；错误 txn/proof → `E_AUTH_FAILED`；端到端测试覆盖 |

**认证握手实现细节**（`crates/bb-daemon/src/auth.rs`）：

- `keyId = sha256(token).hex[..32]`（客户端不发明文 token）；
- 客户端证明 `HMAC-SHA256(token, "bridgedeck-auth-v1\n"+challenge)`；
- daemon 证明 `HMAC-SHA256(token, "bridgedeck-server-v1\n"+challenge)`（双向确认）；
- 状态机 idle→challenging→authenticated/failed，challenge 5 秒过期，常量时间比较；
- `local.trust strict=true` 时未认证 hello 直接 `E_PAIR_REQUIRED`；
- 端到端集成测试：`crates/bb-daemon/tests/daemon_cli.rs` 的 `ws_hello_auth_challenge_response_roundtrip` 与 `ws_auth_rejects_unknown_key_and_bad_proof`（真实二进制 + 真实 WS 帧）。
