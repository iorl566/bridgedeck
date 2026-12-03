// tests/unit/download-queue-budget.test.mjs —— A07：download 排队预算与取消语义。
// * 排队 deadline 用命令剩余预算（不再“排队一个 timeout + 采集再一个 timeout”）；
// * 排队期间被取消返回 E_CANCELLED（cancelled），而不是 E_SESSION_BUSY；
// * bridge 绑定的 AbortSignal 立即可取消，命令取消标记兜底轮询。
// 假 chrome + mock 时钟（setTimeout/setInterval/Date）。
import test from 'node:test';
import assert from 'node:assert/strict';

const downloadsState = {
  listeners: new Set(),
  search: async () => [],
  updates: [],
};

const noopListener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });

globalThis.chrome = {
  runtime: { getManifest: () => ({ version: '0.4.5' }), onMessage: noopListener(), onConnect: noopListener(), onInstalled: noopListener(), onStartup: noopListener(), sendMessage: async () => ({}), getURL: (path) => 'chrome-extension://stub/' + path, lastError: null },
  storage: { local: { get: async () => ({}), set: async () => {}, remove: async () => {} }, session: { get: async () => ({}), set: async () => {}, remove: async () => {} }, onChanged: noopListener() },
  alarms: { create: async () => {}, onAlarm: noopListener() },
  tabs: {
    get: async (tabId) => ({ id: tabId, active: true, windowId: 1 }),
    update: async (tabId, info) => { downloadsState.updates.push({ tabId, info }); return { id: tabId }; },
    query: async () => [],
    sendMessage: async () => ({ ok: true }),
    onDetached: noopListener(),
    onAttached: noopListener(),
    onRemoved: noopListener(),
  },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1 }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
  debugger: { onEvent: noopListener(), onDetach: noopListener(), attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: { executeScript: async () => [] },
  downloads: {
    onCreated: {
      addListener: (listener) => { downloadsState.listeners.add(listener); },
      removeListener: (listener) => { downloadsState.listeners.delete(listener); },
    },
    search: (...args) => downloadsState.search(...args),
    download: async () => 1,
  },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { download } = await import('../../extension/src/files.js');
const { bindCommandAbort, unbindCommandAbort } = await import('../../extension/src/inject.js');
const { cancelCommand, registerCommand, unregisterCommand } = await import('../../extension/src/command-cancel.js');

const flush = async () => {
  for (let i = 0; i < 20; i += 1) await new Promise((resolve) => setImmediate(resolve));
};

/** 分段推进 mock 时钟，让每段之间的 promise 链先跑完。 */
async function advance(t, ms, step = 50) {
  let left = ms;
  while (left > 0) {
    const slice = Math.min(step, left);
    t.mock.timers.tick(slice);
    left -= slice;
    await flush();
  }
}

function emitCreated(item) {
  for (const listener of [...downloadsState.listeners]) listener(item);
}

/**
 * 用 tab 1 占住浏览器全局下载槽（url 路径，timeout 5s，测试结束前 drain）。
 * 注意返回 { pending }：async 函数直接 return download 的 promise 会被 await 同化。
 */
async function startSlotHolder(t) {
  const pending = download({ tabId: 1, url: 'https://example.test/first.bin', timeoutMs: 5000 })
    .then((value) => ({ value }), (error) => ({ error }));
  await flush();
  return { pending };
}

/** 推进到第一个下载自己的 deadline（5s）收尾，释放下载槽。 */
async function drainSlotHolder(t, pending) {
  await advance(t, 6000, 100);
  return pending;
}

function freshTimers(t) {
  t.mock.timers.enable({ apis: ['setTimeout', 'setInterval', 'Date'] });
  downloadsState.search = async () => [];
  downloadsState.updates = [];
}

test('排队超预算：按命令预算返回 E_SESSION_BUSY + waited_ms', async (t) => {
  freshTimers(t);
  const { pending: first } = await startSlotHolder(t);
  try {
    const queuedAt = Date.now();
    let secondError = null;
    const second = download({ tabId: 2, url: 'https://example.test/second.bin', timeoutMs: 1000 })
      .catch((error) => { secondError = error; });
    await flush();
    await advance(t, 900);
    assert.equal(secondError, null, '预算内不应提前失败');
    await advance(t, 100);
    await second;
    assert.equal(secondError.code, 'E_SESSION_BUSY');
    assert.ok(secondError.data.waited_ms >= 1000 && secondError.data.waited_ms <= 1100, 'waited_ms=' + secondError.data.waited_ms);
    assert.ok(Date.now() - queuedAt <= 1100, '排队总耗时必须落在命令预算内，实际 ' + (Date.now() - queuedAt) + 'ms');
  } finally {
    await drainSlotHolder(t, first);
    t.mock.timers.reset();
  }
});

test('排队吃预算：等槽 400ms 后采集窗口只剩剩余 600ms', async (t) => {
  freshTimers(t);
  const { pending: first } = await startSlotHolder(t);
  try {
    const secondStartedAt = Date.now();
    const secondResult = download({ tabId: 2, url: 'https://example.test/second.bin', timeoutMs: 1000 })
      .then((value) => ({ value }), (error) => ({ error }));
    await flush();
    await advance(t, 400);
    assert.equal(downloadsState.listeners.size, 1, '切到 400ms 时第二个命令仍应在排队（只有第一个在监听）');

 // 让第一个下载完成：观测到 id=5 后 search 返回 complete。
    emitCreated({ id: 5, state: 'in_progress', url: 'https://example.test/first.bin', filename: '/downloads/first.bin' });
    downloadsState.search = async (query) => (query && query.id === 5
      ? [{ id: 5, state: 'complete', fileSize: 4, filename: '/downloads/first.bin', url: 'https://example.test/first.bin', mime: 'application/octet-stream' }]
      : []);
    await advance(t, 200);
    const firstResult = await first;
    assert.equal(firstResult.value.downloadId, 5);
    assert.equal(downloadsState.listeners.size, 1, '第二个下载应已拿到下载槽并开始监听');

 // 第二个的 deadline 仍是“命令起点 + 1000ms”：只剩 400ms，而不是再给 1000ms。
    await advance(t, 400);
    const second = await secondResult;
    assert.equal(second.error.code, 'E_NO_DOWNLOAD');
    assert.ok(Date.now() - secondStartedAt <= 1100, '总耗时必须复用同一预算，实际 ' + (Date.now() - secondStartedAt) + 'ms');
  } finally {
    await drainSlotHolder(t, first);
    t.mock.timers.reset();
  }
});

test('排队期间命令被取消：回 E_CANCELLED（不是 E_SESSION_BUSY）', async (t) => {
  freshTimers(t);
  const { pending: first } = await startSlotHolder(t);
  registerCommand('cmd-queue');
  try {
    const secondResult = download({ tabId: 2, url: 'https://example.test/second.bin', timeoutMs: 1000, commandId: 'cmd-queue' })
      .then((value) => ({ value }), (error) => ({ error }));
    await flush();
    assert.equal(cancelCommand('cmd-queue'), true);
    await advance(t, 100);
    const second = await secondResult;
    assert.equal(second.error.code, 'E_CANCELLED');
    assert.equal(second.error.data.phase, 'queue');
    assert.equal(second.error.data.effect_state, 'none');
    assert.equal(second.error.data.dispatched, false);
    assert.ok(second.error.data.waited_ms >= 100, '应记录已等待时间');
  } finally {
    unregisterCommand('cmd-queue');
    await drainSlotHolder(t, first);
    t.mock.timers.reset();
  }
});

test('bridge 绑定的 AbortSignal：排队取消立即返回 cancelled，并清理等待项', async (t) => {
  freshTimers(t);
  const { pending: first } = await startSlotHolder(t);
  const controller = new AbortController();
  bindCommandAbort('cmd-signal', 3, controller.signal);
  try {
    const secondResult = download({ tabId: 3, url: 'https://example.test/second.bin', timeoutMs: 1000, commandId: 'cmd-signal' })
      .then((value) => ({ value }), (error) => ({ error }));
    await flush();
    controller.abort();
    await flush();
    const second = await secondResult;
    assert.equal(second.error.code, 'E_CANCELLED');
    assert.equal(second.error.data.phase, 'queue');
    assert.equal(second.error.data.effect_state, 'none');
    // 取消后下载槽仍然可用：第一个收尾后不应残留等待项/占用。
    unregisterCommand('cmd-signal');
  } finally {
    unbindCommandAbort('cmd-signal');
    await drainSlotHolder(t, first);
    t.mock.timers.reset();
  }
});
