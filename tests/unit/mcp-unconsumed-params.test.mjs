// tests/unit/mcp-unconsumed-params.test.mjs —— R10：反向审计的 debt 清零 + 真转发抽检。
//
// 背景：R9 给 mcp/schema-audit.mjs 加了反向检查（schema 声明了但 run() 不消费 = 死参数），
// 当时把 56 条登记成 kind=debt 的白名单（M8 已知债）只为不阻断启动门禁。R10 的目标是
// **把 debt 清零**：每一条都映射到 lib/schemas.mjs 里确实存在的协议参数，在 run() 里按
// camelCase 真转发（不是把 debt 换个 kind 名字继续豁免）。
//
// 本文件锁定四件事：
//   1. reverse.allowlisted 里 kind=debt 的数量为 0（工具数仍是 100，审计仍是 0 error）；
//   2. 56 个“原死参数”逐个核对消费方式：必须是 read/dynamic（真转发），且不在白名单里——
//      断掉“把它们改登记成 kind=mechanism 蒙混过关”的后门；
//   3. 白名单里剩下的 mechanism 条目仍逐条带 reason（且 R10 没有新增整工具豁免）；
//   4. 用假 rpc 抽检 8 个以上参数确实进了协议请求 params（camelCase 键），不是只出现在源码里。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createBrowserTools } from '../../mcp/tools.mjs';
import { TOOL_METHODS } from '../../mcp/tool-methods.mjs';
import {
  GENERIC_MCP_ARGS,
  UNCONSUMED_ARG_ALLOWLIST,
  UNCONSUMED_KINDS,
  auditToolArgConsumption,
  auditToolContracts,
  validateUnconsumedAllowlist,
} from '../../mcp/schema-audit.mjs';

/** 假 ctx：记录 rpc(method, params, timeoutMs)，ensureSession 返回固定会话。 */
function fakeCtx() {
  const calls = [];
  const state = {};
  return {
    calls,
    state,
    ctx: {
      rpc: async (method, params = {}, timeoutMs) => {
        calls.push({ method, params, timeoutMs });
        return { ok: true, method };
      },
      ensureSession: async () => 's-r10',
      withSession: (sessionId, params) => ({ ...params, session: sessionId }),
      parseDurationMs: (value) => (Number.isFinite(Number(value)) ? Number(value) : null),
      runCliJson: async (argv) => {
        calls.push({ method: 'cli', argv });
        return { ok: true };
      },
      HOME: '',
      state,
    },
  };
}

function toolMap() {
  const { calls, ctx, state } = fakeCtx();
  const tools = createBrowserTools(ctx);
  return { calls, state, byName: new Map(tools.map((tool) => [tool.name, tool])), tools };
}

/**
 * R9 登记为 debt 的 56 个入参（R10 全部改成真转发）。这份清单是**回归闸门**：
 * 谁把其中任一条重新改回白名单（不管 kind 写 debt 还是 mechanism），本测试都会红。
 */
const R9_DEBT_ARGS = Object.freeze({
  browser_record_start: ['screenshots', 'include_agent', 'url', 'redact_values', 'trace_version', 'supports_tab_switch_steps'],
  browser_observe: ['vom_weights', 'deep_max_tokens', 'compare_ax', 'pipeline', 'force', 'delta', 'baseline'],
  browser_click: ['settle_ms'],
  browser_fill: ['stable_ref', 'settle_ms'],
  browser_read: ['stable_ref'],
  browser_evaluate: ['await_promise', 'return_by_value'],
  browser_debug_start: [
    'id', 'action', 'run_id', 'since', 'limit', 'part', 'offset', 'max_chars', 'pointer', 'rule', 'replay',
    'budget', 'slow_ms', 'window_ms', 'include_controlled', 'url', 'method', 'resource_type', 'status', 'state',
    'kind', 'fields', 'wait_ms', 'command_id',
  ],
  browser_debug_stop: ['trace', 'trace_origin'],
  browser_video_start: ['encoder', 'force_frames', 'max_duration_ms', 'max_segment_bytes', 'max_total_bytes', 'max_concurrent'],
  browser_wait_for: ['stable_ref', 'poll_ms'],
  browser_tab_borrow: ['confirmation_timeout_ms'],
  browser_snapshot: ['max_tokens', 'max_depth'],
});

const R9_DEBT_TOTAL = Object.values(R9_DEBT_ARGS).reduce((sum, args) => sum + args.length, 0);

test('debt 清零：反向白名单里 kind=debt 为 0，工具仍是 100 个且审计 0 error', () => {
  const { tools } = toolMap();
  const report = auditToolContracts({ tools, toolMethods: TOOL_METHODS });
  assert.equal(report.stats.tools, 100);
  assert.equal(report.ok, true, report.errors.map((error) => error.code + ':' + error.tool + ':' + error.message).join('\n'));
  assert.equal(report.errors.length, 0);
  // 核心断言：反向白名单里不允许再有 debt。
  const debt = report.reverse.allowlisted.filter((entry) => entry.kind === 'debt');
  assert.deepEqual(debt, [], 'debt 白名单必须清零：' + JSON.stringify(debt));
  assert.equal(report.stats.allowlistedDebtArgs, 0);
  // 静态白名单本身也不许出现 debt 条目（防止 kind 之外的变体）。
  const staticDebt = [];
  for (const [tool, entries] of Object.entries(UNCONSUMED_ARG_ALLOWLIST)) {
    for (const [arg, entry] of Object.entries(entries)) {
      assert.ok(UNCONSUMED_KINDS.includes(entry.kind), tool + '.' + arg + ' kind 非法');
      assert.equal(entry.kind, 'mechanism', tool + '.' + arg + ' 只能是 mechanism（R10 起 debt 清零）');
      if (entry.kind === 'debt') staticDebt.push(tool + '.' + arg);
    }
  }
  assert.deepEqual(staticDebt, []);
  // 每个残留的机制条目都必须有真实理由（消费点），且校验函数不报问题。
  assert.deepEqual(validateUnconsumedAllowlist(UNCONSUMED_ARG_ALLOWLIST), []);
  for (const entry of report.reverse.allowlisted) {
    assert.equal(entry.kind, 'mechanism');
    assert.ok(entry.reason.trim().length >= 8, entry.tool + '.' + entry.arg + ' 理由太短');
    assert.match(entry.reason, /helper|buildEmulateParams|baseParams|forwardProtocolArgs|换算|消费/);
  }
});

test('R10 的 56 个原 debt 参数全部靠真消费（read/dynamic），不许改登记成 mechanism', () => {
  const { byName } = toolMap();
  const wrong = [];
  let checked = 0;
  for (const [toolName, args] of Object.entries(R9_DEBT_ARGS)) {
    const tool = byName.get(toolName);
    assert.ok(tool, '缺少工具 ' + toolName);
    const consumption = auditToolArgConsumption(tool, { methods: TOOL_METHODS[toolName] });
    const byArg = new Map(consumption.args.map((item) => [item.arg, item]));
    for (const arg of args) {
      const item = byArg.get(arg);
      checked += 1;
      if (!item) { wrong.push(toolName + '.' + arg + ' 不在 schema'); continue; }
      // allowlisted 的 mode 是 mechanism/debt；这里要求真正的 read/dynamic（run 源码里读 args.X
      // 或映射表/转发表里逐个消费），否则就是“换个 kind 继续挂账”的假修复。
      if (item.mode !== 'read' && item.mode !== 'dynamic') wrong.push(toolName + '.' + arg + ' mode=' + item.mode);
    }
    assert.deepEqual(consumption.unconsumed, [], toolName + ' 仍有反向死参数');
  }
  assert.equal(checked, R9_DEBT_TOTAL, '56 条清单条数变了');
  assert.deepEqual(wrong, [], '以下参数没有真消费点：' + wrong.join(', '));
});

test('抽检：参数真的进了协议请求（camelCase），不是只写在源码里', async () => {
  const { calls, byName } = toolMap();
  const rpcCall = (index) => calls[index];
  const paramsOf = (index) => calls[index].params;

  // 1) record.start：录制开关/起始 URL/脱敏/trace 版本/跨 tab 全部透传。
  await byName.get('browser_record_start').run({
    purpose: 'r10',
    screenshots: true,
    include_agent: true,
    url: 'https://example.com/',
    redact_values: true,
    trace_version: 3,
    supports_tab_switch_steps: true,
  });
  assert.equal(rpcCall(0).method, 'record.start');
  assert.deepEqual(paramsOf(0), {
    session: 's-r10',
    purpose: 'r10',
    screenshots: true,
    includeAgent: true,
    url: 'https://example.com/',
    redactValues: true,
    traceVersion: 3,
    supportsTabSwitchSteps: true,
  });
  // 未给出的参数保持省略（不伪造默认值）。
  await byName.get('browser_record_start').run({});
  assert.deepEqual(paramsOf(1), { session: 's-r10' });

  // 2) observe：手写 mapping 表补上的 7 个参数都进 observe 请求。
  await byName.get('browser_observe').run({
    vom_weights: { depth: 2 },
    deep_max_tokens: 900,
    compare_ax: true,
    pipeline: 'ax',
    force: true,
    delta: true,
    baseline: 'obs-1',
  });
  assert.equal(rpcCall(2).method, 'observe');
  assert.deepEqual(paramsOf(2), {
    session: 's-r10',
    vomWeights: { depth: 2 },
    deepMaxTokens: 900,
    compareAx: true,
    pipeline: 'ax',
    force: true,
    delta: true,
    baseline: 'obs-1',
  });

  // 3) click/fill/read：settle_ms → settleMs、stable_ref → stableRef（fill/read 只给 stable_ref
  //    时不再塞 selector:"undefined"）。
  await byName.get('browser_click').run({ ref: '@e1', settle_ms: 250 });
  assert.equal(rpcCall(3).method, 'click');
  assert.deepEqual(paramsOf(3), { session: 's-r10', ref: '@e1', settleMs: 250 });
  await byName.get('browser_fill').run({ stable_ref: 's-abc123', value: 'x', settle_ms: 120 });
  assert.equal(rpcCall(4).method, 'fill');
  assert.deepEqual(paramsOf(4), { session: 's-r10', stableRef: 's-abc123', value: 'x', noClear: false, settleMs: 120 });
  await byName.get('browser_read').run({ stable_ref: 's-abc123' });
  assert.equal(rpcCall(5).method, 'read');
  assert.deepEqual(paramsOf(5), { session: 's-r10', stableRef: 's-abc123' });

  // 4) evaluate：await_promise / return_by_value 透传。
  await byName.get('browser_evaluate').run({ expression: '1 + 1', await_promise: true, return_by_value: false });
  assert.equal(rpcCall(6).method, 'evaluate');
  assert.deepEqual(paramsOf(6), { session: 's-r10', expression: '1 + 1', awaitPromise: true, returnByValue: false });

  // 5) debug.start：DebugParams 风格的字段按协议 schema 透传（含对象/数组字段）。
  await byName.get('browser_debug_start').run({
    name: 'r10',
    bodies: true,
    id: 'dbg-1',
    action: 'request',
    run_id: 'run-7',
    since: 12,
    limit: 30,
    part: 'body',
    offset: 16,
    max_chars: 512,
    pointer: '/data/0',
    rule: { match: { urlContains: '/api' }, effect: { mock: true } },
    replay: { entry: 2 },
    budget: 65536,
    slow_ms: 800,
    window_ms: 1200,
    include_controlled: true,
    url: 'https://example.com/api',
    method: 'POST',
    resource_type: 'xhr',
    status: 500,
    state: 'settled',
    kind: 'request',
    fields: ['url', 'status'],
    wait_ms: 1500,
    command_id: 'cmd-9',
  });
  assert.equal(rpcCall(7).method, 'debug.start');
  assert.deepEqual(paramsOf(7), {
    session: 's-r10',
    name: 'r10',
    bodies: true,
    id: 'dbg-1',
    action: 'request',
    runId: 'run-7',
    since: 12,
    limit: 30,
    part: 'body',
    offset: 16,
    maxChars: 512,
    pointer: '/data/0',
    rule: { match: { urlContains: '/api' }, effect: { mock: true } },
    replay: { entry: 2 },
    budget: 65536,
    slowMs: 800,
    windowMs: 1200,
    includeControlled: true,
    url: 'https://example.com/api',
    method: 'POST',
    resourceType: 'xhr',
    status: 500,
    state: 'settled',
    kind: 'request',
    fields: ['url', 'status'],
    waitMs: 1500,
    commandId: 'cmd-9',
  });

  // 6) debug.stop：trace/trace_origin（trace 可能是对象或 JSON 字符串，原样透传）。
  await byName.get('browser_debug_stop').run({ trace: { traceEvents: [] }, trace_origin: 7 });
  assert.equal(rpcCall(8).method, 'debug.stop');
  assert.deepEqual(paramsOf(8), { session: 's-r10', trace: { traceEvents: [] }, traceOrigin: 7 });

  // 7) video.start：编码路径与录制预算透传（timeout/quality 的既有行为不变）。
  await byName.get('browser_video_start').run({
    encoder: 'avc',
    force_frames: true,
    max_duration_ms: 30000,
    max_segment_bytes: 1048576,
    max_total_bytes: 8388608,
    max_concurrent: 2,
  });
  assert.equal(rpcCall(9).method, 'video.start');
  assert.deepEqual(paramsOf(9), {
    session: 's-r10',
    encoder: 'avc',
    forceFrames: true,
    maxDurationMs: 30000,
    maxSegmentBytes: 1048576,
    maxTotalBytes: 8388608,
    maxConcurrent: 2,
  });

  // 8) wait-for-element：stableRef/pollMs 透传，且只给 stable_ref 时不再拼 selector:"undefined"。
  await byName.get('browser_wait_for').run({ stable_ref: 's-abc123', poll_ms: 50, timeout_ms: 900 });
  assert.equal(rpcCall(10).method, 'wait-for-element');
  assert.deepEqual(paramsOf(10), { session: 's-r10', stableRef: 's-abc123', timeoutMs: 900, pollMs: 50 });

  // 9) tab.borrow：确认上限透传，并把本机 RPC 预算抬到“确认上限 + 10s”以上。
  await byName.get('browser_tab_borrow').run({ tab_id: 9, confirmation_timeout_ms: 120000 });
  assert.equal(rpcCall(11).method, 'tab.borrow');
  assert.deepEqual(paramsOf(11), { tabId: 9, confirmationTimeoutMs: 120000 });
  assert.ok(rpcCall(11).timeoutMs >= 130000, 'tab.borrow 的 RPC 预算必须覆盖确认上限，实际 ' + rpcCall(11).timeoutMs);

  // 10) snapshot：max_tokens/max_depth 透传。
  await byName.get('browser_snapshot').run({ max_tokens: 4000, max_depth: 5 });
  assert.equal(rpcCall(12).method, 'snapshot');
  assert.deepEqual(paramsOf(12), { session: 's-r10', maxTokens: 4000, maxDepth: 5 });
});

test('会话信封/通用键不受影响：session/timeout_ms 仍由统一层处理', () => {
  // 通用键只允许这四个，且每条都有理由（防止有人把业务参数塞进通用键逃过反向检查）。
  for (const entry of GENERIC_MCP_ARGS) {
    assert.equal(typeof entry.reason, 'string');
    assert.ok(entry.reason.trim().length >= 8, entry.arg + ' 缺少通用键理由');
  }
  const names = GENERIC_MCP_ARGS.map((entry) => entry.arg).sort();
  assert.deepEqual(names, ['session', 'session_id', 'tab_id', 'timeout_ms']);
});
