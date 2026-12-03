// tests/unit/ext-param-consumption.test.mjs —— R11：扩展侧真消费 4 组协议参数（不是只声明）。
//
// R10 已经让 MCP 把协议参数真转发到扩展；R11 要求在**扩展侧**把它们消费掉。本文件锁定：
//   1) evaluate.awaitPromise / returnByValue → evalByCdp → Runtime.evaluate
//      （默认 true/true 保持既有行为；returnByValue:false 的 objectId 按 remote object
//      读取路径取值，读不出来给结构化 E_JS_ERROR，绝不把 objectId 当结果值）；
//   2) snapshot.maxTokens / maxDepth → 页面能力库调用参数（page-lib 的 snapshot 不读参数，
//      扩展侧把 maxDepth 映射到 observe 认识的键，maxTokens 按 observe 口径在扩展侧截断）；
//   3) wait-for-element.pollMs → 轮询间隔（20..2000 夹取，默认 WAIT_ELEMENT_POLL_MS）；
//   4) record.start.url → 录制会话起始 URL（传入优先、缺失回落标签页当前 URL）。
//
// 依赖全用假的 chrome / 假页面库（可注入），断言的是“参数真的改变了行为”，
// 而不是源码里出现过某个词。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const listener = () => ({ addListener() {}, removeListener() {} });

/** 假页面库：只有 observe/snapshot/probe-state 有真实桩，其它注入（录制器/浮层）直接成功。 */
const PAGE_COMMANDS = new Set(['observe', 'snapshot', 'probe-state']);

const state = {
  sendCalls: [],
  evalReply: { result: { type: 'number', value: 1 } },
  callReply: null,
  scriptCalls: [],
  pageResults: new Map(),
  probeCalls: 0,
  probeReply: { present: false, visible: false },
};

globalThis.chrome = {
  tabs: {
    get: async (tabId) => ({ id: tabId, url: 'https://example.test/current', title: '当前页', windowId: 1 }),
    query: async () => [],
    sendMessage: async () => ({}),
    captureVisibleTab: async () => 'data:image/jpeg;base64,',
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
  },
  scripting: {
    executeScript: async (options) => {
      if (options && Array.isArray(options.files)) return [{ result: null }];
      const args = Array.isArray(options && options.args) ? options.args : [];
      const name = typeof args[0] === 'string' ? args[0] : '';
      if (!PAGE_COMMANDS.has(name)) return [{ result: null }];
      const callArgs = args[1] && typeof args[1] === 'object' ? args[1] : {};
      state.scriptCalls.push({ name, args: callArgs });
      if (name === 'observe') {
        const value = state.pageResults.get('observe') || { observation: '', refs: 0 };
        return [{ result: { ok: true, result: value } }];
      }
      if (name === 'snapshot') {
        const value = state.pageResults.get('snapshot') || { text: '', refs: 0 };
        return [{ result: { ok: true, result: value } }];
      }
      state.probeCalls += 1;
      return [{ result: { ok: true, result: state.probeReply } }];
    },
  },
  debugger: {
    attach: async () => {},
    detach: async () => {},
    sendCommand: async (target, method, params) => {
      state.sendCalls.push({ target, method, params });
      if (method === 'Runtime.evaluate') return state.evalReply;
      if (method === 'Runtime.callFunctionOn') return state.callReply || { result: { type: 'object' } };
      return {};
    },
    onEvent: listener(),
    onDetach: listener(),
  },
  runtime: {
    onConnect: listener(),
    onMessage: listener(),
    sendMessage: async () => ({}),
  },
  storage: {
    local: { get: async () => ({}), set: async () => {} },
    session: { get: async () => ({}), set: async () => {} },
  },
  webNavigation: {
    onCommitted: listener(),
    getAllFrames: async () => [{ frameId: 0 }],
  },
  windows: {
    getLastFocused: async () => ({ id: 1 }),
    get: async () => ({ id: 1 }),
  },
  alarms: { create: async () => {}, clear: async () => {}, onAlarm: listener() },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

globalThis.WebSocket = class {
  constructor() { this.readyState = 0; }
  send() {}
  close() {}
};

const { evalByCdp } = await import('../../extension/src/inject.js');
const { snapshot } = await import('../../extension/src/tools/observation.js');
const { normalizePollMs, waitForElement } = await import('../../extension/src/tools/waits.js');
const { startRecording, stopRecording, activeRecordings } = await import('../../extension/src/ops.js');
const { WAIT_ELEMENT_POLL_MS } = await import('../../extension/src/tools/shared.js');

function resetCdp() {
  state.sendCalls = [];
  state.evalReply = { result: { type: 'number', value: 1 } };
  state.callReply = null;
}

/** 取某方法的 CDP 调用参数。 */
function cdpCall(method) {
  const calls = state.sendCalls.filter((call) => call.method === method);
  assert.equal(calls.length, 1, method + ' 应恰好调用一次');
  return calls[0].params;
}

// ───────────────────────── 1) evaluate.awaitPromise / returnByValue ─────────────────────────

test('evalByCdp：awaitPromise/returnByValue 默认 true/true（既有行为不变）', async () => {
  resetCdp();
  state.evalReply = { result: { type: 'number', value: 42 } };
  const result = await evalByCdp(21, '6 * 7');
  assert.equal(result.value, 42);
  const params = cdpCall('Runtime.evaluate');
  assert.equal(params.expression, '6 * 7');
  assert.equal(params.returnByValue, true);
  assert.equal(params.awaitPromise, true);
});

test('evalByCdp：awaitPromise/returnByValue 来自调用参数，不再写死', async () => {
  resetCdp();
  state.evalReply = { result: { type: 'number', value: 7 } };
  await evalByCdp(22, '7', undefined, { awaitPromise: false, returnByValue: false });
  const params = cdpCall('Runtime.evaluate');
  assert.equal(params.returnByValue, false, 'returnByValue 必须来自参数');
  assert.equal(params.awaitPromise, false, 'awaitPromise 必须来自参数');
  // 只给一个显式值时，另一个仍按默认 true（不把“未给”当成 false）。
  resetCdp();
  await evalByCdp(22, '7', undefined, { returnByValue: false });
  const partial = cdpCall('Runtime.evaluate');
  assert.equal(partial.returnByValue, false);
  assert.equal(partial.awaitPromise, true);
});

test('evalByCdp：returnByValue:false 的 objectId 走 remote object 读取路径，不当作值', async () => {
  resetCdp();
  state.evalReply = { result: { type: 'object', objectId: 'remote-obj-1', description: 'Object' } };
  state.callReply = { result: { type: 'object', value: { ok: true, value: { a: 1, b: [2] } } } };
  const result = await evalByCdp(23, '({ a: 1, b: [2] })', undefined, { returnByValue: false });
  assert.deepEqual(result.value, { a: 1, b: [2] });
  assert.equal(JSON.stringify(result).includes('remote-obj-1'), false, 'objectId 不能出现在结果里');

  const call = cdpCall('Runtime.callFunctionOn');
  assert.equal(call.objectId, 'remote-obj-1');
  assert.equal(call.returnByValue, true, '读 remote object 必须按值取回');
  const release = cdpCall('Runtime.releaseObject');
  assert.equal(release.objectId, 'remote-obj-1', '读完必须释放 remote object');
});

test('evalByCdp：remote object 不可按值序列化时给结构化错误（E_JS_ERROR + phase）', async () => {
  resetCdp();
  state.evalReply = { result: { type: 'object', objectId: 'remote-node-1', description: 'div#app' } };
  state.callReply = { result: { type: 'object', value: { ok: false, reason: 'DOM 节点', description: 'DIV' } } };
  await assert.rejects(
    () => evalByCdp(24, 'document.querySelector("#app")', undefined, { returnByValue: false }),
    (error) => {
      assert.equal(error.code, 'E_JS_ERROR');
      assert.equal(error.data.phase, 'remote-object');
      assert.equal(error.data.reason, 'DOM 节点');
      assert.match(error.message, /div#app|DIV/);
      return true;
    },
  );
  // 失败也要释放 remote object，避免 CDP 侧泄漏句柄。
  assert.equal(cdpCall('Runtime.releaseObject').objectId, 'remote-node-1');
});

test('evaluate 链路：read.js 把 awaitPromise/returnByValue 交给 evalByCdp（dispatch→read→inject）', () => {
  const readSrc = readFileSync(new URL('../../extension/src/tools/read.js', import.meta.url), 'utf8');
  assert.match(readSrc, /awaitPromise: params\.awaitPromise/, 'read.js 必须透传 awaitPromise');
  assert.match(readSrc, /returnByValue: params\.returnByValue/, 'read.js 必须透传 returnByValue');
  assert.match(readSrc, /evalByCdp\(tabId, params\.expression, undefined, options\)/, 'read.js 必须把选项传给 evalByCdp');
  // remote-object 结构化错误不能被“退回注入式 eval”吞掉。
  assert.match(readSrc, /data\.phase === 'remote-object'/);
});

// ───────────────────────── 2) snapshot.maxTokens / maxDepth ─────────────────────────

const SNAPSHOT_TEXT = Array.from({ length: 40 }, (_, index) => `- button "按钮${index}" [@e${index + 1}]`).join('\n');

function resetPage() {
  state.scriptCalls = [];
  state.pageResults.set('observe', { observation: SNAPSHOT_TEXT, refs: 40 });
  state.pageResults.set('snapshot', { text: SNAPSHOT_TEXT, refs: 40 });
}

test('snapshot：没给预算时仍调用页面库 snapshot 且参数为空（全量语义不变）', async () => {
  resetPage();
  const result = await snapshot({ tabId: 31 });
  assert.equal(state.scriptCalls.length, 1);
  assert.equal(state.scriptCalls[0].name, 'snapshot');
  assert.deepEqual(state.scriptCalls[0].args, {}, '未给预算不应凭空塞参数');
  assert.equal(result.text, SNAPSHOT_TEXT);
  assert.equal(result.refs, 40);
  assert.equal(result.truncated, undefined, '全量快照不带截断字段');
});

test('snapshot：maxTokens 透传到页面库并在扩展侧按 observe 口径截断', async () => {
  resetPage();
  const result = await snapshot({ tabId: 31, maxTokens: 6 });
  assert.equal(state.scriptCalls[0].name, 'snapshot');
  assert.equal(state.scriptCalls[0].args.maxTokens, 6, 'maxTokens 必须透传');
  assert.notEqual(result.text, SNAPSHOT_TEXT);
  assert.ok(result.text.length < SNAPSHOT_TEXT.length);
  assert.equal(result.truncated, true);
  assert.equal(result.totalChars, SNAPSHOT_TEXT.length);
  assert.ok(result.usedTokens > 0);
});

test('snapshot：maxDepth 映射到页面库 observe 认识的键（snapshot 入口不认它）', async () => {
  resetPage();
  const result = await snapshot({ tabId: 31, maxDepth: 3 });
  assert.equal(state.scriptCalls.length, 1);
  assert.equal(state.scriptCalls[0].name, 'observe', '有 depth 预算时走 observe（唯一认 maxDepth 的入口）');
  assert.equal(state.scriptCalls[0].args.maxDepth, 3);
  assert.equal(state.scriptCalls[0].args.force, true, 'force 防止 unchanged 快路返回空文本');
  assert.equal(result.text, SNAPSHOT_TEXT);
  assert.equal(result.refs, 40);
  // 两个预算一起给：maxDepth 进 observe，maxTokens 仍透传且扩展侧截断。
  resetPage();
  const both = await snapshot({ tabId: 31, maxDepth: 2, maxTokens: 6 });
  assert.equal(state.scriptCalls[0].name, 'observe');
  assert.equal(state.scriptCalls[0].args.maxDepth, 2);
  assert.equal(state.scriptCalls[0].args.maxTokens, 6);
  assert.equal(both.truncated, true);
});

// ───────────────────────── 3) wait-for-element.pollMs ─────────────────────────

test('normalizePollMs：默认沿用常量，给定值夹在 20..2000ms', () => {
  assert.equal(normalizePollMs(undefined), WAIT_ELEMENT_POLL_MS);
  assert.equal(WAIT_ELEMENT_POLL_MS, 150, '默认轮询间隔仍是既有常量');
  assert.equal(normalizePollMs(null), WAIT_ELEMENT_POLL_MS);
  assert.equal(normalizePollMs(''), WAIT_ELEMENT_POLL_MS);
  assert.equal(normalizePollMs('abc'), WAIT_ELEMENT_POLL_MS, '非法值回落默认值而不是报错');
  assert.equal(normalizePollMs(Number.NaN), WAIT_ELEMENT_POLL_MS);
  assert.equal(normalizePollMs(1), 20, '低于下限夹到 20');
  assert.equal(normalizePollMs(0), 20);
  assert.equal(normalizePollMs(-100), 20);
  assert.equal(normalizePollMs(120), 120, '区间内原样使用');
  assert.equal(normalizePollMs('250'), 250, '字符串数字也接受');
  assert.equal(normalizePollMs(99999), 2000, '高于上限夹到 2000');
});

test('wait-for-element：pollMs 真的改变轮询节奏（默认 150ms 会慢得多）', async () => {
  state.probeCalls = 0;
  state.probeReply = { present: false, visible: false };
  const started = Date.now();
  const result = await waitForElement({ tabId: 41, selector: '#missing', pollMs: 1, timeoutMs: 45 });
  const elapsed = Date.now() - started;
  assert.equal(result.satisfied, false);
  assert.equal(result.timedOut, true);
  // pollMs=1 被夹到 20ms：45ms 内至少再轮询两次（默认 150ms 只会轮询一次；不夹取则几十次）。
  assert.ok(state.probeCalls >= 3, '应至少轮询 3 次，实际 ' + state.probeCalls);
  assert.ok(state.probeCalls <= 12, '夹取到 20ms 后不应退化成每毫秒轮询，实际 ' + state.probeCalls);
  // 轮询上限 2000ms 的夹取会让这里远超 400ms；默认 150ms 则探测次数不达标。
  assert.ok(elapsed < 400, '轮询节奏应来自 pollMs，实际 ' + elapsed + 'ms');
});

test('wait-for-element：默认 pollMs 仍走 WAIT_ELEMENT_POLL_MS 常量', async () => {
  state.probeCalls = 0;
  state.probeReply = { present: false, visible: false };
  const started = Date.now();
  await waitForElement({ tabId: 42, selector: '#missing', timeoutMs: 10 });
  const elapsed = Date.now() - started;
  // 第一次探测未命中、未到 deadline → sleep(默认 150ms) → 再探测一次后到时。
  assert.equal(state.probeCalls, 2, '应轮询两次（0ms 与 150ms 各一次）');
  assert.ok(elapsed >= 130, '默认轮询间隔是 150ms，实际 ' + elapsed + 'ms');
  assert.ok(elapsed < 500, '不应远大于默认轮询间隔，实际 ' + elapsed + 'ms');
});

// ───────────────────────── 4) record.start.url ─────────────────────────

test('dispatch.record.start：url 被传进 startRecording', () => {
  const dispatchSrc = readFileSync(new URL('../../extension/src/dispatch.js', import.meta.url), 'utf8');
  assert.match(dispatchSrc, /'record\.start': \(params\) => startRecording\(\{[^}]*url: params\.url/,
    'dispatch 的 record.start 分支必须把 params.url 交给 startRecording');
  const opsSrc = readFileSync(new URL('../../extension/src/ops.js', import.meta.url), 'utf8');
  assert.match(opsSrc, /params\.url/, 'ops.startRecording 必须读取 params.url');
  assert.match(opsSrc, /currentUrl/, 'ops.startRecording 保留标签页当前 URL 作为回落');
});

test('startRecording：传入 url 优先，缺失回落标签页 currentUrl', async () => {
  const activeList = () => (activeRecordings().active || []);
  const requested = 'https://example.test/start-from-param';
  await startRecording({ tabId: 51, url: requested });
  const withParam = activeList().find((session) => session.tabId === 51);
  assert.ok(withParam, '录制会话应已创建');
  assert.equal(withParam.url, requested, '传入的起始 URL 必须被记录');
  await stopRecording({ tabId: 51 });

  await startRecording({ tabId: 52 });
  const fallback = activeList().find((session) => session.tabId === 52);
  assert.ok(fallback, '录制会话应已创建');
  assert.equal(fallback.url, 'https://example.test/current', '缺失 url 时回落到标签页当前 URL');
  await stopRecording({ tabId: 52 });
});
