// tests/unit/capture-page-hidden.test.mjs
// 行为夹具：窗口最小化的整页截图必须干净拒绝为 page_hidden（E_PAGE_ERROR + data.reason），
// 而不是让底层 Page.captureScreenshot / captureVisibleTab 报模糊的 readback 失败。
//
// 假环境只提供 chrome/CDP/Canvas 替身，业务分支全部由真实的
// extension/src/screenshot.js 与 extension/src/tiled-capture.js 执行：
// * 最小化窗口：单张整页入口与分块入口都直接 page_hidden，Page.captureScreenshot 一次都不调用；
// * 正常窗口：继续原有路径（page-metrics → Page.captureScreenshot → 返回 via:'cdp'）；
// * CDP 报 hidden/not visible：统一转成 page_hidden（data.via 区分 cdp/tiled），且不回退 captureVisibleTab；
// * 焦点仿真照旧开启并在 finally 里关闭；windows.get 失败时降级继续。
import test from 'node:test';
import assert from 'node:assert/strict';

// ---------------------------------------------------------------------------
// 假浏览器环境
// ---------------------------------------------------------------------------
function fakePngBase64(width, height) {
  const bytes = Buffer.alloc(32);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(bytes, 0);
  bytes.writeUInt32BE(Math.max(1, Math.round(width)), 16);
  bytes.writeUInt32BE(Math.max(1, Math.round(height)), 20);
  return bytes.toString('base64');
}

function fakePngDataUrl(width, height) {
  return 'data:image/png;base64,' + fakePngBase64(width, height);
}

const listener = () => ({ addListener() {}, removeListener() {} });

const world = {
  windowState: 'normal',
  windowsGetError: null,
  metrics: { scrollWidth: 800, scrollHeight: 600, innerWidth: 800, innerHeight: 600, dpr: 1, scrollX: 0, scrollY: 0, fixedBands: [] },
  screenshotError: null,
  screenshotCalls: 0,
  captureVisibleCalls: 0,
  pageCalls: [],
  focusEmulation: [],
  scrollY: 0,
};

function resetWorld(options = {}) {
  world.windowState = options.windowState || 'normal';
  world.windowsGetError = options.windowsGetError || null;
  world.metrics = {
    scrollWidth: options.scrollWidth || 800,
    scrollHeight: options.scrollHeight || 600,
    innerWidth: options.innerWidth || 800,
    innerHeight: options.innerHeight || 600,
    dpr: options.dpr || 1,
    scrollX: 0,
    scrollY: 0,
    fixedBands: [],
  };
  world.screenshotError = options.screenshotError || null;
  world.screenshotCalls = 0;
  world.captureVisibleCalls = 0;
  world.pageCalls = [];
  world.focusEmulation = [];
  world.scrollY = 0;
}

function pageResponse(name, args) {
  world.pageCalls.push(name);
  if (name === 'page-metrics') return { ...world.metrics, scrollY: world.scrollY };
  if (name === 'scroll-to-y') {
    world.scrollY = Number(args && args.y) || 0;
    return { scrollY: world.scrollY };
  }
  return {};
}

class FakeOffscreenCanvas {
  constructor(width, height) {
    this.width = Math.max(1, Math.round(width));
    this.height = Math.max(1, Math.round(height));
  }
  getContext() {
    return { fillStyle: '', fillRect() {}, drawImage() {} };
  }
  async convertToBlob() {
    throw new Error('page_hidden 用例不应走到画布序列化');
  }
}

const chromeStub = {
  runtime: { getManifest: () => ({ version: 'test' }), lastError: null, getURL: (path) => 'chrome-extension://test/' + path },
  tabs: {
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://fake.test/doc', pendingUrl: '', active: true }),
    query: async () => [],
    captureVisibleTab: async () => {
      world.captureVisibleCalls += 1;
      return fakePngDataUrl(world.metrics.innerWidth, world.metrics.innerHeight);
    },
    update: async () => ({}),
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
    onActivated: listener(),
    onDetached: listener(),
    onAttached: listener(),
  },
  windows: {
    get: async (windowId) => {
      if (world.windowsGetError) throw new Error(world.windowsGetError);
      return { id: windowId, type: 'normal', state: world.windowState };
    },
    getLastFocused: async () => ({ id: 1 }),
    update: async () => ({}),
    getAll: async () => [],
  },
  debugger: {
    attach: async () => {},
    detach: async () => {},
    onEvent: listener(),
    onDetach: listener(),
    sendCommand: async (_target, method, params) => {
      if (method === 'Page.captureScreenshot') {
        world.screenshotCalls += 1;
        if (world.screenshotError) throw new Error(world.screenshotError);
        const clip = params && params.clip;
        const width = clip ? clip.width : world.metrics.innerWidth;
        const height = clip ? clip.height : world.metrics.innerHeight;
        return { data: fakePngBase64(width, height) };
      }
      if (method === 'Emulation.setFocusEmulationEnabled') {
        world.focusEmulation.push(params && params.enabled);
        return {};
      }
      return {};
    },
  },
  scripting: {
    executeScript: async (injection) => {
      const args = injection && Array.isArray(injection.args) ? injection.args : [];
      if (args.length) {
        return [{ result: { ok: true, result: pageResponse(args[0], args[1]) } }];
      }
      return [];
    },
  },
  storage: {
    local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  permissions: { contains: async () => true },
  webNavigation: { onCommitted: listener() },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
};

globalThis.chrome = chromeStub;
globalThis.OffscreenCanvas = FakeOffscreenCanvas;

// 静音运行时日志，避免假环境 expected rejection 刷屏。
const runtimeLogs = [];
const originalLog = console.log;
const originalWarn = console.warn;
console.log = (...args) => { runtimeLogs.push(args.map(String).join(' ')); };
console.warn = (...args) => { runtimeLogs.push(args.map(String).join(' ')); };

const { takeScreenshot } = await import('../../extension/src/screenshot.js');
const { captureTiledFullPage } = await import('../../extension/src/tiled-capture.js');

test.after(() => {
  console.log = originalLog;
  console.warn = originalWarn;
});

async function rejection(promise) {
  return promise.then(
    (value) => ({ ok: true, value }),
    (error) => ({ ok: false, error }),
  );
}

function assertPageHidden(outcome) {
  assert.equal(outcome.ok, false, '应拒绝而不是成功返回');
  const { error } = outcome;
  assert.equal(error && error.code, 'E_PAGE_ERROR', '错误码应为 E_PAGE_ERROR：' + (error && error.message));
  assert.equal(error && error.data && error.data.reason, 'page_hidden');
  assert.match(String(error.message), /page_hidden/);
  assert.equal(typeof error.data.hint, 'string');
  assert.ok(error.data.hint.length > 0);
}

test('最小化窗口 + 单张整页：直接 E_PAGE_ERROR/page_hidden，captureScreenshot 一次都不调用', async () => {
  resetWorld({ windowState: 'minimized' });
  const outcome = await rejection(takeScreenshot({ tabId: 1, fullPage: true }));
  assertPageHidden(outcome);
  assert.equal(world.screenshotCalls, 0, '最小化窗口不应再调 Page.captureScreenshot');
  assert.equal(world.captureVisibleCalls, 0, '也不应回退到 captureVisibleTab');
  assert.equal(world.focusEmulation.length, 0, '焦点仿真不应在拒绝前开启');
});

test('最小化窗口 + 超大页（分块入口）：同样直接 page_hidden，不进入分块采集', async () => {
  resetWorld({ windowState: 'minimized', scrollWidth: 1241, scrollHeight: 45000 });
  const outcome = await rejection(takeScreenshot({ tabId: 1, fullPage: true }));
  assertPageHidden(outcome);
  assert.equal(world.screenshotCalls, 0, '分块入口的可见性闸门应先于任何 tile 截图');
  assert.equal(world.captureVisibleCalls, 0);
});

test('正常窗口：不抛，继续原有 CDP 整页路径，并照旧开关焦点仿真', async () => {
  resetWorld({ windowState: 'normal' });
  const result = await takeScreenshot({ tabId: 1, fullPage: true });
  assert.equal(result.via, 'cdp');
  assert.equal(result.width, 800);
  assert.equal(result.height, 600);
  assert.equal(world.screenshotCalls, 1, '正常路径应真的走 Page.captureScreenshot');
  assert.ok(world.pageCalls.includes('page-metrics'));
  assert.deepEqual(world.focusEmulation, [true, false], '焦点仿真应在 finally 里释放');
  assert.equal(world.captureVisibleCalls, 0, 'CDP 成功时不应回退 captureVisibleTab');
});

test('CDP 报 hidden：单张路径统一转成 page_hidden（data.via=cdp），且不回退 captureVisibleTab', async () => {
  resetWorld({ windowState: 'normal', screenshotError: 'Target is hidden' });
  const outcome = await rejection(takeScreenshot({ tabId: 1, fullPage: true }));
  assertPageHidden(outcome);
  assert.equal(outcome.error.data.via, 'cdp');
  assert.equal(world.captureVisibleCalls, 0, 'page_hidden 是确定性拒绝，不能回退成别的错误');
  assert.deepEqual(world.focusEmulation, [true, false], '失败路径也要释放焦点仿真');
});

test('CDP 报 not visible：分块采集统一转成 page_hidden（data.via=tiled）', async () => {
  resetWorld({ windowState: 'normal', screenshotError: 'Target is not visible' });
  const outcome = await rejection(captureTiledFullPage(2, 'https://fake.test/tall', 800, 5000, 1, 0, {}));
  assertPageHidden(outcome);
  assert.equal(outcome.error.data.via, 'tiled');
});

test('windows.get 失败时降级继续：不阻断正常整页截图', async () => {
  resetWorld({ windowState: 'normal', windowsGetError: 'windows.get boom' });
  const result = await takeScreenshot({ tabId: 1, fullPage: true });
  assert.equal(result.via, 'cdp');
  assert.equal(result.width, 800);
  assert.equal(world.screenshotCalls, 1);
});
