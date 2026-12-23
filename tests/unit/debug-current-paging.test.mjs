// tests/unit/debug-current-paging.test.mjs —— C6：debug.current 的 next_since / since 序列游标。
//
// 用最小 chrome/debugger stub 跑真实 debugStart → Network.requestWillBeSent → debugCurrent：
// - 无 since / since=0 保持旧行为（最近 200 条 requests），只新增 next_since；
// - since>0 按 id > since 取最前 200 条，next_since 可继续，>200 的历史请求可无损取回；
// - coverage/correlation 基于本次窗口，requests_total/matched 供上层参考；
// - debug.stop / debug.coverage 仍走旧的“最近 200 条”快照语义；
// - 字段名与 CLI debugRequestsNextSince 对齐（next_since 优先）。
import test from 'node:test';
import assert from 'node:assert/strict';

function createStorageArea() {
  const map = new Map();
  return {
    map,
    async get(key) {
      if (typeof key === 'string') return map.has(key) ? { [key]: map.get(key) } : {};
      if (Array.isArray(key)) {
        const out = {};
        for (const item of key) if (map.has(item)) out[item] = map.get(item);
        return out;
      }
      if (key && typeof key === 'object') {
        const out = {};
        for (const [name, fallback] of Object.entries(key)) out[name] = map.has(name) ? map.get(name) : fallback;
        return out;
      }
      return {};
    },
    async set(patch) {
      for (const [name, value] of Object.entries(patch)) map.set(name, value);
    },
    async remove(key) {
      if (Array.isArray(key)) key.forEach((item) => map.delete(item));
      else map.delete(key);
    },
  };
}

const debuggerEventListeners = [];
const listener = () => ({ addListener() {}, removeListener() {} });
const local = createStorageArea();
const session = createStorageArea();
globalThis.chrome = {
  runtime: {
    getManifest: () => ({ version: '0.3.0' }),
    onMessage: listener(),
    onConnect: listener(),
    onInstalled: listener(),
    onStartup: listener(),
    sendMessage: async () => ({}),
    getURL: (part) => 'chrome-extension://stub/' + part,
    lastError: null,
  },
  storage: { local, session, onChanged: listener() },
  tabs: {
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://x.test/page', title: 'X' }),
    query: async () => [],
    update: async () => ({}),
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
    onActivated: listener(),
    captureVisibleTab: async () => 'data:image/png;base64,',
  },
  webNavigation: {
    getAllFrames: async () => [
      { frameId: 0, parentFrameId: -1, url: 'https://x.test/page' },
      { frameId: 7, parentFrameId: 0, url: 'https://frame.test/embed' },
    ],
  },
  debugger: {
    attach: async () => {},
    detach: async () => {},
    sendCommand: async (target, method) => {
      if (method === 'Page.getFrameTree') {
        return { frameTree: { frame: { id: '0', url: 'https://x.test/page', loaderId: 'L1' }, childFrames: [] } };
      }
      return {};
    },
    onEvent: { addListener(fn) { debuggerEventListeners.push(fn); }, removeListener() {} },
    onDetach: listener(),
  },
  scripting: { executeScript: async () => [] },
  permissions: { contains: async () => true },
  alarms: { create: async () => {}, onAlarm: listener() },
};
globalThis.WebSocket = class {
  send() {}
  close() {}
};

const debug = await import('../../extension/src/debug.js');
const network = await import('../../extension/src/network.js');
const { validateMethodParams } = await import('../../lib/schemas.mjs');
const { createDebugCommand, debugRequestsNextSince } = await import('../../cli/commands/debug.mjs');

const TAB = 9_721;

function emit(tabId, method, params) {
  for (const fn of debuggerEventListeners) fn({ tabId }, method, params);
}

function emitRequest(tabId, seq) {
  emit(tabId, 'Network.requestWillBeSent', {
    requestId: 'req-' + seq,
    request: { url: 'https://x.test/api/item/' + seq, method: 'GET', headers: {} },
    type: 'Fetch',
    wallTime: 1_700_000_000 + seq * 0.001,
    documentURL: 'https://x.test/page',
    frameId: '0',
  });
}

function emitRequests(tabId, count) {
  for (let seq = 1; seq <= count; seq += 1) emitRequest(tabId, seq);
}

function ids(entries) {
  return (entries || []).map((entry) => entry.id);
}

function range(from, to) {
  const out = [];
  for (let value = from; value <= to; value += 1) out.push(value);
  return out;
}

test('schema：debug.current 的 since 是非负整数（0 沿用旧快照语义）', () => {
  assert.deepEqual(validateMethodParams('debug.current', { tabId: 7, since: 0 }), []);
  assert.deepEqual(validateMethodParams('debug.current', { tabId: 7, since: 42 }), []);
  assert.ok(validateMethodParams('debug.current', { since: -1 }).length > 0);
  assert.ok(validateMethodParams('debug.current', { since: 1.5 }).length > 0);
  assert.ok(validateMethodParams('debug.current', { since: '42' }).length > 0);
});

test('debug.current 无 since / since=0：仍是最近 200 条 + next_since；since>0 可无损取回 >200 历史', async () => {
  await debug.debugStart({ tabId: TAB, name: 'c6-paging' });
  try {
    emitRequests(TAB, 250);

    // ---- 旧行为：最近 200 条（id 51..250），只多一个 next_since ----
    const legacy = await debug.debugCurrent({ tabId: TAB });
    assert.equal(legacy.ok, true);
    assert.deepEqual(ids(legacy.requests), range(51, 250));
    assert.equal(legacy.requests.length, 200);
    assert.equal(legacy.next_since, 250, 'next_since = 最后一条 request 的 id');
    assert.equal(legacy.matched, undefined, '无 since 时不新增 matched');
    assert.equal(legacy.requests_total, undefined, '无 since 时不新增 requests_total');
    assert.equal(legacy.coverage.phases.network.count, 200);
    assert.equal(legacy.coverage.phases.network.total, 250, '旧快照语义：total 仍是采集总数');
    assert.equal(legacy.coverage.phases.network.truncated, true);
    assert.equal(legacy.gaps.some((gap) => gap.kind === 'network-buffer' && gap.count === 50), true);

    // since=0 按约定仍是旧行为（不是“从头开始”游标）。
    const zero = await debug.debugCurrent({ tabId: TAB, since: 0 });
    assert.deepEqual(ids(zero.requests), range(51, 250));
    assert.equal(zero.next_since, 250);
    assert.equal(zero.matched, undefined);

    // ---- 游标分页：since=1 -> id 2..201（含旧快照看不到的 2..50）----
    const first = await debug.debugCurrent({ tabId: TAB, since: 1 });
    assert.deepEqual(ids(first.requests), range(2, 201));
    assert.equal(first.requests.length, 200);
    assert.equal(first.next_since, 201);
    assert.equal(first.since, 1);
    assert.equal(first.requests_total, 250, '采集总数（环内）');
    assert.equal(first.matched, 249, 'id > 1 的命中数');
    assert.equal(first.hasMore, true);
    assert.equal(first.coverage.phases.network.count, 200);
    assert.equal(first.coverage.phases.network.total, 249, 'coverage 基于本次游标窗口');
    assert.equal(first.coverage.phases.network.truncated, true);
    assert.equal(first.gaps.some((gap) => gap.kind === 'network-buffer' && gap.count === 49), true);

    // 用 next_since 续读：202..250，补齐 >200 的历史条目。
    const second = await debug.debugCurrent({ tabId: TAB, since: first.next_since });
    assert.deepEqual(ids(second.requests), range(202, 250));
    assert.equal(second.next_since, 250);
    assert.equal(second.since, 201);
    assert.equal(second.requests_total, 250);
    assert.equal(second.matched, 49);
    assert.equal(second.hasMore, false);
    assert.equal(second.coverage.phases.network.count, 49);
    assert.equal(second.coverage.phases.network.total, 49);
    assert.equal(second.coverage.phases.network.truncated, false);
    assert.equal(second.gaps.some((gap) => gap.kind === 'network-buffer'), false);

    const union = [...ids(first.requests), ...ids(second.requests)];
    assert.deepEqual(union, range(2, 250), 'since=1 起步的游标分页不重不漏（id > 1 全量）');
    assert.equal(new Set(union).size, 249);
    // 说明边界：id=1 只能通过 network.list afterId=0 取到；debug.current since=0 是旧快照。
    const ring = network.networkList({ tabId: TAB, afterId: 0, limit: 200 });
    assert.deepEqual(ids(ring.entries), range(1, 200));

    // CLI 字段名对齐：next_since 可直接被 debugRequestsNextSince 读出并作为下一次 --since。
    assert.equal(debugRequestsNextSince(first), 201);
    assert.equal(debugRequestsNextSince(legacy), 250);
    assert.equal(debugRequestsNextSince(second), 250);

    // ---- next_since 作为增量游标：只取游标之后新到的请求 ----
    emitRequest(TAB, 251);
    emitRequest(TAB, 252);
    const incremental = await debug.debugCurrent({ tabId: TAB, since: 250 });
    assert.deepEqual(ids(incremental.requests), [251, 252]);
    assert.equal(incremental.next_since, 252);
    assert.equal(incremental.matched, 2);
    assert.equal(incremental.hasMore, false);

    // 游标超过最新 id：空页，next_since 回退到 since，不倒退也不报错。
    const ahead = await debug.debugCurrent({ tabId: TAB, since: 999 });
    assert.deepEqual(ids(ahead.requests), []);
    assert.equal(ahead.next_since, 999);
    assert.equal(ahead.matched, 0);
    assert.equal(ahead.hasMore, false);
    assert.equal(ahead.since, 999);

    // 增量之后的无 since 快照仍是最新 200 条（id 53..252）。
    const latest = await debug.debugCurrent({ tabId: TAB });
    assert.deepEqual(ids(latest.requests), range(53, 252));
    assert.equal(latest.next_since, 252);

    // 调试会话还在但网络采集状态丢失（如被 debugger.detach 清理）：since 路径安全返回空页，
    // next_since 保持调用方给的游标，便于稍后重试。
    await network.forgetNetworkTab(TAB);
    const lost = await debug.debugCurrent({ tabId: TAB, since: 42 });
    assert.deepEqual(ids(lost.requests), []);
    assert.equal(lost.next_since, 42);
    assert.equal(lost.matched, 0);
    assert.equal(lost.hasMore, false);
  } finally {
    await debug.debugStop({ tabId: TAB }).catch(() => {});
    await network.forgetNetworkTab(TAB).catch(() => {});
  }
});

test('CLI debug requests --since：next_since 可从 JSON 读出并用于下一次 --since，批次不重不漏', async () => {
  await debug.debugStart({ tabId: TAB, name: 'c6-cli' });
  try {
    emitRequests(TAB, 250);
    const outputs = [];
    const rpcCalls = [];
    // 最小 CLI 注入：callRpc 直接把 debug.current 路由到真实扩展函数（无需 daemon/E2E）。
    const cmd = createDebugCommand({
      withControl: (flags, base) => ({ session: 's1', ...base }),
      callRpc: async (method, params) => {
        rpcCalls.push({ method, params });
        if (method === 'debug.current') {
          return { ok: true, result: await debug.debugCurrent({ ...params, tabId: TAB }) };
        }
        return { ok: true, result: {} };
      },
      timeoutOf: () => 5000,
      renderPageBody: (body, render) => { render(); return 0; },
      emitJson: (value) => { outputs.push(value); return 0; },
      outputFailure: (body) => { throw new Error(body && body.error ? body.error.message : 'rpc failed'); },
      outputJsonBody: (body) => { outputs.push(body); return 0; },
      isJson: () => true,
      print: () => {},
      parseSince: (text) => (text ? Date.parse(String(text)) : 0),
      writeFileAtomic: () => {},
      pathOfUrl: (url) => String(url || ''),
      pickJsonPointer: () => null,
      filterDebugEntries: (entries) => entries,
      HOME_DIR: process.cwd(),
    });

    // 批次 1：--since 1 透传到 debug.current，取回 200 条（id 2..201），JSON 带 next_since=201。
    assert.equal(await cmd({ since: '1', limit: '200', full: true }, ['debug', 'requests']), 0);
    assert.equal(rpcCalls[0].method, 'debug.current');
    assert.equal(rpcCalls[0].params.since, 1, '--since 应原样透传给 debug.current');
    const first = outputs[0].result;
    assert.deepEqual(first.entries.map((entry) => entry.id), range(2, 201));
    assert.equal(first.next_since, 201);
    assert.equal(first.since, 1);
    assert.equal(first.hasMore, false, '整批 200 条已被 CLI 这一页完整输出');
    assert.equal(first.next_offset, null);

    // 批次 2：把 JSON 里的 next_since 作为下一次 --since。
    assert.equal(await cmd({ since: String(first.next_since), limit: '200', full: true }, ['debug', 'requests']), 0);
    assert.equal(rpcCalls[1].params.since, 201);
    const second = outputs[1].result;
    assert.deepEqual(second.entries.map((entry) => entry.id), range(202, 250));
    assert.equal(second.next_since, 250);
    assert.equal(second.hasMore, false);
    assert.deepEqual(
      [...first.entries, ...second.entries].map((entry) => entry.id),
      range(2, 250),
      '两批合起来覆盖 id > 1 的全部 249 条，不重不漏',
    );

    // 不带 --since 仍是旧快照：最近 200 条（51..250），JSON 同样能读到 next_since=250。
    assert.equal(await cmd({ limit: '200', full: true }, ['debug', 'requests']), 0);
    const legacy = outputs[2].result;
    assert.deepEqual(legacy.entries.map((entry) => entry.id), range(51, 250));
    assert.equal(legacy.next_since, 250);
  } finally {
    await debug.debugStop({ tabId: TAB }).catch(() => {});
    await network.forgetNetworkTab(TAB).catch(() => {});
  }
});

test('debug.coverage 与 debug.stop 仍按旧快照（最近 200 条）收集，不受 since 游标影响', async () => {
  await debug.debugStart({ tabId: TAB, name: 'c6-stop-snapshot' });
  try {
    emitRequests(TAB, 230);

    const coverage = await debug.debugCoverage({ tabId: TAB });
    assert.equal(coverage.ok, true);
    assert.equal(coverage.requests.total, 200, 'coverage 仍只看最近 200 条');

    const stopped = await debug.debugStop({ tabId: TAB });
    assert.equal(stopped.ok, true);
    assert.equal(stopped.requests, 200, 'debug.stop 仍只导出最近 200 条快照');
    assert.equal(stopped.record.requests.length, 200);
    assert.deepEqual(ids(stopped.record.requests), range(31, 230));
    assert.equal(stopped.record.requests.some((entry) => entry.next_since !== undefined), false);
  } finally {
    await network.forgetNetworkTab(TAB).catch(() => {});
  }
});
