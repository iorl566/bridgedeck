#!/usr/bin/env node
// tools/migration/mcp-surface.mjs —— WP0.5 MCP 工具面冻结校验（Phase 0，只读分析工具）。
//
// 目的：把「我方 MCP 工具面」和「BSK 0.6.0 的工具参数面」各读一遍，做**集合比对**并输出
// 可入库的证据 JSON。本脚本只读：mcp/**、lib/（METHOD_SCHEMAS）、.ref/bsk-0.6.0-src/**；
// 不写任何文件、不启动 daemon、不改 MCP 运行时（Phase 2 才动运行时代码）。
//
// 输入源（全部是单一源，不手写工具表）：
//   1. mcp/tool-methods.mjs 的 TOOL_METHODS：我方 95 个 MCP 工具 → 协议方法映射；
//   2. mcp/tools.mjs 的 createBrowserTools()：每个工具的 inputSchema（MCP 入参面）；
//   3. lib/schemas.mjs 的 METHOD_SCHEMAS：每个协议方法的规范参数（协议参数面，camelCase）；
//   4. lib/method-catalog.mjs 的 METHOD_NAMES：我方 165 个协议方法全集；
//   5. .ref/bsk-0.6.0-src/crates/bsk-protocol/schema/tool_*_params.json：BSK 55 个工具参数 schema；
//   6. .ref/bsk-0.6.0-src/crates/bsk-protocol/src/method.rs：BSK 的 wire 方法清单（判断 55 个
//      文件里哪些是真正的 tool.* 方法，哪些只是共享参数定义且不对应独立方法）；
//   7. .ref/bsk-0.6.0-src/crates/bsk-cli/src/cli/mcp/tools.rs：BSK 真正的 MCP 工具名
//      （BASE_TOOL_NAMES，11 个 action 工具），用于说明"95 vs 55"不是同一层。
//
// 比对口径（三层，避免"95 对 55"这种跨层误比）：
//   A. 方法/能力层：BSK 55 个 schema 名（归一化后）→ 我方协议方法集合（165）。命名差异用
//      带理由的 ALIASES 显式登记；`debug`/`video`/`network`/`cooperate` 这类 BSK 用一个
//      action 方法承载多个动作的，用 family（前缀族）匹配。
//   B. MCP 暴露层：同一批 BSK 工具，在我方 MCP 工具面里有没有对应工具（TOOL_METHODS 覆盖）。
//      协议支持但 MCP 未暴露的，单独列 `mcp_not_exposed`，这是 Phase 2 可补的动作面。
//   C. 参数层：以 BSK 的 `properties` 为左集，以「解析到的我方协议方法的 METHOD_SCHEMAS 属性
//      并集」为右集（协议对协议，口径一致），逐工具给出缺哪些参数；再叠加一遍 MCP inputSchema
//      口径（工具对工具），两层差异都输出。缺参按桶分类：
//        envelope    信封字段（session_id/tab_id 等，我方用统一 session 参数注入）
//        dispatch    BSK 用 action 参数选择子动作，我方拆成独立方法
//        renamed     同一语义不同名字（如 dialog_id ↔ id、duration_ms ↔ ms），带备注
//        shape       嵌套对象 vs 扁平字段（如 emulate.overrides）
//        bsk-policy  BSK target/严格策略独有字段（context_id/observation_id/expect/depends_on）
//        gap         其余真缺口（BSK 有、我方没有且不属于上面几桶）
//
// 用法：
//   node tools/migration/mcp-surface.mjs           # 人类可读摘要（中文）
//   node tools/migration/mcp-surface.mjs --json    # 机器可读 JSON（入库/给协议冻结用）
//   node tools/migration/mcp-surface.mjs --strict  # 有 missing_in_ours 或计数漂移时 exit 1
//
// 退出码：0 正常产出报告；1 输入缺失/不可解析/不变量被破坏（或 --strict 下发现缺口）。
//
// 红线：纯新增工具，不修改 mcp/**、lib/**、.ref/**；只输出到 stdout。

import { readFileSync, readdirSync, existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, '..', '..');

/** 期望基线（WP0.5 冻结口径；与 docs/RUST-MIGRATION-PHASE0-PLAN.md 一致）。 */
export const EXPECTED = Object.freeze({ ours: 100, bsk: 55 });

const PATHS = Object.freeze({
  bskSchemaDir: join(ROOT, '.ref', 'bsk-0.6.0-src', 'crates', 'bsk-protocol', 'schema'),
  bskMethodRs: join(ROOT, '.ref', 'bsk-0.6.0-src', 'crates', 'bsk-protocol', 'src', 'method.rs'),
  bskToolsRs: join(ROOT, '.ref', 'bsk-0.6.0-src', 'crates', 'bsk-cli', 'src', 'cli', 'mcp', 'tools.rs'),
  toolMethods: join(ROOT, 'mcp', 'tool-methods.mjs'),
  tools: join(ROOT, 'mcp', 'tools.mjs'),
  toolPolicy: join(ROOT, 'mcp', 'tool-policy.mjs'),
  approvalGrades: join(ROOT, 'mcp', 'approval-grades.mjs'),
  schemas: join(ROOT, 'lib', 'schemas.mjs'),
  methodCatalog: join(ROOT, 'lib', 'method-catalog.mjs'),
});

// ---------------------------------------------------------------------------
// 归一化
// ---------------------------------------------------------------------------

/**
 * 工具/方法名归一化：小写，`_` 与 `.` 都折叠成 `-`。
 * 例：get_html / get-html / tool.get_html → `get-html`；session.start → `session-start`。
 */
export function normalizeName(name) {
  return String(name).trim().toLowerCase().replace(/[_.]/g, '-');
}

/**
 * 参数名归一化：camelCase / kebab-case / snake_case 统一成 snake_case。
 * 例：maxTokens → max_tokens；max-tokens → max_tokens；max_tokens 不变。
 */
export function normalizeParam(name) {
  return String(name)
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/-/g, '_')
    .toLowerCase();
}

/** 去重排序，便于稳定输出（报告可 diff）。 */
function sortedUnique(list) {
  return [...new Set(list)].sort();
}

// ---------------------------------------------------------------------------
// 命名差异显式登记（每条都必须有理由；这是判断"是否超集"的关键，不能靠模糊匹配）
// ---------------------------------------------------------------------------

/**
 * BSK 工具名（归一化）→ 我方协议方法。
 * 只登记**语义等价但命名不同**的项；其余靠 normalizeName 精确匹配或 family 前缀族匹配。
 */
export const METHOD_ALIASES = Object.freeze({
  'tab-create': {
    methods: ['tab.new'],
    reason: 'BSK wire 是 tool.tab_create，我方协议对应方法是 tab.new（创建标签页，语义一致，命名不同）',
  },
  'screenshot-full-page': {
    methods: ['screenshot'],
    reason: 'BSK 把整页截图做成独立方法 tool.screenshot_full_page；我方用 screenshot 的 fullPage 参数表达同一能力（参数级对应）',
  },
  'record-await': {
    methods: ['record.status'],
    reason:
      'BSK tool.record_await 等待录制步骤完成；我们的 MCP browser_record_await 用 record.status 轮询实现同一等待语义（timeout_ms 由工具本地消费）',
  },
});

/**
 * BSK 55 个 schema 里不对应独立 wire 方法、只是共享参数类型定义的两项。
 * 判定依据：method.rs 的 wire 方法表里没有 `tool.<name>`。
 */
export const DEFINITION_ONLY_COVERAGE = Object.freeze({
  'dialog-handle': {
    methods: ['dialog.accept', 'dialog.dismiss', 'dialog.handle'],
    reason: 'DialogHandleParams 是 tool.dialog_accept / tool.dialog_dismiss 的共享参数类型；我方 dialog.accept/dismiss/handle 三个方法覆盖',
  },
  'record-await': {
    methods: ['record.status'],
    reason:
      'RecordAwaitParams 在 BSK 里是录制等待参数类型；我方没有 record.await wire 方法，用 record.status 轮询（MCP browser_record_await）实现同一等待语义',
  },
  operation: {
    methods: ['operation.await', 'operation.cancel'],
    reason: 'OperationParams 是 tool.operation_await / tool.operation_cancel 的共享参数类型；我方 operation.await/cancel 覆盖',
  },
});

/**
 * 缺参分桶：BSK 独有、我方协议面没有对应概念的策略字段（不是"漏抄"，是能力差异）。
 * 这些要在 MCP-SURFACE.md 里作为"参数面超集还差什么"的具体项列出。
 */
/**
 * 工具本地参数：BSK 参数在两个系统里都是"工具层直接消费、不进协议"，但工具名/参数集合不同
 * 导致按协议参数面比对时被误判为缺口。登记后归入 `tool-local` 桶并附带原因。
 * 结构：归一化 BSK 工具名 → { 参数: 原因 }
 */
export const TOOL_LOCAL_PARAMS = Object.freeze({
  'record-await': {
    timeout_ms: 'browser_record_await 的 timeout_ms 是工具本地轮询预算（直接消费，不转发协议）；语义与 BSK 一致',
  },
  record_await: {
    timeout_ms: 'browser_record_await 的 timeout_ms 是工具本地轮询预算（直接消费，不转发协议）；语义与 BSK 一致',
  },
});

export const BSK_POLICY_PARAMS = Object.freeze({
  context_id: 'BSK target/严格策略的合作上下文令牌；我方协议面没有该参数，协作靠 cooperate.sync + session 控制承担',
  observation_id: 'BSK target/严格策略的一次性观察基线令牌；我方协议面无对应参数',
  expect: 'BSK 动作前事实校验（ActionExpectation[]）；我方协议面无对应参数（没有"动作前 expect 断言"这一层）',
  depends_on: 'BSK 目标策略的依赖观察区域；我方协议面无对应参数',
});

/** 信封字段：MCP 层由统一 session 参数注入，不属于单个工具的业务入参面。 */
export const MCP_ENVELOPE_PARAMS = Object.freeze({
  session_id: '信封：MCP 用统一 session 参数绑定会话（sessionId 由工具内部注入）',
  tab_id: '信封：默认绑定会话当前 tab；需要显式选择时用 browser_tabs / browser_tab_select',
});

/**
 * 协议层信封字段：部分 METHOD_SCHEMAS 没显式声明 sessionId/tabId，但它们在 REQUEST_ENVELOPE_KEYS
 * （lib/method-catalog.mjs）里由 frame 层统一注入，因此不能算"参数缺失"。
 */
export const BSK_PROTOCOL_ENVELOPE_PARAMS = Object.freeze({
  session_id: '协议信封：sessionId 由 REQUEST_ENVELOPE_KEYS 在 frame 层注入（若 schema 未显式声明仍可用）',
  tab_id: '协议信封：tabId 绑定会话当前 tab，由 frame 层注入',
});

/** 我方协议信封别名：协议 schema 里同时有 `session` 与 `sessionId`，属于信封别名，不计入"我方多出的业务参数"。 */
export const OUR_ENVELOPE_ALIASES = Object.freeze(['session']);

/**
 * 参数命名差异（同一语义、不同名字）。只在核对过双方 schema 后登记；每条都要写理由。
 * 结构：BSK 工具名（归一化）→ { BSK 参数: { our, note } }
 */
export const PARAM_RENAMES = Object.freeze({
  'dialog-dismiss': {
    dialog_id: { our: 'id', note: '我方 dialog.dismiss 用 id 指定对话框（METHOD_SCHEMAS.dialog.dismiss.id）' },
  },
  'operation-await': {
    operation_id: { our: 'id', note: '我方 operation.await 用 id 命名挂起操作（METHOD_SCHEMAS.operation.await.id）' },
    wait_ms: { our: 'timeout_ms', note: '我方 operation.await 用 timeoutMs 表达等待预算' },
  },
  'operation-cancel': {
    operation_id: { our: 'id', note: '我方 operation.cancel 用 id 命名挂起操作（METHOD_SCHEMAS.operation.cancel.id）' },
    wait_ms: { our: 'timeout_ms', note: 'BSK OperationParams.wait_ms ↔ 我方 operation.cancel 的 timeoutMs' },
  },
  // 共享定义 OperationParams 覆盖 operation.await + operation.cancel，两条 rename 都要合并进去。
  operation: {
    operation_id: { our: 'id', note: 'BSK OperationParams 的 operation_id ↔ 我方 operation.await/cancel 的 id' },
    wait_ms: { our: 'timeout_ms', note: 'BSK OperationParams 的 wait_ms ↔ 我方 operation.await 的 timeoutMs' },
  },
  'wait-ms': {
    duration_ms: { our: 'ms', note: '我方协议 wait-ms 用 ms（MCP 工具 browser_wait_ms 也用 ms）' },
  },
  cooperate: {
    control_policy: { our: 'policy', note: '我方 cooperate.sync 用 policy 表达控制策略' },
  },
  emulate: {
    off: { our: 'reset', note: '我方 emulate 用 reset 关闭仿真，语义与 BSK off 一致' },
  },
  'request-help': {
    prompt: { our: 'reason', note: '我方 request-help 用 reason 表达"要用户做什么"（MCP 工具名 browser_assist_request_help）' },
    completion_criteria: { our: 'criteria', note: 'BSK completion_criteria ↔ 我方 criteria（runtime 既用于浮层文案，也用于自动完成判定）' },
  },
  'session-start': {
    browser_instance_id: { our: 'browser', note: '我方 session.start 用 browser 选择浏览器实例（按名称/实例 id 匹配）' },
    focused: { our: 'focus', note: '我方 session.start 用 focus 表达"新窗口是否置前"（BSK focused 同义）' },
  },
  'dialog-accept': {
    dialog_id: { our: 'id', note: '我方 dialog.accept 用 id 指定对话框（METHOD_SCHEMAS.dialog.accept.id，round 42 补齐）' },
    text: { our: 'text', note: '同名：我方 dialog.accept 已支持 prompt 文本（text）' },
  },
  'tab-create': {
    active: { our: 'focus', note: '我方 tab.new 用 focus 表达"新标签页是否在前台"（BSK active 同义）' },
  },
  fill: {
    clear_before: { our: 'no_clear', note: '极性取反：BSK clear_before=true ↔ 我方 no_clear=false' },
  },
});

/**
 * 仅 MCP 入参面生效的命名差异（协议层没有同名参数，但 MCP 工具层统一入参覆盖了）。
 * 结构：BSK 工具名（归一化）→ { BSK 参数: { our, note } }
 */
export const MCP_RENAMES = Object.freeze({
  record_await: {
    timeout_ms: { our: 'timeout_ms', note: 'browser_record_await 的 timeout_ms 是工具本地等待预算（直接消费，不转发协议）' },
  },
  'dialog-dismiss': {
    text: { our: 'text', note: 'MCP browser_dialog 的 text 入参同时服务 accept/dismiss（dismiss 时忽略文本，语义无差异）' },
  },
  click: {
    capture_id: { our: 'capture', note: 'MCP browser_click 的 capture_id 路由到 click-point.capture（条件路由）' },
    image_x: { our: 'imageX', note: 'MCP browser_click 的 image_x 路由到 click-point.imageX' },
    image_y: { our: 'imageY', note: 'MCP browser_click 的 image_y 路由到 click-point.imageY' },
  },
  'record-await': {
    timeout_ms: {
      our: 'timeout_ms',
      note: 'browser_record_await 的 timeout_ms 是**工具本地**轮询预算（最长等多久），直接消费、不转发协议；语义与 BSK 一致',
    },
  },
  'dialog-accept': {
    dialog_id: {
      our: 'id',
      note: 'MCP 的 browser_dialog 用统一 id 入参并原样转发：rpc(method, { session, id, text })（mcp/tools-debug-b.mjs）；但 METHOD_SCHEMAS.dialog.accept 未声明 id',
    },
  },
  'dialog-handle': {
    dialog_id: {
      our: 'id',
      note: 'MCP 的 browser_dialog 用统一 id 入参（accept/dismiss 共用）；dialog.handle 方法本身不带 id',
    },
  },
  'tab-create': {
    active: {
      our: 'no_focus',
      note: '极性取反：BSK active=true ↔ MCP browser_tab_new 的 no_focus=false（工具内部换算）',
    },
  },
});

/**
 * 参数形态差异：BSK 用嵌套对象，我方用扁平字段（或反过来）。
 * 结构：BSK 工具名 → { BSK 参数: note }
 */
export const PARAM_SHAPES = Object.freeze({
  // round 57：BSK controller {name,project,color} 嵌套对象 ↔ 我方扁平 agentName/project/controllerColor
  'session-start': {
    controller: '形态差异：我方协议用扁平 agentName/project/controllerColor 表达（CLI --agent-name/--project/--controller-color）',
  },
  // round 57：BSK dialog_id 是"按 id 定位对话框"；我方 dialog.handle 用 accept/dismiss/promptText
  // 选择动作并处理当前挂起对话框，指定 id 时用 dialog.accept/dialog.dismiss（两者都有 id）。
  'dialog-handle': {
    dialog_id: '形态差异：dialog.handle 用动作选择（accept/dismiss/promptText）处理当前挂起对话框；指定 id 时用 dialog.accept/dialog.dismiss（两者都有 id）',
  },
  // round 36/43：BSK click 的截图坐标参数在我方是**另一个方法** click-point（capture/imageX/imageY）；
  // MCP 的 browser_click 会按参数是否存在路由到 click-point，所以是"形态/路由差异"而非缺口。
  click: {
    capture_id: '我方 click 的 capture_id/image_x/image_y 路由到 click-point 的 capture/imageX/imageY（MCP 层 paramOverrides + 条件路由，见 tests/unit/mcp-click-point.test.mjs）',
    image_x: '同上：坐标点击走 click-point.imageX',
    image_y: '同上：坐标点击走 click-point.imageY',
  },
  emulate: {
    overrides: 'BSK 用 overrides 嵌套对象承载 viewport/userAgent/acceptLanguage/platform；我方 emulate 协议 schema 直接声明这四个扁平字段',
  },
  // round 57：以下 5 条只影响 MCP 入参面（协议层已覆盖），归类为"工具/CLI 传输形态差异"。
  download: {
    ref: 'MCP browser_download 走 CLI（downloadCommand）：目标由 target 解析成 ref/selector',
    selector: '同上：target 解析后传给 CLI 的 ref/selector',
    timeout_ms: 'MCP 无 per-call timeout，由工具策略超时兜底（CLI 面有 --timeout）',
  },
  upload: {
    mode: 'MCP browser_upload 走 CLI：--mode 由工具参数 target/files 组合后传 CLI',
    ref: '目标由 target 解析成 ref/selector',
    selector: '同上：target 解析后传给 CLI',
    timeout_ms: 'MCP 无 per-call timeout，由工具策略超时兜底（CLI 面有 --timeout）',
  },
  screenshot: {
    ref: 'browser_screenshot 用 target/selector 表达截图目标，ref 通过 target 传入',
  },
  'screenshot-full-page': {
    timeout_ms: '整页截图由工具策略超时兜底（协议 screenshot 无 timeoutMs）',
  },
});

/**
 * 按参数名生效的补充说明（对所有工具生效，避免每条都重复登记）。
 */
export const BLOCKED_PARAM_NOTES = Object.freeze({
  'tab-borrow': {
    confirm: 'tab.borrow 在 TS 扩展里是 E_NOT_IMPLEMENTED（借用需要浮层与所有权状态机），confirm 无执行路径',
  },
  cooperate: {
    max_tokens: 'cooperate.sync 返回的是协作状态投影，没有 token 预算概念；加 maxTokens 只能截断字符串，属假实现',
  },
  network: {
    max_text_chars: '我方 network 面只暴露 performance resource timing（没有响应体文本）；不捕获 body 就没有 max_text_chars 的语义',
  },
});
export const GLOBAL_PARAM_NOTES = Object.freeze({
  timeout_ms: 'BSK 每个动作都有独立 timeout_ms；我方只有部分方法有 waitTimeoutMs，其余由工具策略超时兜底（见 mcp/tool-policy.mjs TOOL_TIMEOUTS）',
  wait_until: 'BSK 的导航等待条件（load/domcontentloaded/networkidle 等）；我方 navigate/navigate_back/navigate_forward/reload 没有 waitUntil 参数',
  text: '仅 accept/prompt 需要文本：dismiss 不需要 text（BSK dialog_dismiss 带 text 时我方忽略，语义无差异）',
  modifiers: 'BSK 动作可带修饰键（alt/ctrl/meta/shift）；我方 click/hover/press 协议 schema 没有 modifiers 参数',
  hard: 'BSK reload 支持 hard 硬刷新；我方 reload 只有 timeoutMs',
  hold_ms: 'BSK press 可按住指定毫秒；我方 press 没有 holdMs',
  settle_ms: 'BSK hover 可等待页面稳定指定毫秒；我方 hover 没有 settleMs',
});

/**
 * 缺参的补充说明（归入 gap 桶，但给出为什么 BSK 有、我方没有/换名的解释）。
 * 结构：BSK 工具名 → { BSK 参数: note }
 */
export const PARAM_NOTES = Object.freeze({
  'dialog-accept': {
    dialog_id: 'BSK 允许用 dialog_id 精确指定对话框；我方 dialog.accept 只带 text（只处理当前挂起对话框），dialog.dismiss 才有 id',
  },
  'dialog-handle': {
    dialog_id: '同 dialog_accept：我方 dialog.handle 用 accept/dismiss/promptText 判定，不带对话框 id',
  },
  'get-html': {
    max_bytes: 'BSK 的 HTML 转储可截断到 max_bytes；我方 get-html schema 没有 maxBytes（工具层也无此入参）',
  },
  'tab-borrow': {
    confirm: 'BSK tab.borrow 有 confirm 布尔；我方 tab.borrow 只有 confirmationTimeoutMs，没有显式 confirm',
  },
  cooperate: {
    max_tokens: 'BSK cooperate 可限制返回的 token 预算；我方 cooperate.* 方法没有该参数',
  },
  'screenshot-full-page': {
    timeout_ms: '整页截图在 BSK 有独立 timeout_ms；我方 screenshot 协议 schema 无 timeoutMs（外层用工具策略超时兜底）',
  },
  'wait-for-element': {
    poll_ms: 'BSK 可指定轮询间隔；我方 wait-for-element 没有 pollMs',
  },
  select: {
    values: 'BSK 的 select 支持多选（values 数组）；我方 select 协议 schema 只有单值 value（MCP 工具 browser_select 也只有 value）',
  },
  click: {
    capture_id: 'BSK 的 visual-ref 截图捕获 id（配合 image_x/image_y 像素坐标点击）；我方 click 没有视觉坐标/捕获路径，只有 ref/selector/text/stableRef',
    image_x: '同上：BSK click 支持按截图像素坐标点击；我方没有',
    image_y: '同上：BSK click 支持按截图像素坐标点击；我方没有',
  },
  'dialog-dismiss': {
    text: 'BSK dialog_dismiss 参数里带 text（与 accept 共享 DialogHandleParams）；我方 dialog.dismiss 只有 id',
  },
});

/**
 * extra_in_ours 的补充归类：BSK 有对应 wire 方法但不在 tool_*_params.json 里的（命名/分层不同）。
 */
export const EXTRA_BSK_WIRE_ALIASES = Object.freeze({
  status: { bsk: 'system.status', note: 'BSK system.status（system schema）↔ 我方协议方法 status（browser_status 工具）' },
  browsers: { bsk: 'browser.list', note: 'BSK browser.list（system schema）↔ 我方协议方法 browsers' },
  ledger: { bsk: 'ledger.request', note: 'BSK ledger.request ↔ 我方工具 browser_ledger（工具内部走本地 CLI）' },
  'pair-create': { bsk: 'local_auth.*', note: 'BSK 把配对放在 local_auth.* 方法族（pair/devices/revoke/rotate），我方是 pair.* 方法族' },
});

// ---------------------------------------------------------------------------
// 读取 BSK 0.6.0
// ---------------------------------------------------------------------------

function fail(message) {
  const error = new Error(message);
  error.code = 'MCP_SURFACE_INPUT';
  throw error;
}

function readText(path, label) {
  if (!existsSync(path)) fail('缺少输入：' + label + '（' + path + '）');
  return readFileSync(path, 'utf8');
}

function readJson(path, label) {
  const text = readText(path, label);
  try {
    return JSON.parse(text);
  } catch (error) {
    fail('无法解析 ' + label + '：' + error.message);
  }
}

/**
 * 从 method.rs 解析 BSK 的 wire 方法清单。
 * method.rs 的宏臂形态固定为 `Variant => ("wire.name", ParamsType, ResultType),`。
 */
export function parseBskWireNames(methodRsText) {
  const names = [];
  const pattern = /=>\s*\("([^"]+)"\s*,/g;
  let match;
  while ((match = pattern.exec(methodRsText)) !== null) names.push(match[1]);
  return sortedUnique(names);
}

/**
 * 从 bsk-cli 的 tools.rs 解析 BSK 真正的 MCP 工具名（`BASE_TOOL_NAMES` 常量）。
 * 这是"BSK 的 MCP 工具面只有 11 个 action 工具"这一结论的直接证据来源。
 */
export function parseBskMcpToolNames(toolsRsText) {
  const match = /BASE_TOOL_NAMES:\s*\[&str;\s*(\d+)\]\s*=\s*\[([\s\S]*?)\];/.exec(toolsRsText);
  if (!match) return { declared: null, names: [] };
  const names = [...match[2].matchAll(/"([^"]+)"/g)].map((item) => item[1]);
  return { declared: Number(match[1]), names };
}

/**
 * 读取 BSK 55 个 tool_*_params.json。
 * @returns {{ entries:Array, wireNames:Array, toolMethodNames:Array, mcpTools:object }}
 */
export function loadBskSurface() {
  const wireNames = parseBskWireNames(readText(PATHS.bskMethodRs, 'BSK method.rs'));
  const toolMethodNames = wireNames.filter((name) => name.startsWith('tool.')).map((name) => name.slice('tool.'.length));
  const toolMethodSet = new Set(toolMethodNames);
  const mcpTools = existsSync(PATHS.bskToolsRs)
    ? parseBskMcpToolNames(readText(PATHS.bskToolsRs, 'BSK cli/mcp/tools.rs'))
    : { declared: null, names: [] };

  if (!existsSync(PATHS.bskSchemaDir)) fail('缺少输入：BSK schema 目录（' + PATHS.bskSchemaDir + '）');
  const files = readdirSync(PATHS.bskSchemaDir).filter((name) => /^tool_.*_params\.json$/.test(name)).sort();
  if (files.length === 0) fail('BSK schema 目录下没有 tool_*_params.json');

  const entries = files.map((file) => {
    const schema = readJson(join(PATHS.bskSchemaDir, file), file);
    const name = file.replace(/^tool_/, '').replace(/_params\.json$/, '');
    const properties = schema.properties && typeof schema.properties === 'object' ? schema.properties : {};
    return {
      name,
      key: normalizeName(name),
      file,
      title: schema.title || null,
      wireMethod: toolMethodSet.has(name) ? 'tool.' + name : null,
      // 55 里有 2 个是共享参数类型定义，不对应独立方法（dialog_handle / operation）。
      definitionOnly: !toolMethodSet.has(name),
      params: Object.keys(properties).map(normalizeParam).sort(),
      required: (Array.isArray(schema.required) ? schema.required : []).map(normalizeParam).sort(),
      propertyTypes: Object.fromEntries(
        Object.entries(properties).map(([param, definition]) => [normalizeParam(param), definition && definition.type ? definition.type : null])
      ),
    };
  });

  return { entries, wireNames, toolMethodNames, mcpTools };
}

// ---------------------------------------------------------------------------
// 读取我方（MCP 工具面 + 协议参数面）
// ---------------------------------------------------------------------------

/**
 * 读取我方 95 个 MCP 工具与 165 个协议方法。
 * @returns {{ tools:Array, methods:Array, methodSchemas:object, toolMethods:object }}
 */
export async function loadOurs() {
  const [{ TOOL_METHODS }, toolModule, schemaModule, catalogModule, policyModule, gradeModule] = await Promise.all([
    import(pathToFileURL(PATHS.toolMethods).href),
    import(pathToFileURL(PATHS.tools).href),
    import(pathToFileURL(PATHS.schemas).href),
    import(pathToFileURL(PATHS.methodCatalog).href),
    import(pathToFileURL(PATHS.toolPolicy).href),
    import(pathToFileURL(PATHS.approvalGrades).href),
  ]);

  const tools = toolModule.createBrowserTools({});
  const methodSchemas = schemaModule.METHOD_SCHEMAS || {};
  const methods = Array.isArray(catalogModule.METHOD_NAMES) ? [...catalogModule.METHOD_NAMES] : [];

  const toolNames = tools.map((tool) => tool && tool.name).filter(Boolean);
  const mappedNames = Object.keys(TOOL_METHODS);

  const rows = tools.map((tool) => {
    const mapping = TOOL_METHODS[tool.name];
    const mappedMethods = Array.isArray(mapping) ? [...mapping] : [];
    const schema = tool.inputSchema && typeof tool.inputSchema === 'object' ? tool.inputSchema : null;
    const properties = schema && schema.properties && typeof schema.properties === 'object' ? schema.properties : null;
    // 工具对象本身不带 methods；policyFor 需要它，按 mcp/server.mjs 的装饰口径临时挂上。
    const decorated = { ...tool, methods: mappedMethods };
    const policy = policyModule.policyFor(tool.name, decorated);
    const grade = policy ? gradeModule.approvalGradeFor(policy) : null;
    return {
      name: tool.name,
      methods: mappedMethods,
      methodKeys: sortedUnique(mappedMethods.map(normalizeName)),
      mcpParams: properties ? Object.keys(properties).map(normalizeParam).sort() : ['unknown'],
      mcpParamsKnown: Boolean(properties),
      mcpParamsSource: properties ? 'mcp/tools-*.mjs#inputSchema' : 'unknown（工具未提供可解析 inputSchema.properties）',
      required: schema && Array.isArray(schema.required) ? schema.required.map(normalizeParam).sort() : [],
      tier: policy ? policy.tier : 'unknown',
      approval: policy ? policy.approvalRequired : null,
      approvalGrade: grade ? grade.grade : 'unknown',
    };
  });

  return { tools: rows, methods, methodSchemas, toolMethods: TOOL_METHODS, toolNames, mappedNames };
}

// ---------------------------------------------------------------------------
// 覆盖判定
// ---------------------------------------------------------------------------

/**
 * 把 BSK 工具名解析到我方协议方法。
 * 判定顺序：共享定义 → 精确同名 → 显式 alias → family 前缀族 → 未命中。
 */
export function resolveBskMethods(bskEntry, ctx) {
  const key = bskEntry.key;

  if (bskEntry.definitionOnly) {
    const definition = DEFINITION_ONLY_COVERAGE[key];
    return {
      match: definition ? 'definition-only' : 'missing',
      methods: definition ? [...definition.methods] : [],
      reason: definition ? definition.reason : 'BSK 共享参数类型，我方无对应方法',
      family: null,
    };
  }

  if (ctx.methodByKey.has(key)) {
    return { match: 'exact', methods: [...ctx.methodByKey.get(key)], reason: '归一化后同名（snake/kebab/dot 折叠）', family: null };
  }

  const alias = METHOD_ALIASES[key];
  if (alias) {
    return { match: 'alias', methods: [...alias.methods], reason: alias.reason, family: null };
  }

  const family = ctx.methodKeys.filter((candidate) => candidate.startsWith(key + '-'));
  if (family.length) {
    return {
      match: 'family',
      methods: family.flatMap((candidate) => ctx.methodByKey.get(candidate)),
      reason: 'BSK 用单个 action 方法承载多个动作；我方拆成前缀族（' + family.join(', ') + '）',
      family,
    };
  }

  return { match: 'missing', methods: [], reason: '我方协议方法集合里没有同名/别名/前缀族对应物', family: null };
}

/**
 * 参数层比对：BSK params 为左集，我方 params 为右集。
 * 缺参按 envelope / dispatch / renamed / shape / bsk-policy / gap 六桶分类，
 * 让"MCP 层没暴露"和"协议层都没有"能分开看。
 */
export function diffParams(bskParams, ourParams, options = {}) {
  const { envelope = null, renames = null, shapes = null, notes = null, dispatchAction = false, toolLocal = null } = options;
  const bskSet = new Set(bskParams.map(normalizeParam));
  const ourSet = new Set(ourParams.map(normalizeParam));
  const missing = [];
  for (const param of bskSet) {
    if (ourSet.has(param)) continue;
    if (envelope && envelope[param]) {
      missing.push({ name: param, bucket: 'envelope', note: envelope[param] });
      continue;
    }
    if (dispatchAction && param === 'action') {
      missing.push({ name: param, bucket: 'dispatch', note: 'BSK 用 action 选择子动作；我方把每个动作拆成独立方法（方法名即动作），无需 action 参数' });
      continue;
    }
    if (toolLocal && toolLocal[param]) {
      missing.push({ name: param, bucket: 'tool-local', note: toolLocal[param] });
      continue;
    }
    if (renames && renames[param]) {
      const rename = renames[param];
      const renamedHit = ourSet.has(normalizeParam(rename.our));
      missing.push({
        name: param,
        bucket: renamedHit ? 'renamed' : 'gap',
        note: renamedHit ? '我方同名语义参数是 ' + rename.our + '：' + rename.note : '我方期望 ' + rename.our + ' 但未找到：' + rename.note,
        ourName: rename.our,
      });
      continue;
    }
    if (shapes && shapes[param]) {
      missing.push({ name: param, bucket: 'shape', note: shapes[param] });
      continue;
    }
    if (BSK_POLICY_PARAMS[param]) {
      missing.push({ name: param, bucket: 'bsk-policy', note: BSK_POLICY_PARAMS[param] });
      continue;
    }
    missing.push({
      name: param,
      bucket: 'gap',
      note: (notes && notes[param]) || GLOBAL_PARAM_NOTES[param] || 'BSK 有、我方无，且不属于信封/派发/改名/形态/策略字段',
    });
  }
  const envelopeAliases = OUR_ENVELOPE_ALIASES.filter((alias) => ourSet.has(alias));
  const oursOnly = [...ourSet].filter((param) => !bskSet.has(param) && !OUR_ENVELOPE_ALIASES.includes(param)).sort();
  const byBucket = (bucket) => missing.filter((row) => row.bucket === bucket).length;
  return {
    missing,
    oursOnly,
    envelopeAliases,
    counts: {
      bsk: bskSet.size,
      ours: ourSet.size,
      covered: bskSet.size - missing.length,
      missing: missing.length,
      envelope: byBucket('envelope'),
      dispatch: byBucket('dispatch'),
      renamed: byBucket('renamed'),
      shape: byBucket('shape'),
      bskPolicy: byBucket('bsk-policy'),
      toolLocal: byBucket('tool-local'),
      gap: byBucket('gap'),
    },
  };
}

// ---------------------------------------------------------------------------
// 报告生成
// ---------------------------------------------------------------------------

function sumBy(rows, pick) {
  return rows.reduce((total, row) => total + (pick(row) || 0), 0);
}

export async function buildReport({ now = () => new Date().toISOString() } = {}) {
  const bskSurface = loadBskSurface();
  const ours = await loadOurs();

  // 我方协议方法索引（归一化名 → 原始方法名列表）。
  const methodByKey = new Map();
  for (const method of ours.methods) {
    const key = normalizeName(method);
    if (!methodByKey.has(key)) methodByKey.set(key, []);
    methodByKey.get(key).push(method);
  }
  const methodKeys = [...methodByKey.keys()].sort();
  const ctx = { methodByKey, methodKeys };

  // 我方 MCP 暴露层索引。
  const mappedMethodSet = new Set();
  const mappedMethodTools = new Map();
  for (const tool of ours.tools) {
    for (const method of tool.methods) {
      const key = normalizeName(method);
      mappedMethodSet.add(key);
      if (!mappedMethodTools.has(key)) mappedMethodTools.set(key, []);
      mappedMethodTools.get(key).push(tool.name);
    }
  }

  const checks = [];
  const addCheck = (code, ok, message) => checks.push({ code, ok, message });

  addCheck('tool-methods-count', ours.tools.length === EXPECTED.ours, 'MCP 工具数 = ' + ours.tools.length + '（期望 ' + EXPECTED.ours + '）');
  addCheck('bsk-schema-count', bskSurface.entries.length === EXPECTED.bsk, 'BSK tool_*_params.json 数 = ' + bskSurface.entries.length + '（期望 ' + EXPECTED.bsk + '）');
  addCheck(
    'tool-method-map-complete',
    ours.toolNames.length === ours.mappedNames.length && ours.toolNames.every((name) => Object.prototype.hasOwnProperty.call(ours.toolMethods, name)),
    'TOOL_METHODS 键集与 createBrowserTools() 工具名集合一致（' + ours.mappedNames.length + ' 键 / ' + ours.toolNames.length + ' 工具）'
  );
  addCheck('tool-name-unique', new Set(ours.toolNames).size === ours.toolNames.length, 'MCP 工具名无重复');
  addCheck(
    'method-map-known',
    ours.tools.every((tool) => tool.methods.every((method) => methodByKey.has(normalizeName(method)))),
    '每个 MCP 工具映射的协议方法都存在于 METHOD_NAMES（' + ours.methods.length + ' 个方法）'
  );
  addCheck(
    'mcp-params-known',
    ours.tools.every((tool) => tool.mcpParamsKnown),
    '每个 MCP 工具都有可读 inputSchema.properties'
  );

  // 无协议方法的 MCP 工具（本地工具）用"工具短名"参与覆盖判定，例如 browser_wait_ms → wait-ms。
  const shortNameTools = new Map();
  for (const tool of ours.tools) {
    if (tool.methods.length) continue;
    const shortName = normalizeName(tool.name.replace(/^browser_/, ''));
    if (!shortNameTools.has(shortName)) shortNameTools.set(shortName, []);
    shortNameTools.get(shortName).push(tool);
  }

  const bskRows = [];
  const paramGaps = [];
  for (const entry of bskSurface.entries) {
    const resolution = resolveBskMethods(entry, ctx);

    // 协议参数面：解析到的我方方法的 METHOD_SCHEMAS 属性并集。
    const protocolParamSet = new Set();
    const schemalessMethods = [];
    for (const method of resolution.methods) {
      const schema = ours.methodSchemas[method];
      if (schema && schema.properties && typeof schema.properties === 'object') {
        for (const param of Object.keys(schema.properties)) protocolParamSet.add(normalizeParam(param));
      } else if (!mappedMethodSet.has(normalizeName(method))) {
        schemalessMethods.push(method);
      }
    }

    // MCP 入参面：解析到的我方方法所对应的 MCP 工具 inputSchema 并集；
    // 方法集为空时退回"工具短名"匹配（无协议方法的本地工具）。
    const mcpParamSet = new Set();
    const mcpTools = [];
    const addTool = (tool) => {
      if (!tool || mcpTools.includes(tool.name)) return;
      mcpTools.push(tool.name);
      if (tool.mcpParamsKnown) for (const param of tool.mcpParams) mcpParamSet.add(param);
    };
    for (const method of resolution.methods) {
      const key = normalizeName(method);
      if (!mappedMethodSet.has(key)) continue;
      for (const tool of ours.tools) {
        if (tool.methods.some((candidate) => normalizeName(candidate) === key)) addTool(tool);
      }
    }
    for (const tool of shortNameTools.get(entry.key) || []) addTool(tool);

    const paramOptions = {
      renames: PARAM_RENAMES[entry.key] || null,
      shapes: PARAM_SHAPES[entry.key] || null,
      notes: PARAM_NOTES[entry.key] || null,
      dispatchAction: resolution.match === 'family',
      toolLocal: TOOL_LOCAL_PARAMS[entry.key] || null,
    };
    const protocolDiff = diffParams(entry.params, [...protocolParamSet], {
      ...paramOptions,
      envelope: BSK_PROTOCOL_ENVELOPE_PARAMS,
    });
    const mcpDiff = diffParams(entry.params, [...mcpParamSet], {
      ...paramOptions,
      renames: Object.assign({}, PARAM_RENAMES[entry.key] || {}, MCP_RENAMES[entry.key] || {}),
      envelope: MCP_ENVELOPE_PARAMS,
    });

    const row = {
      name: entry.name,
      key: entry.key,
      file: entry.file,
      title: entry.title,
      wireMethod: entry.wireMethod,
      definitionOnly: entry.definitionOnly,
      params: entry.params,
      required: entry.required,
      match: resolution.match,
      matchReason: resolution.reason,
      family: resolution.family,
      ourMethods: resolution.methods,
      mcpExposed: mcpTools.length > 0,
      mcpTools: mcpTools.sort(),
      protocolParams: [...protocolParamSet].sort(),
      mcpParams: [...mcpParamSet].sort(),
      schemalessMethods: sortedUnique(schemalessMethods),
      protocolParamDiff: protocolDiff,
      mcpParamDiff: mcpDiff,
    };
    bskRows.push(row);
    if (protocolDiff.missing.length || resolution.match === 'missing') paramGaps.push(row);
  }

  // missing_in_ours：BSK 有、我方协议方法集合没有的方法级缺口。
  const missingInOurs = bskRows.filter((row) => row.match === 'missing').map((row) => row.name);
  // mcp_not_exposed：协议方法存在，但我方 MCP 工具面没有入口。
  const mcpNotExposed = bskRows.filter((row) => row.match !== 'missing' && !row.mcpExposed).map((row) => row.name);

  // 参数缺口按"参数名"聚合（协议对协议口径），去重后给出受影响工具，便于文档/Phase 2 排期。
  const gapIndex = new Map();
  for (const row of bskRows) {
    for (const item of row.protocolParamDiff.missing) {
      if (!gapIndex.has(item.name)) {
        gapIndex.set(item.name, { name: item.name, bucket: item.bucket, note: item.note, ourName: item.ourName || null, tools: [] });
      }
      gapIndex.get(item.name).tools.push(row.name);
    }
  }
  const paramGapIndex = [...gapIndex.values()]
    .map((item) => ({ ...item, tools: sortedUnique(item.tools) }))
    .sort((left, right) => left.name.localeCompare(right.name));

  // extra_in_ours：我方 MCP 工具没有被任何 BSK 工具 schema 覆盖（按映射方法归一化后比对）。
  const coveredMethodKeys = new Set();
  for (const row of bskRows) {
    if (row.match === 'missing') continue;
    for (const method of row.ourMethods) coveredMethodKeys.add(normalizeName(method));
    coveredMethodKeys.add(row.key);
  }
  const bskWireKeys = new Set(bskSurface.wireNames.map(normalizeName));
  const bskWireKeyList = [...bskWireKeys].sort();
  const extraRows = [];
  for (const tool of ours.tools) {
    const methodKeys = tool.methods.map(normalizeName);
    const covered = methodKeys.length
      ? methodKeys.some((key) => coveredMethodKeys.has(key))
      : coveredMethodKeys.has(normalizeName(tool.name.replace(/^browser_/, '')));
    if (covered) continue;

    // 归类：BSK 是否在"协议方法全集（77 个 wire 方法）"里有对应物（不限于 tool.*）。
    let counterpart = null;
    const alias = tool.name === 'browser_ledger'
      ? EXTRA_BSK_WIRE_ALIASES.ledger
      : methodKeys.map((key) => EXTRA_BSK_WIRE_ALIASES[key]).find(Boolean);
    if (alias) {
      counterpart = { kind: 'bsk-wire', bsk: alias.bsk, note: alias.note };
    } else {
      for (const key of methodKeys) {
        const exact = bskWireKeyList.find((wire) => wire === key);
        const family = exact || bskWireKeyList.find((wire) => key.startsWith(wire + '-') || wire.startsWith(key + '-'));
        if (family) {
          counterpart = { kind: 'bsk-wire', bsk: family, note: 'BSK 协议方存在该方法（不是 tool.* 参数 schema），属于 BSK 非工具方法面' };
          break;
        }
      }
    }
    if (!counterpart) counterpart = { kind: 'ours-extension', bsk: null, note: 'BSK 0.6.0 的 wire 方法表里没有对应方法（我方扩展能力）' };

    extraRows.push({
      name: tool.name,
      methods: tool.methods,
      tier: tool.tier,
      approvalGrade: tool.approvalGrade,
      counter: counterpart,
    });
  }
  const extraInOurs = extraRows.map((row) => row.name);
  const extraByCounterpart = {
    'bsk-wire': extraRows.filter((row) => row.counter && row.counter.kind === 'bsk-wire').map((row) => row.name),
    'ours-extension': extraRows.filter((row) => row.counter && row.counter.kind === 'ours-extension').map((row) => row.name),
  };

  const coverage = {
    exact: bskRows.filter((row) => row.match === 'exact').length,
    alias: bskRows.filter((row) => row.match === 'alias').length,
    family: bskRows.filter((row) => row.match === 'family').length,
    'definition-only': bskRows.filter((row) => row.match === 'definition-only').length,
    missing: missingInOurs.length,
  };

  const bucketKeys = ['bsk', 'missing', 'envelope', 'dispatch', 'renamed', 'shape', 'bskPolicy', 'toolLocal', 'gap'];
  const sumParams = (field) => {
    const acc = Object.fromEntries(bucketKeys.map((key) => [key, 0]));
    for (const row of bskRows) {
      for (const key of bucketKeys) acc[key] += row[field].counts[key] || 0;
    }
    return acc;
  };
  const protocolCounts = sumParams('protocolParamDiff');
  const mcpCounts = sumParams('mcpParamDiff');

  // G0-6 的 MCP 部分：计数与不变量绿即 PASS；方法面/参数面有缺口记为 WARN（G0-6 是软门禁）。
  const brokenChecks = checks.filter((check) => !check.ok);
  const gate = {
    id: 'G0-6/mcp-surface',
    status: brokenChecks.length ? 'FAIL' : (missingInOurs.length || protocolCounts.gap ? 'WARN' : 'PASS'),
    hard: false,
    reasons: [
      ...brokenChecks.map((check) => check.code + '：' + check.message),
      ...(missingInOurs.length ? ['missing_in_ours=' + missingInOurs.join(',')] : []),
      ...(protocolCounts.gap ? ['协议面真缺口参数 ' + protocolCounts.gap + ' 处 / 去重 ' + paramGapIndex.filter((item) => item.bucket === 'gap').length + ' 个参数名（见 paramGaps / paramGapIndex）'] : []),
    ],
  };

  const report = {
    generatedAt: now(),
    schema: 'browser-bridge/mcp-surface@1',
    source: {
      toolMethods: 'mcp/tool-methods.mjs (TOOL_METHODS)',
      tools: 'mcp/tools.mjs (createBrowserTools → inputSchema)',
      toolPolicy: 'mcp/tool-policy.mjs (policyFor)',
      approvalGrades: 'mcp/approval-grades.mjs (approvalGradeFor)',
      protocolSchemas: 'lib/schemas.mjs (METHOD_SCHEMAS)',
      methodCatalog: 'lib/method-catalog.mjs (METHOD_NAMES)',
      bskSchemaDir: '.ref/bsk-0.6.0-src/crates/bsk-protocol/schema/tool_*_params.json',
      bskMethodRs: '.ref/bsk-0.6.0-src/crates/bsk-protocol/src/method.rs',
      bskToolsRs: '.ref/bsk-0.6.0-src/crates/bsk-cli/src/cli/mcp/tools.rs',
      bskMethodCount: bskSurface.wireNames.length,
      bskToolMethodCount: bskSurface.toolMethodNames.length,
      bskMcpToolNames: bskSurface.mcpTools.names,
      bskMcpToolNameCount: bskSurface.mcpTools.names.length,
      ourMethodCount: ours.methods.length,
      ourMappedMethodCount: mappedMethodSet.size,
    },
    ours: ours.tools.length,
    bsk: bskSurface.entries.length,
    counts: {
      oursTools: ours.tools.length,
      bskSchemas: bskSurface.entries.length,
      bskToolMethods: bskSurface.toolMethodNames.length,
      bskDefinitionOnly: bskSurface.entries.length - bskSurface.toolMethodNames.length,
      bskWireMethods: bskSurface.wireNames.length,
      bskMcpTools: bskSurface.mcpTools.names.length,
      ourMethods: ours.methods.length,
      ourMappedMethods: mappedMethodSet.size,
    },
    coverage,
    missing_in_ours: missingInOurs,
    mcp_not_exposed: mcpNotExposed,
    extra_in_ours: extraInOurs,
    extraCategorised: extraByCounterpart,
    paramSummary: { protocol: protocolCounts, mcp: mcpCounts },
    paramGapIndex,
    gate,
    checks,
    bskTools: bskRows,
    paramGaps,
    extraTools: extraRows,
    tools: ours.tools,
  };
  return report;
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

function bucketLabel(bucket) {
  if (bucket === 'envelope') return '信封';
  if (bucket === 'tool-local') return '工具本地';
  if (bucket === 'dispatch') return '派发';
  if (bucket === 'renamed') return '改名';
  if (bucket === 'shape') return '形态';
  if (bucket === 'bsk-policy') return 'BSK策略';
  return '真缺口';
}

function renderText(report) {
  const lines = [];
  const push = (line = '') => lines.push(line);

  push('# MCP 工具面冻结校验（WP0.5）');
  push('');
  push('生成时间：' + report.generatedAt);
  push(
    '计数：ours（MCP 工具）=' + report.ours + ' / bsk（tool_*_params.json）=' + report.bsk +
      '；BSK wire 方法 ' + report.counts.bskWireMethods + ' 个，其中 tool.* 方法 ' + report.counts.bskToolMethods +
      ' 个、共享参数类型 ' + report.counts.bskDefinitionOnly + ' 个；BSK 自己的 MCP 工具面只有 ' +
      report.counts.bskMcpTools + ' 个 action 工具（BASE_TOOL_NAMES）' +
      '；我方协议方法 ' + report.counts.ourMethods + ' 个，其中被 MCP 工具映射 ' + report.counts.ourMappedMethods + ' 个'
  );
  push('');
  push('## 1. 覆盖判定');
  push('  exact（归一化同名）      : ' + report.coverage.exact);
  push('  alias（显式语义别名）    : ' + report.coverage.alias);
  push('  family（前缀族）         : ' + report.coverage.family);
  push('  definition-only（共享类型）: ' + report.coverage['definition-only']);
  push('  missing（我方缺失）      : ' + report.coverage.missing + (report.missing_in_ours.length ? ' → ' + report.missing_in_ours.join(', ') : ''));
  push('');
  push('## 2. 参数面（协议对协议 / METHOD_SCHEMAS 口径）');
  const p = report.paramSummary.protocol;
  push('  BSK 参数总数=' + p.bsk + '，覆盖=' + (p.bsk - p.missing) + '，缺=' + p.missing +
    '（真缺口 ' + p.gap + ' / BSK策略 ' + p.bskPolicy + ' / 信封 ' + p.envelope +
    ' / 派发 ' + p.dispatch + ' / 改名 ' + p.renamed + ' / 形态 ' + p.shape + '）');
  const m = report.paramSummary.mcp;
  push('  MCP 入参面口径：缺=' + m.missing + '（真缺口 ' + m.gap + ' / BSK策略 ' + m.bskPolicy + ' / 信封 ' + m.envelope +
    ' / 派发 ' + m.dispatch + ' / 改名 ' + m.renamed + ' / 形态 ' + m.shape + '）');
  push('');
  push('## 3. 逐工具比对表');
  push('  BSK 工具 | wire 方法 | 判定 | 我方方法 | MCP 工具 | 协议缺参 | MCP缺参');
  for (const row of report.bskTools) {
    const gapNames = row.protocolParamDiff.missing
      .filter((item) => item.bucket === 'gap')
      .map((item) => item.name);
    push(
      '  ' + row.name + ' | ' + (row.wireMethod || '(共享类型)') + ' | ' + row.match + ' | ' +
      (row.ourMethods.length ? row.ourMethods.join(', ') : '-') + ' | ' +
      (row.mcpTools.length ? row.mcpTools.join(', ') : (row.mcpExposed ? '-' : '未暴露')) + ' | ' +
      (row.protocolParamDiff.missing.length ? row.protocolParamDiff.missing.map((item) => item.name + '[' + bucketLabel(item.bucket) + ']').join(',') : '0') +
      ' | ' + (row.mcpParamDiff.missing.length ? row.mcpParamDiff.missing.length : '0') +
      (gapNames.length ? '  ← 真缺口: ' + gapNames.join(',') : '')
    );
  }
  push('');
  push('## 4. 参数缺口按参数名聚合（协议对协议；括号内为受影响 BSK 工具）');
  const gapRows = report.paramGapIndex.filter((item) => item.bucket === 'gap');
  const policyRows = report.paramGapIndex.filter((item) => item.bucket === 'bsk-policy');
  const renamedRows = report.paramGapIndex.filter((item) => item.bucket === 'renamed');
  const shapeRows = report.paramGapIndex.filter((item) => item.bucket === 'shape');
  const dispatchRows = report.paramGapIndex.filter((item) => item.bucket === 'dispatch');
  push('  真缺口（去重 ' + gapRows.length + ' 个）：' + (gapRows.length
    ? gapRows.map((item) => item.name + '(' + item.tools.length + ')').join(', ')
    : '(无)'));
  push('  改名（去重 ' + renamedRows.length + ' 个）：' + (renamedRows.length
    ? renamedRows.map((item) => item.name + '→' + item.ourName).join(', ')
    : '(无)'));
  push('  形态（去重 ' + shapeRows.length + ' 个）：' + (shapeRows.length ? shapeRows.map((item) => item.name).join(', ') : '(无)'));
  push('  派发（去重 ' + dispatchRows.length + ' 个）：' + (dispatchRows.length ? dispatchRows.map((item) => item.name).join(', ') : '(无)'));
  push('  BSK 策略字段（去重 ' + policyRows.length + ' 个）：' + (policyRows.length ? policyRows.map((item) => item.name).join(', ') : '(无)'));
  const showDetailed = renamedRows.concat(shapeRows, policyRows, dispatchRows);
  for (const item of showDetailed) {
    push('    - ' + item.name + ' [' + bucketLabel(item.bucket) + '] 影响 ' + item.tools.length + ' 个工具：' +
      item.tools.slice(0, 12).join(', ') + (item.tools.length > 12 ? ' …' : '') + '。' + (item.note || ''));
  }
  push('');
  push('## 5. 协议已支持但 MCP 未暴露（Phase 2 可补动作面）');
  push('  ' + (report.mcp_not_exposed.length ? report.mcp_not_exposed.join(', ') : '(无)'));
  push('');
  push('## 6. extra_in_ours（我方有、BSK 工具 schema 无）');
  push('  共 ' + report.extra_in_ours.length + ' 个：' + (report.extra_in_ours.length ? report.extra_in_ours.join(', ') : '(无)'));
  push('  其中 BSK 协议方法面（77 个 wire 方法）有对应物的：' +
    (report.extraCategorised['bsk-wire'].length ? report.extraCategorised['bsk-wire'].join(', ') : '(无)'));
  push('  BSK 0.6.0 完全没有对应方法的（我方扩展）：' +
    (report.extraCategorised['ours-extension'].length ? report.extraCategorised['ours-extension'].join(', ') : '(无)'));
  push('');
  push('## 7. G0-6（MCP 部分）判定：' + report.gate.status + '（软门禁）');
  if (report.gate.reasons.length) for (const reason of report.gate.reasons) push('  - ' + reason);
  push('');
  push('## 8. 不变量自检');
  for (const check of report.checks) push('  [' + (check.ok ? 'OK' : 'FAIL') + '] ' + check.code + '：' + check.message);
  push('');
  push('提示：--json 输出机器可读报告；--strict 在 missing_in_ours 非空或计数漂移时 exit 1。');
  return lines.join('\n');
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

async function main(argv = process.argv.slice(2)) {
  const flags = new Set(argv.filter((arg) => arg.startsWith('--')));
  const known = new Set(['--json', '--strict', '--help', '-h']);
  for (const flag of flags) {
    if (!known.has(flag)) {
      process.stderr.write('未知参数：' + flag + '\n');
      process.stderr.write('用法：node tools/migration/mcp-surface.mjs [--json] [--strict]\n');
      return 1;
    }
  }
  if (flags.has('--help') || flags.has('-h')) {
    process.stdout.write('用法：node tools/migration/mcp-surface.mjs [--json] [--strict]\n');
    return 0;
  }

  const report = await buildReport();
  if (flags.has('--json')) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  } else {
    process.stdout.write(renderText(report) + '\n');
  }

  const broken = report.checks.filter((check) => !check.ok);
  if (broken.length) {
    process.stderr.write('不变量被破坏：' + broken.map((check) => check.code).join(', ') + '\n');
    return 1;
  }
  if (flags.has('--strict') && report.missing_in_ours.length) {
    process.stderr.write('--strict：missing_in_ours 非空 → ' + report.missing_in_ours.join(', ') + '\n');
    return 1;
  }
  return 0;
}

const invokedDirectly = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invokedDirectly) {
  main().then((code) => {
    process.exitCode = code;
  }).catch((error) => {
    process.stderr.write((error && error.code ? '[' + error.code + '] ' : '') + (error && error.message ? error.message : String(error)) + '\n');
    process.exitCode = 1;
  });
}
