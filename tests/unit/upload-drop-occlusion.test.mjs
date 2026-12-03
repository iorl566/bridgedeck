// tests/unit/upload-drop-occlusion.test.mjs —— upload --mode drop 的落点/遮挡夹具（site 审计 S9）。
//
// 断言：目标点被遮挡（或不可达）时必须在 acquire / 任何 drag 事件之前拒绝；
// 落点确实到达目标时正常发 dragEnter → dragOver → drop，成功字段不回归。
// 用假 cdpSend/execPage/sleep 注入，不起真浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';

// 扩展 runtime 顶层会读 chrome；先装最小 stub 再动态导入。
const listener = () => ({ addListener() {}, removeListener() {} });
if (!globalThis.chrome) {
  globalThis.chrome = {
    runtime: {
      onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(),
      sendMessage: async () => ({}), getURL: (p) => 'chrome-extension://stub/' + p, lastError: null,
      getManifest: () => ({ version: '0.1.2' }),
    },
    storage: {
      session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
      local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
      onChanged: listener(),
    },
    alarms: { create: async () => {}, onAlarm: listener() },
    tabs: {
      onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
      query: async () => [], get: async () => ({ id: 1 }),
    },
    debugger: {
      onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {},
      sendCommand: async () => ({}),
    },
    scripting: { executeScript: async () => [] },
  };
}

const { upload } = await import('../../extension/src/tools/file-transfer.js');

/**
 * 假运行时：hit-test / actionability 按夹具返回；记录 CDP 与页面调用。
 * hit 为 Error 时模拟老页面库没有 hit-test（抛错）。
 */
function harness({ hit, actionable } = {}) {
  const calls = [];
  const pageCalls = [];
  const features = { acquired: [], released: [] };
  const send = async (tabId, method, params) => {
    calls.push({ tabId, method, params });
    return {};
  };
  const execPage = async (tabId, name, args) => {
    pageCalls.push({ name, args });
    if (name === 'element-rect') return { x: 20, y: 40, width: 200, height: 60 };
    if (name === 'hit-test') {
      if (hit instanceof Error) throw hit;
      if (hit !== undefined) return hit;
      return { state: 'self', occludedBy: null };
    }
    if (name === 'actionability') {
      if (actionable !== undefined) return actionable;
      return { ok: true };
    }
    return {};
  };
  const deps = {
    cdpSend: send,
    execPage,
    getTab: async () => ({ id: 1 }),
    acquire: async (tabId, feature) => {
      features.acquired.push(feature);
      return { tabId, handlers: new Map() };
    },
    release: async (tabId, feature) => {
      features.released.push(feature);
    },
    onEvent: () => () => {},
    sleep: () => Promise.resolve(),
  };
  return { calls, pageCalls, features, deps };
}

const dropParams = (extra = {}) => ({ tabId: 1, mode: 'drop', ref: '@editor', paths: ['C:\\tmp\\a.txt', 'C:\\tmp\\b.png'], ...extra });
const dragCalls = (calls) => calls.filter((call) => call.method === 'Input.dispatchDragEvent');
const pageNames = (pageCalls) => pageCalls.map((call) => call.name);

test('目标点被遮挡：drop 之前拒绝，cdpSend 没有任何 drag 事件', async () => {
  const occluder = { tag: 'div', id: 'sticky-header', role: null };
  const h = harness({ hit: { state: 'blocked', occludedBy: occluder, rect: { x: 20, y: 40, w: 200, h: 60 } } });
  await assert.rejects(upload(dropParams(), { deps: h.deps }), (error) => {
    assert.equal(error.code, 'E_NOT_ACTIONABLE');
    assert.equal(error.data.reason, 'drop_target_occluded');
    assert.equal(error.data.state, 'blocked');
    assert.deepEqual(error.data.occludedBy, occluder);
    assert.equal(error.data.dispatched, false, '被遮挡时必须声明 dispatched:false');
    assert.equal(error.data.via, 'hit-test');
    return true;
  });
  assert.equal(dragCalls(h.calls).length, 0, '被遮挡的目标绝不能收到 dragEnter/dragOver/drop');
  assert.deepEqual(h.features.acquired, [], '拒绝发生在 acquire 之前，不应持有 drop 事务');
  assert.ok(pageNames(h.pageCalls).includes('hit-test'), 'drop 前必须做 elementFromPoint 落点校验');
});

test('落点不可达（hidden/offscreen 等）：同样在派发前拒绝', async () => {
  const h = harness({ hit: { state: 'hidden', occludedBy: null } });
  await assert.rejects(upload(dropParams(), { deps: h.deps }), (error) => {
    assert.equal(error.code, 'E_NOT_ACTIONABLE');
    assert.equal(error.data.reason, 'drop_target_unreachable');
    assert.equal(error.data.state, 'hidden');
    assert.equal(error.data.dispatched, false);
    return true;
  });
  assert.equal(dragCalls(h.calls).length, 0);
  assert.deepEqual(h.features.acquired, []);
});

test('老页面库没有 hit-test：退回 actionability，遮挡仍在派发前拒绝', async () => {
  const occluder = { tag: 'dialog', id: 'cookie-banner', role: 'dialog' };
  const h = harness({ hit: new Error('unknown method hit-test'), actionable: { ok: false, reason: 'occluded', occludedBy: occluder } });
  await assert.rejects(upload(dropParams(), { deps: h.deps }), (error) => {
    assert.equal(error.code, 'E_NOT_ACTIONABLE');
    assert.equal(error.data.reason, 'drop_target_occluded');
    assert.deepEqual(error.data.occludedBy, occluder);
    assert.equal(error.data.via, 'actionability');
    assert.equal(error.data.dispatched, false);
    return true;
  });
  assert.equal(dragCalls(h.calls).length, 0);
  assert.deepEqual(h.features.acquired, []);
});

test('落点到达目标：正常 dragEnter → dragOver → drop，成功字段不回归', async () => {
  const h = harness({ hit: { state: 'descendant', occludedBy: null } });
  const result = await upload(dropParams(), { deps: h.deps });
  assert.equal(result.ok, true);
  assert.equal(result.via, 'drop');
  assert.deepEqual(result.names, ['a.txt', 'b.png']);
  assert.deepEqual(dragCalls(h.calls).map((call) => call.params.type), ['dragEnter', 'dragOver', 'drop']);
  assert.deepEqual(h.features.acquired, ['upload-drop']);
  assert.deepEqual(h.features.released, ['upload-drop']);
  // 落点取目标矩形中心：(20+100, 40+30)
  const drop = dragCalls(h.calls).find((call) => call.params.type === 'drop');
  assert.equal(drop.params.x, 120);
  assert.equal(drop.params.y, 70);
});
