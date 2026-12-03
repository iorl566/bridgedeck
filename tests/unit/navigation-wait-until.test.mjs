// tests/unit/navigation-wait-until.test.mjs —— navigate 的 wait_until 四阶段真实落地。
//
// chrome 桩覆盖 tabs.get/update + scripting.executeScript：
//   - commit：pendingUrl 出现即返回（不注入页面）；
//   - domcontentloaded：readyState=interactive 即返回；
//   - networkidle：资源计数连续 500ms 不增长后返回；
//   - 超时返回 timedOut:true 而不是抛错；
//   - load 仍走 waitForLoad（不触发页面注入探测）。
import test from 'node:test';
import assert from 'node:assert/strict';

const listener = () => ({ addListener() {}, removeListener() {} });

const state = {
  tab: { id: 9, windowId: 1, url: 'about:blank', title: '', status: 'complete' },
  afterUpdate: null,
  probe: () => ({ readyState: 'complete', resources: 0 }),
  probeError: null,
  probeCalls: 0,
  pageCalls: 0,
  updates: [],
};

globalThis.WebSocket = class {
  constructor() { this.readyState = 0; }
  send() {}
  close() {}
};

globalThis.chrome = {
  runtime: {
    getManifest: () => ({ version: '0.1.2' }),
    onMessage: listener(),
    onConnect: listener(),
    onInstalled: listener(),
    onStartup: listener(),
    sendMessage: async () => ({}),
    getURL: (path) => 'chrome-extension://stub/' + path,
    lastError: null,
  },
  storage: {
    local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  tabs: {
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
    onActivated: listener(),
    onDetached: listener(),
    onAttached: listener(),
    query: async () => [],
    get: async (tabId) => ({ ...state.tab, id: tabId }),
    update: async (tabId, props) => {
      state.updates.push(props);
      if (state.afterUpdate) state.afterUpdate(props);
      return { ...state.tab, id: tabId };
    },
    reload: async () => {
      state.updates.push({ reload: true });
      if (state.afterUpdate) state.afterUpdate({});
      return {};
    },
  },
  windows: {
    onRemoved: listener(),
    getLastFocused: async () => ({ id: 1 }),
    get: async () => ({ id: 1, type: 'normal' }),
    create: async () => ({ id: 1 }),
    update: async () => ({}),
    getAll: async () => [],
  },
  debugger: { onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: {
    executeScript: async (options = {}) => {
      if (Array.isArray(options.files) && options.files.length) return [];
      // execPage(...) 的页面能力库调用：只有 reset-refs 这类收尾注入，直接回成功。
      if (Array.isArray(options.args)) {
        state.pageCalls += 1;
        return [{ result: { ok: true, result: { ok: true } } }];
      }
      state.probeCalls += 1;
      if (state.probeError) throw new Error(state.probeError);
      return [{ result: state.probe(state.probeCalls) }];
    },
  },
  webNavigation: {
    onCommitted: listener(),
    getAllFrames: async () => [{ frameId: 0 }],
  },
  webRequest: {
    onBeforeRequest: listener(),
    onSendHeaders: listener(),
    onCompleted: listener(),
    onErrorOccurred: listener(),
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { navigate } = await import('../../extension/src/tools/navigation.js');

function reset({ tab, afterUpdate, probe, probeError = null }) {
  state.tab = { id: 9, windowId: 1, title: '', status: 'complete', ...tab };
  state.afterUpdate = afterUpdate || null;
  state.probe = probe || (() => ({ readyState: 'complete', resources: 0 }));
  state.probeError = probeError;
  state.probeCalls = 0;
  state.pageCalls = 0;
  state.updates = [];
}

/** 普通跨文档导航：update 后进入 loading + pendingUrl。 */
function commitAfterUpdate(props) {
  state.tab = { ...state.tab, pendingUrl: props.url, status: 'loading' };
}

test('commit：pendingUrl 出现即返回 phase=commit，不做页面注入等待', async () => {
  reset({
    tab: { url: 'https://before.test/', status: 'complete', title: '旧页' },
    afterUpdate: commitAfterUpdate,
  });
  const startedAt = Date.now();
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'commit' });
  const elapsed = Date.now() - startedAt;
  assert.equal(result.phase, 'commit');
  assert.equal(result.timedOut, false);
  assert.equal(state.updates[0].url, 'https://after.test/');
  assert.equal(state.probeCalls, 0, 'commit 不应注入页面探测');
  assert.ok(elapsed < 1500, 'commit 应立即返回，实际 ' + elapsed + 'ms');
});

test('domcontentloaded：readyState=interactive 即返回', async () => {
  reset({
    tab: { url: 'https://before.test/', status: 'complete' },
    afterUpdate: commitAfterUpdate,
    probe: () => ({ readyState: 'interactive', resources: 2 }),
  });
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'domcontentloaded' });
  assert.equal(result.phase, 'domcontentloaded');
  assert.equal(result.timedOut, false);
  assert.equal(result.degraded, false);
  assert.ok(state.probeCalls >= 1, 'domcontentloaded 应轮询 document.readyState');
});

test('domcontentloaded：注入不可用时退回 tab.status=complete 并标 degraded', async () => {
  reset({
    tab: { url: 'https://before.test/', status: 'complete' },
    afterUpdate: () => {
      state.tab = { ...state.tab, url: 'https://after.test/', status: 'complete', title: '新页' };
    },
    probeError: 'Cannot access contents of url',
  });
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'domcontentloaded' });
  assert.equal(result.phase, 'domcontentloaded');
  assert.equal(result.timedOut, false);
  assert.equal(result.degraded, true);
});

test('networkidle：资源计数连续 500ms 不增长后返回', async () => {
  reset({
    tab: { url: 'https://before.test/', status: 'complete' },
    afterUpdate: () => {
      state.tab = { ...state.tab, url: 'https://after.test/', status: 'complete', title: '新页' };
    },
    // 资源数恒定：第一次记下基线，之后 500ms 静默窗口满足即返回。
    probe: () => ({ readyState: 'complete', resources: 4 }),
  });
  const startedAt = Date.now();
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'networkidle' });
  const elapsed = Date.now() - startedAt;
  assert.equal(result.phase, 'networkidle');
  assert.equal(result.timedOut, false);
  assert.ok(state.probeCalls >= 3, 'networkidle 应轮询资源计数，实际 ' + state.probeCalls + ' 次');
  assert.ok(elapsed >= 450, 'networkidle 至少要等满 500ms 静默窗口，实际 ' + elapsed + 'ms');
});

test('networkidle：资源持续增长时超时返回 timedOut:true 而不是抛错', async () => {
  reset({
    tab: { url: 'https://before.test/', status: 'complete' },
    afterUpdate: () => {
      state.tab = { ...state.tab, url: 'https://after.test/', status: 'complete' };
    },
    // 每次探测资源数都增长，永远不静默。
    probe: (calls) => ({ readyState: 'complete', resources: calls }),
  });
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'networkidle', timeoutMs: 260 });
  assert.equal(result.phase, 'networkidle');
  assert.equal(result.timedOut, true);
  assert.equal(result.degraded, false);
});

test('domcontentloaded 超时：返回 timedOut:true 而不是抛错', async () => {
  reset({
    tab: { url: 'https://before.test/', status: 'complete' },
    afterUpdate: commitAfterUpdate,
    probe: () => ({ readyState: 'loading', resources: 0 }),
  });
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'domcontentloaded', timeoutMs: 150 });
  assert.equal(result.phase, 'domcontentloaded');
  assert.equal(result.timedOut, true);
});

test('load：仍走 waitForLoad，不做页面注入探测', async () => {
  reset({
    tab: { url: 'about:blank', status: 'complete' },
    afterUpdate: () => {
      state.tab = { ...state.tab, url: 'https://after.test/', status: 'complete', title: '新页' };
    },
  });
  const result = await navigate({ tabId: 9, url: 'https://after.test/', waitUntil: 'load' });
  assert.equal(result.phase, 'load');
  assert.equal(result.timedOut, false);
  assert.equal(result.degraded, false);
  assert.equal(state.probeCalls, 0, 'load 不应改走 readyState 探测');
  assert.equal(result.url, 'https://after.test/');
  assert.equal(result.title, '新页');
});

test('缺省 waitUntil 视为 load（既有字段 url/title 保持）', async () => {
  reset({
    tab: { url: 'about:blank', status: 'complete' },
    afterUpdate: () => {
      state.tab = { ...state.tab, url: 'https://after.test/', status: 'complete' };
    },
  });
  const result = await navigate({ tabId: 9, url: 'https://after.test/' });
  assert.equal(result.phase, 'load');
  assert.equal(typeof result.url, 'string');
  assert.equal(typeof result.title, 'string');
});
