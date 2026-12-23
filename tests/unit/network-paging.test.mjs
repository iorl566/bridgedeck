// tests/unit/network-paging.test.mjs —— C6：network.list 序列游标（afterId）+ next_since 无损分页。
//
// 用最小 chrome/debugger stub 跑真实 networkStart → Network.requestWillBeSent → networkList，
// 覆盖：无游标保持“最近 limit 条”、afterId 升序最前 N 条、next_since 续读、500 环无损、
// 现有 since（startedAt 时间戳）语义不变、filter 组合、以及 schema 对游标参数的类型约束。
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
  webNavigation: { getAllFrames: async () => [] },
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

const network = await import('../../extension/src/network.js');
const { validateMethodParams } = await import('../../lib/schemas.mjs');

const TAB = 9_711;
const EMPTY_TAB = 9_712;
const NO_CAPTURE_TAB = 9_713;

function emit(tabId, method, params) {
  for (const fn of debuggerEventListeners) fn({ tabId }, method, params);
}

/** 按序号发一条 Network.requestWillBeSent；wallTime 以毫秒级可预期步进（startedAt = round(wallTime*1000)）。 */
function emitRequest(tabId, seq, options = {}) {
  const wallTime = options.wallTime != null ? options.wallTime : 1_700_000_000 + seq * 0.001;
  emit(tabId, 'Network.requestWillBeSent', {
    requestId: 'req-' + seq,
    request: {
      url: options.url || 'https://x.test/api/item/' + seq,
      method: options.method || 'GET',
      headers: options.headers || {},
    },
    type: options.type || 'Fetch',
    wallTime,
    documentURL: 'https://x.test/page',
    frameId: '0',
  });
}

async function startCapture(tabId = TAB) {
  await network.networkStart({ tabId });
}

async function cleanup(tabId = TAB) {
  await network.networkStop({ tabId }).catch(() => {});
  await network.forgetNetworkTab(tabId).catch(() => {});
}

function ids(entries) {
  return entries.map((entry) => entry.id);
}

test('schema：network.list 的 since 仍按时间戳校验；afterId 仅为扩展内部序列游标（不进 schema/MCP）', () => {
  assert.deepEqual(validateMethodParams('network.list', { since: 1_700_000_000_000, limit: 25 }), []);
  assert.ok(validateMethodParams('network.list', { since: 'x' }).length > 0, 'since 仍应是整数时间戳');
  // afterId 有意不暴露到 MCP/schema（避免 browser_network_list 出现死参数）；扩展侧仍接受该参数。
  assert.deepEqual(validateMethodParams('network.list', { afterId: 42 }), []);
});

test('无游标：保持最近 limit 条 + next_since 指向最后一条；空采集/无采集安全回退', async () => {
  await startCapture();
  await startCapture(EMPTY_TAB);
  try {
    for (let seq = 1; seq <= 5; seq += 1) emitRequest(TAB, seq);

    const recent = network.networkList({ tabId: TAB, limit: 2 });
    assert.deepEqual(ids(recent.entries), [4, 5]);
    assert.equal(recent.next_since, 5);
    assert.equal(recent.hasMore, false, '无游标是“最近 N 条”，不是前向分页');
    assert.equal(recent.total, 5);
    assert.equal(recent.matched, 5);
    assert.equal(recent.returned, 2);
    assert.equal(recent.active, true);

    const all = network.networkList({ tabId: TAB });
    assert.deepEqual(ids(all.entries), [1, 2, 3, 4, 5]);
    assert.equal(all.next_since, 5);

    // 采集中但还没有请求：next_since 回退到当前 seq（0）。
    const empty = network.networkList({ tabId: EMPTY_TAB });
    assert.deepEqual(empty.entries, []);
    assert.equal(empty.next_since, 0);
    assert.equal(empty.hasMore, false);
    assert.equal(empty.matched, 0);

    // 完全没有采集状态：仍给形状稳定的结果，next_since=0；带游标时空页回退到 afterId。
    const none = network.networkList({ tabId: NO_CAPTURE_TAB });
    assert.deepEqual(none.entries, []);
    assert.equal(none.active, false);
    assert.equal(none.next_since, 0);
    assert.equal(none.hasMore, false);
    assert.equal(none.matched, 0);
    const noneCursor = network.networkList({ tabId: NO_CAPTURE_TAB, afterId: 42 });
    assert.deepEqual(noneCursor.entries, []);
    assert.equal(noneCursor.next_since, 42);
    assert.equal(noneCursor.hasMore, false);
    assert.equal(noneCursor.matched, 0);
  } finally {
    await cleanup(TAB);
    await cleanup(EMPTY_TAB);
  }
});

test('afterId：返回 id > afterId 的最前 limit 条（升序），next_since/hasMore 可无损续读', async () => {
  await startCapture();
  try {
    for (let seq = 1; seq <= 10; seq += 1) emitRequest(TAB, seq);

    const first = network.networkList({ tabId: TAB, afterId: 3, limit: 4 });
    assert.deepEqual(ids(first.entries), [4, 5, 6, 7], '游标之后的最前 4 条，而不是最近 4 条');
    assert.equal(first.next_since, 7);
    assert.equal(first.hasMore, true, '8..10 还没返回');
    assert.equal(first.matched, 7, 'id > 3 的命中总数');
    assert.equal(first.total, 10);
    assert.equal(first.returned, 4);
    assert.equal(first.afterId, 3);

    const second = network.networkList({ tabId: TAB, afterId: first.next_since, limit: 4 });
    assert.deepEqual(ids(second.entries), [8, 9, 10]);
    assert.equal(second.next_since, 10);
    assert.equal(second.hasMore, false);
    assert.equal(second.matched, 3);

    // 用 next_since 继续：已到末尾时返回空页，next_since 保持游标值，不倒退。
    const done = network.networkList({ tabId: TAB, afterId: second.next_since, limit: 4 });
    assert.deepEqual(ids(done.entries), []);
    assert.equal(done.next_since, 10);
    assert.equal(done.hasMore, false);

    // afterId=0 是合法起点（id 从 1 起）。
    const fromStart = network.networkList({ tabId: TAB, afterId: 0, limit: 3 });
    assert.deepEqual(ids(fromStart.entries), [1, 2, 3]);
    assert.equal(fromStart.next_since, 3);
    assert.equal(fromStart.hasMore, true);

    // 游标超过最新 id：空页，next_since 回退到 afterId。
    const ahead = network.networkList({ tabId: TAB, afterId: 999, limit: 5 });
    assert.deepEqual(ids(ahead.entries), []);
    assert.equal(ahead.next_since, 999);
    assert.equal(ahead.hasMore, false);
    assert.equal(ahead.matched, 0);

    // 字符串数字可被直接调用方接受；负数/非法值视为未给游标（保持旧的最近 N 条）。
    const numericString = network.networkList({ tabId: TAB, afterId: '3', limit: 2 });
    assert.deepEqual(ids(numericString.entries), [4, 5]);
    const negative = network.networkList({ tabId: TAB, afterId: -1, limit: 2 });
    assert.deepEqual(ids(negative.entries), [9, 10]);
    assert.equal(negative.next_since, 10);
  } finally {
    await cleanup(TAB);
  }
});

test('filter 与 afterId 组合：两者都满足才命中（method/urlContains）', async () => {
  await startCapture();
  try {
    // id 1..6：偶数 id 为 POST /post/N，奇数 id 为 GET /api/N。
    for (let seq = 1; seq <= 6; seq += 1) {
      const isPost = seq % 2 === 0;
      emitRequest(TAB, seq, {
        method: isPost ? 'POST' : 'GET',
        url: isPost ? 'https://x.test/post/' + seq : 'https://x.test/api/' + seq,
      });
    }

    const got = network.networkList({ tabId: TAB, filter: { method: 'GET' }, afterId: 2, limit: 10 });
    assert.deepEqual(ids(got.entries), [3, 5], 'id > 2 且 method=GET');
    assert.equal(got.next_since, 5);
    assert.equal(got.hasMore, false);
    assert.equal(got.matched, 2);

    const page = network.networkList({ tabId: TAB, filter: { method: 'GET' }, afterId: 0, limit: 1 });
    assert.deepEqual(ids(page.entries), [1]);
    assert.equal(page.next_since, 1);
    assert.equal(page.hasMore, true, '3 与 5 仍在 next_since 之后');
    assert.equal(page.matched, 3, 'id > 0 的 GET 命中 3 条（1/3/5）');

    const byUrl = network.networkList({ tabId: TAB, filter: { urlContains: '/post/' }, afterId: 0, limit: 10 });
    assert.deepEqual(ids(byUrl.entries), [2, 4, 6]);
    assert.equal(byUrl.next_since, 6);
  } finally {
    await cleanup(TAB);
  }
});

test('现有 since 语义不变：仍按 startedAt 时间戳过滤，不是序列游标', async () => {
  await startCapture();
  try {
    // startedAt = round(wallTime * 1000)；三条分别 1000000 / 1000100 / 1000200。
    emitRequest(TAB, 1, { wallTime: 1_000.0 });
    emitRequest(TAB, 2, { wallTime: 1_000.1 });
    emitRequest(TAB, 3, { wallTime: 1_000.2 });

    const sinceTs = network.networkList({ tabId: TAB, since: 1_000_100, limit: 10 });
    assert.deepEqual(ids(sinceTs.entries), [2, 3], 'startedAt >= since（等于包含）');
    assert.equal(sinceTs.next_since, 3);
    assert.equal(sinceTs.matched, 2);

    const later = network.networkList({ tabId: TAB, since: 1_000_150, limit: 10 });
    assert.deepEqual(ids(later.entries), [3]);

    // since 与 afterId 可同时使用（AND 语义）。
    const both = network.networkList({ tabId: TAB, since: 1_000_100, afterId: 2, limit: 10 });
    assert.deepEqual(ids(both.entries), [3]);
    assert.equal(both.next_since, 3);

    // 小数值（如 2）作为时间戳时不会误当序列游标过滤掉请求。
    const tiny = network.networkList({ tabId: TAB, since: 2, limit: 10 });
    assert.deepEqual(ids(tiny.entries), [1, 2, 3]);
  } finally {
    await cleanup(TAB);
  }
});

test('MAX_ENTRIES=500 环内无损分页：afterId=0 + next_since 覆盖全部保留条目', async () => {
  await startCapture();
  try {
    for (let seq = 1; seq <= 520; seq += 1) emitRequest(TAB, seq);

    // 环里只剩 21..520（500 条），state.seq=520。
    const defaultPage = network.networkList({ tabId: TAB, limit: 200 });
    assert.equal(defaultPage.total, 500, 'total 仍是旧语义：环内保留条数');
    assert.equal(defaultPage.afterId, undefined, '无游标时不回显 afterId');
    assert.equal(defaultPage.entries.length, 200);
    assert.deepEqual(ids(defaultPage.entries), Array.from({ length: 200 }, (_, index) => 321 + index));
    assert.equal(defaultPage.next_since, 520);

    // 从 afterId=0 开始，每页 200，用 next_since 续读；直到 hasMore=false。
    const seen = [];
    const pages = [];
    let cursor = 0;
    for (let guard = 0; guard < 10; guard += 1) {
      const page = network.networkList({ tabId: TAB, afterId: cursor, limit: 200 });
      pages.push(page);
      seen.push(...ids(page.entries));
      assert.equal(page.next_since, page.entries.length ? page.entries[page.entries.length - 1].id : cursor);
      if (!page.hasMore) break;
      cursor = page.next_since;
    }
    assert.deepEqual(pages.map((page) => page.entries.length), [200, 200, 100]);
    assert.deepEqual(pages.map((page) => page.hasMore), [true, true, false]);
    assert.equal(seen.length, 500);
    assert.deepEqual(seen, Array.from({ length: 500 }, (_, index) => 21 + index), '21..520 不重不漏');
    assert.equal(new Set(seen).size, 500);

    // limit 超过环容量时被夹到 500：一次取完。
    const all = network.networkList({ tabId: TAB, afterId: 0, limit: 1000 });
    assert.equal(all.entries.length, 500);
    assert.equal(all.next_since, 520);
    assert.equal(all.hasMore, false);
    assert.equal(all.matched, 500);

    // 无游标默认仍只给最近 200（与旧版一致）。
    assert.equal(network.networkList({ tabId: TAB }).entries.length, 200);
  } finally {
    await cleanup(TAB);
  }
});
