// tests/unit/extension-tab-lifecycle.test.mjs —— 扩展侧标签生命周期（A#11a / A#11b，chrome stub）。
//
// 直接 import extension/src/bridge.js（chrome stub + 假 WebSocket 完成 hello 握手），断言：
// - tabs.onReplaced：受控集合/tab 策略/别名/引用注册表/影子引用/接管/输入窗口按“先写新、再删旧”迁移；
//   新 tab 不被误标受控；向 daemon 发 tab-replaced（含 removedTabId/addedTabId/windowId/url/title）；
// - tabs.onRemoved：清理 control 状态/受控集合/观察/帧/引用等死缓存；向 daemon 发 tab-removed（兼容旧名）
//   并带 windowId / isWindowClosing（BSK 0.7 事件契约）；
// - 非法替换（added==removed）不发送事件。
import test from 'node:test';
import assert from 'node:assert/strict';

const listeners = new Map();
function makeListener(name) {
  return {
    addListener(fn) {
      const set = listeners.get(name) ?? new Set();
      set.add(fn);
      listeners.set(name, set);
    },
    removeListener(fn) {
      listeners.get(name)?.delete(fn);
    },
  };
}
function emit(name, ...args) {
  for (const fn of listeners.get(name) ?? []) fn(...args);
}

const state = {
  session: {},
  local: {},
  tabs: new Map(),
  windows: new Map(),
  sockets: [],
  lastPort: undefined,
  clickPermissions: true,
};

function addTab(id, windowId, url, title = '') {
  const tab = { id, windowId, url, title, active: id === 7, status: 'complete' };
  state.tabs.set(id, tab);
  return tab;
}

const chromeApi = {
  runtime: {
    getManifest: () => ({ version: '0.4.5' }),
    onMessage: makeListener('runtime.onMessage'),
    onConnect: makeListener('runtime.onConnect'),
    onInstalled: makeListener('runtime.onInstalled'),
    onStartup: makeListener('runtime.onStartup'),
    sendMessage: async () => ({}),
    getURL: (p) => 'chrome-extension://stub/' + p,
    lastError: null,
  },
  storage: {
    local: {
      get: async (key) => {
        if (typeof key === 'string') return { [key]: state.local[key] };
        if (Array.isArray(key)) return Object.fromEntries(key.map((k) => [k, state.local[k]]));
        return { ...state.local };
      },
      set: async (props) => { Object.assign(state.local, props || {}); },
      remove: async (key) => { for (const k of Array.isArray(key) ? key : [key]) delete state.local[k]; },
    },
    session: {
      get: async (key) => {
        if (typeof key === 'string') return { [key]: state.session[key] };
        if (Array.isArray(key)) return Object.fromEntries(key.map((k) => [k, state.session[k]]));
        return { ...state.session };
      },
      set: async (props) => {
        Object.assign(state.session, props || {});
        if (props && props['bb.lastPort'] !== undefined) state.lastPort = props['bb.lastPort'];
      },
      remove: async (key) => { for (const k of Array.isArray(key) ? key : [key]) delete state.session[k]; },
    },
    onChanged: makeListener('storage.onChanged'),
  },
  alarms: { create: async () => {}, onAlarm: makeListener('alarms.onAlarm') },
  tabs: {
    onRemoved: makeListener('tabs.onRemoved'),
    onUpdated: makeListener('tabs.onUpdated'),
    onCreated: makeListener('tabs.onCreated'),
    onActivated: makeListener('tabs.onActivated'),
    onDetached: makeListener('tabs.onDetached'),
    onAttached: makeListener('tabs.onAttached'),
    onReplaced: makeListener('tabs.onReplaced'),
    query: async (info = {}) => {
      const all = [...state.tabs.values()];
      if (Number.isInteger(info.windowId)) return all.filter((tab) => tab.windowId === info.windowId);
      return all;
    },
    get: async (id) => {
      const tab = state.tabs.get(Number(id));
      if (!tab) throw new Error('No tab with id: ' + id);
      return tab;
    },
    create: async (props = {}) => {
      const id = 900 + state.tabs.size;
      return addTab(id, props.windowId ?? 111, props.url ?? 'about:blank');
    },
    remove: async (id) => { state.tabs.delete(Number(id)); },
    update: async () => ({}),
    move: async () => {},
    reload: async () => {},
    captureVisibleTab: async () => 'data:image/png;base64,',
  },
  windows: {
    onCreated: makeListener('windows.onCreated'),
    onRemoved: makeListener('windows.onRemoved'),
    getLastFocused: async () => ({ id: 500 }),
    get: async (id) => state.windows.get(Number(id)) || { id: Number(id), type: 'normal', tabs: [] },
    create: async () => ({ id: 111, tabs: [{ id: 222, windowId: 111 }] }),
    update: async () => ({}),
    getAll: async () => [
      { id: 111, type: 'normal', focused: false },
      { id: 500, type: 'normal', focused: true },
    ],
  },
  debugger: {
    onEvent: makeListener('debugger.onEvent'),
    onDetach: makeListener('debugger.onDetach'),
    attach: async () => {},
    detach: async () => {},
    sendCommand: async () => ({}),
  },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: { executeScript: async () => [] },
  webRequest: {
    onBeforeRequest: makeListener('webRequest.onBeforeRequest'),
    onSendHeaders: makeListener('webRequest.onSendHeaders'),
    onCompleted: makeListener('webRequest.onCompleted'),
    onErrorOccurred: makeListener('webRequest.onErrorOccurred'),
  },
  downloads: { onCreated: makeListener('downloads.onCreated'), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
  idle: { setDetectionInterval: () => {}, onStateChanged: makeListener('idle.onStateChanged') },
};

globalThis.chrome = chromeApi;

// 假 WebSocket：自动 open、对 hello 回 hello-ack，并记录扩展发出的所有帧。
globalThis.WebSocket = class FakeWebSocket {
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.sent = [];
    state.sockets.push(this);
    setTimeout(() => {
      if (this.readyState !== 0) return;
      this.readyState = 1;
      try { this.onopen && this.onopen({}); } catch { /* 忽略 */ }
    }, 0);
  }
  send(raw) {
    let message = null;
    try { message = JSON.parse(String(raw)); } catch { message = null; }
    if (message) this.sent.push(message);
    if (message && message.type === 'hello') {
      setTimeout(() => {
        try {
          this.onmessage && this.onmessage({ data: JSON.stringify({ type: 'hello-ack', protocol: '2.0', instanceId: 'ext-test-1', daemonVersion: '0.4.5' }) });
        } catch { /* 忽略 */ }
      }, 0);
    }
  }
  close() {
    this.readyState = 3;
    try { this.onclose && this.onclose({ code: 1000, reason: '' }); } catch { /* 忽略 */ }
  }
};

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
async function waitFor(predicate, timeoutMs = 3000, label = 'condition') {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return true;
    await sleep(10);
  }
  throw new Error('timeout waiting for ' + label);
}

async function main() {
  addTab(7, 111, 'https://old.test/page', 'Old');
  addTab(8, 111, 'https://other.test/', 'Other');
  addTab(17, 111, 'https://new.test/page', 'New');
  state.session['bb.controlledTabs'] = [7, 8];
  state.session['bb.agentWindowIds'] = [111];
  state.local['bb.tabPolicies.v2'] = {
    7: { readOnly: true, allowedOrigins: ['https://old.test'], keepOpen: true, url: 'https://old.test/page', windowId: 111, updatedAt: 1 },
  };
  state.local['bb.tabAliases.v2'] = {
    work: { tabId: 7, url: 'https://old.test/page', windowId: 111, updatedAt: 1 },
  };

  await import(new URL('../../extension/src/tabs.js', import.meta.url).href);
  const policyModule = await import(new URL('../../extension/src/tab-policy.js', import.meta.url).href);
  const aliasModule = await import(new URL('../../extension/src/tab-alias.js', import.meta.url).href);
  const { readControlledTabs } = await import(new URL('../../extension/src/controlled-tabs.js', import.meta.url).href);
  const { refRegistry, shadowRefs, recentFillFocus, inputFocusCache } = await import(new URL('../../extension/src/tools/state.js', import.meta.url).href);
  await import(new URL('../../extension/src/bridge.js', import.meta.url).href);
  await waitFor(() => state.lastPort !== undefined, 4000, 'extension hello handshake');
  const socket = state.sockets[0];
  assert.ok(socket && socket.sent.some((msg) => msg.type === 'hello'), '扩展应完成 hello 握手');

  const events = (name) => socket.sent.filter((msg) => msg.type === 'event' && msg.event === name);

  // —— 1. 非法替换（added==removed）：不迁移、不发事件 ——
  emit('tabs.onReplaced', 7, 7);
  await sleep(40);
  assert.equal(events('tab-replaced').length, 0, '非法替换不应通知 daemon');
  assert.deepEqual((await readControlledTabs()).sort(), [7, 8]);

  // —— 2. 预置按 tabId 记账的状态，然后模拟 Chrome 替换 7 → 17 ——
  refRegistry.byTab.set(7, new Map([['@e1', { ref: '@e1', role: 'button' }]]));
  refRegistry.generations.set(7, 3);
  refRegistry.documents.set(7, 'doc-7');
  shadowRefs.set(7, new Map([['@e1', { ref: '@e1' }]]));
  recentFillFocus.set(7, { ref: '@e1', at: 1 });
  inputFocusCache.set(7, 12345);

  emit('tabs.onReplaced', 17, 7);
  await waitFor(() => events('tab-replaced').length === 1, 3000, 'tab-replaced event');
  const replaced = events('tab-replaced')[0];
  assert.equal(replaced.params.removedTabId, 7);
  assert.equal(replaced.params.addedTabId, 17);
  assert.equal(replaced.params.windowId, 111);
  assert.equal(replaced.params.url, 'https://new.test/page');
  assert.equal(replaced.params.title, 'New');

  // 受控集合：7 → 17，8 保留；没有把非受控的新 tab 顺手标成受控。
  const controlled = await waitForValue(async () => {
    const list = await readControlledTabs();
    return list.includes(17) && !list.includes(7) ? list : null;
  }, 3000, 'controlledTabs migration');
  assert.deepEqual(controlled.slice().sort((a, b) => a - b), [8, 17]);

  // tab 策略/别名迁到新 id，旧 id 清掉。
  const policyNew = await policyModule.getTabPolicy(17);
  assert.equal(policyNew.readOnly, true);
  assert.equal(policyNew.keepOpen, true);
  assert.deepEqual(policyNew.allowedOrigins, ['https://old.test']);
  const policyOld = await policyModule.getTabPolicy(7);
  assert.equal(policyOld.readOnly, false);
  assert.equal(policyOld.keepOpen, false);
  const aliases = await aliasModule.listTabAliases();
  assert.equal(aliases.work, 17);

  // 引用注册表 / 影子引用 / 填充焦点 / 输入焦点缓存：7 → 17。
  assert.equal(refRegistry.byTab.has(7), false);
  assert.equal(refRegistry.byTab.has(17), true);
  assert.equal(refRegistry.byTab.get(17).get('@e1').role, 'button');
  assert.equal(refRegistry.generations.get(17), 3);
  assert.equal(refRegistry.generations.has(7), false);
  assert.equal(refRegistry.documents.get(17), 'doc-7');
  assert.equal(shadowRefs.has(7), false);
  assert.equal(shadowRefs.get(17).has('@e1'), true);
  assert.deepEqual(recentFillFocus.get(17), { ref: '@e1', at: 1 });
  assert.equal(recentFillFocus.has(7), false);
  assert.equal(inputFocusCache.get(17), 12345);
  assert.equal(inputFocusCache.has(7), false);

  // control 状态/观察缓存等不可迁移项：源码断言确保旧 id 被清理（forgetTabCaches/migrateTabCaches 在 dispatch.js）。
  const { readFileSync } = await import('node:fs');
  const bridgeSource = readFileSync(new URL('../../extension/src/bridge.js', import.meta.url), 'utf8');
  const dispatchSource = readFileSync(new URL('../../extension/src/dispatch.js', import.meta.url), 'utf8');
  assert.match(dispatchSource, /forgetControl\(removedTabId\)/, 'tab 替换必须清掉旧 tab 的 control 状态');
  assert.match(dispatchSource, /clearObservationCache\(removedTabId\)/, 'tab 替换必须清掉旧 tab 的观察缓存');
  assert.match(dispatchSource, /forgetControl\(tabId\)/, 'tab 关闭必须清掉 control 状态');
  assert.match(dispatchSource, /replaceAgentInput\(addedTabId, removedTabId\)/, 'tab 替换必须迁移 Agent 输入窗口/串行链');
  assert.match(dispatchSource, /removeControlledTab\(tabId\)/, 'tab 关闭必须清掉受控集合里的死 id');
  assert.match(bridgeSource, /forgetTabCaches\(tabId\)/, 'tab 关闭必须调用死缓存清理');
  assert.match(bridgeSource, /migrateTabCaches\(addedTabId, removedTabId\)/, 'tab 替换必须调用缓存迁移');

  // —— 3. tab 关闭：清理死缓存 + 发 tab-removed（带 windowId/isWindowClosing） ——
  state.tabs.delete(8);
  emit('tabs.onRemoved', 8, { windowId: 111, isWindowClosing: false });
  await waitFor(() => events('tab-removed').length === 1, 3000, 'tab-removed event');
  const closed = events('tab-removed')[0];
  assert.equal(closed.params.tabId, 8);
  assert.equal(closed.params.windowId, 111);
  assert.equal(closed.params.isWindowClosing, false);
  const controlledAfterClose = await waitForValue(async () => {
    const list = await readControlledTabs();
    return list.includes(8) ? null : list;
  }, 3000, 'controlledTabs cleanup');
  assert.deepEqual(controlledAfterClose, [17]);

  // 窗口整体关闭（isWindowClosing=true）：仍发事件并带标记（daemon 侧按 tab 逐个清理，幂等）。
  state.tabs.delete(17);
  emit('tabs.onRemoved', 17, { windowId: 111, isWindowClosing: true });
  await waitFor(() => events('tab-removed').length === 2, 3000, 'tab-removed window closing');
  const windowClosing = events('tab-removed')[1];
  assert.equal(windowClosing.params.tabId, 17);
  assert.equal(windowClosing.params.windowId, 111);
  assert.equal(windowClosing.params.isWindowClosing, true);
  await waitForValue(async () => {
    const list = await readControlledTabs();
    return list.length === 0 ? list : null;
  }, 3000, 'controlledTabs final cleanup');

  console.log('PASS  extension tab lifecycle: replaced migrated / removed cleaned / events carry windowId+isWindowClosing');
}

async function waitForValue(fn, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    last = await fn();
    if (last) return last;
    await sleep(15);
  }
  throw new Error('timeout waiting for ' + label);
}

test('扩展标签生命周期（replaced/removed）', { timeout: 30000 }, async () => {
  await main();
});
