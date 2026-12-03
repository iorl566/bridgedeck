// tests/unit/file-chooser-fencing.test.mjs —— file chooser 拦截的 fencing/TTL（site 审计 S8）。
//
// 行为断言：注入假 cdpSend/execPage/onEvent/sleep，只跑 extension/src/tools/file-transfer.js 的 upload，
// 不起真浏览器。要求：TTL 到点/取消/异常路径都必须用 {enabled:false,cancel:true} 关闭拦截，
// 派发前取消则不开拦截、不产生任何 CDP 副作用。
import test from 'node:test';
import assert from 'node:assert/strict';

// 扩展 runtime 顶层会读 chrome（storage/tabs/debugger 等）；先装最小 stub 再动态导入。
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

const { upload, CHOOSER_INTERCEPT_TTL_MS } = await import('../../extension/src/tools/file-transfer.js');

const INTERCEPT = 'Page.setInterceptFileChooserDialog';

/**
 * 假运行时：记录每次 cdpSend，页面调用按名字返回夹具。
 * onSend 可在某个 CDP 调用后触发（模拟派发中取消）。
 */
function harness({ onSend, pageOverride } = {}) {
  const calls = [];
  const pageCalls = [];
  const released = [];
  let handle = null;
  let dbg = null;
  const send = async (tabId, method, params) => {
    calls.push({ tabId, method, params });
    if (onSend) await onSend(method, params, calls);
    return {};
  };
  const execPage = async (tabId, name, args) => {
    pageCalls.push({ name, args });
    if (pageOverride) {
      const result = await pageOverride(name, args, pageCalls);
      if (result !== undefined) return result;
    }
    if (name === 'upload-probe') return { isFileInput: false };
    if (name === 'element-rect') return { x: 100, y: 120, width: 80, height: 30 };
    return {};
  };
  const deps = {
    cdpSend: send,
    execPage,
    getTab: async () => ({ id: 1 }),
    acquire: async () => {
      if (!dbg) dbg = { tabId: 1, handlers: new Map() };
      return dbg;
    },
    release: async (tabId, feature) => {
      released.push(feature);
    },
    onEvent: (state, method, handler) => {
      handle = handler;
      return () => {
        handle = null;
      };
    },
    // 不真的等 100/200ms：上限 5ms，保持计时语义但让测试快。
    sleep: (ms) => new Promise((resolve) => setTimeout(resolve, Math.min(Number(ms) || 0, 5))),
  };
  return {
    calls,
    pageCalls,
    released,
    deps,
    emitChooser: (event) => {
      if (handle) handle(event);
    },
  };
}

const interceptCalls = (calls) => calls.filter((call) => call.method === INTERCEPT);
const closeCalls = (calls) => interceptCalls(calls).filter((call) => call.params && call.params.enabled === false);
const dragCalls = (calls) => calls.filter((call) => call.method === 'Input.dispatchDragEvent');

function baseParams(extra = {}) {
  return { tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], ...extra };
}

test('TTL 常量是 15s 上限', () => {
  assert.equal(CHOOSER_INTERCEPT_TTL_MS, 15000);
});

test('超时路径：TTL 到点自动 disable（cancel:true）并抛 E_NO_FILE_CHOOSER', async () => {
  const h = harness();
  const started = Date.now();
  await assert.rejects(upload(baseParams({ timeoutMs: 120 }), { deps: h.deps }), (error) => {
    assert.equal(error.code, 'E_NO_FILE_CHOOSER');
    assert.equal(error.data.phase, 'chooser-wait');
    assert.equal(error.data.chooserSeen, false, '没看到 chooser 必须如实回报');
    assert.equal(error.data.armed, false, '抛错时拦截必须已关闭');
    assert.equal(error.data.ttlMs, 120, 'TTL 应取调用方剩余预算（120ms）而不是固定 5000');
    return true;
  });
  assert.ok(Date.now() - started < 3000, 'TTL 到点要立刻返回，不能死等');
  const armed = interceptCalls(h.calls);
  assert.equal(armed.length, 2, '只应 armed 一次、closed 一次');
  assert.equal(armed[0].params.enabled, true, '必须先开启拦截再点击');
  const closed = closeCalls(h.calls);
  assert.equal(closed.length, 1, '关闭必须幂等，只发一次');
  assert.equal(closed[0].params.cancel, true, '关闭必须带 cancel:true，放掉待处理的原生对话框');
  assert.ok(h.released.includes('upload'), '超时也要 release 上传事务');
  assert.equal(dragCalls(h.calls).length, 0);
});

test('取消路径：派发后取消 → disable 被调用并抛 E_CANCELLED，不写文件', async () => {
  const controller = new AbortController();
  const h = harness({
    onSend: (method, params) => {
      if (method === 'Input.dispatchMouseEvent' && params.type === 'mouseReleased') controller.abort();
    },
  });
  await assert.rejects(upload(baseParams({ timeoutMs: 5000 }), { deps: h.deps, signal: controller.signal }), (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.equal(error.data.phase, 'wait');
    assert.equal(error.data.dispatched, 'click');
    return true;
  });
  const closed = closeCalls(h.calls);
  assert.equal(closed.length, 1, '取消路径也必须关闭拦截');
  assert.equal(closed[0].params.cancel, true);
  assert.ok(!h.calls.some((call) => call.method === 'DOM.setFileInputFiles'), '取消后不得再写文件');
  assert.ok(h.released.includes('upload'));
});

test('派发前取消：不开拦截、不点击、无任何 CDP 副作用', async () => {
  const controller = new AbortController();
  controller.abort();
  const h = harness();
  await assert.rejects(upload(baseParams(), { deps: h.deps, signal: controller.signal }), (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.equal(error.data.phase, 'pre-dispatch');
    assert.equal(error.data.dispatched, 'none');
    return true;
  });
  assert.equal(h.calls.length, 0, '派发前取消不能产生任何 CDP 调用（尤其不能开启拦截）');
  assert.equal(interceptCalls(h.calls).length, 0);
  assert.deepEqual(h.released, [], '没 acquire 就不该 release');
});

test('异常路径：拦截开启后页面调用抛错 → finally 仍关闭拦截', async () => {
  const h = harness({
    pageOverride: (name) => {
      if (name === 'element-rect') throw Object.assign(new Error('页面不可用'), { code: 'E_PAGE_ERROR' });
      return undefined;
    },
  });
  await assert.rejects(upload(baseParams({ timeoutMs: 5000 }), { deps: h.deps }), (error) => {
    assert.equal(error.code, 'E_PAGE_ERROR');
    return true;
  });
  const closed = closeCalls(h.calls);
  assert.equal(closed.length, 1, '异常路径也必须关闭拦截');
  assert.equal(closed[0].params.cancel, true);
  assert.ok(h.released.includes('upload'), '异常路径也要 release 上传事务');
});

test('正常拦截到 chooser：赋路径后关闭拦截，成功字段不回归', async () => {
  const h = harness();
  const pending = upload(baseParams({ timeoutMs: 5000 }), { deps: h.deps });
  // 模拟页面在点击后打开文件选择器（next tick 让点击流程先跑完）。
  setTimeout(() => h.emitChooser({ backendNodeId: 42 }), 30);
  const result = await pending;
  assert.equal(result.ok, true);
  assert.equal(result.via, 'chooser');
  assert.deepEqual(result.names, ['a.txt']);
  const setFiles = h.calls.filter((call) => call.method === 'DOM.setFileInputFiles');
  assert.equal(setFiles.length, 1);
  assert.equal(setFiles[0].params.backendNodeId, 42);
  const closed = closeCalls(h.calls);
  assert.equal(closed.length, 1, '成功路径也要关闭拦截');
  assert.equal(closed[0].params.cancel, true);
  assert.ok(h.released.includes('upload'));
});
