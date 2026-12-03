// tests/unit/capture-visible-budget.test.mjs
// 行为夹具：窗口不可见/被遮挡时 chrome.tabs.captureVisibleTab 可能永不回包。
// captureVisible 的整段重试必须有总预算（默认 12s，单次取 min(剩余预算, 10s)），
// 否则退避重试会把 MCP tools/call 的 30s 调用预算拖穿（E2E 20j 偶发超时的怀疑点之一）。
//
// 假环境只提供 chrome/CDP/Canvas 替身，业务分支由真实 extension/src/screenshot.js 执行；
// 通过导出常量对象 CAPTURE_VISIBLE_LIMITS 把预算缩短，避免用例真的等 12s。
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
  mode: 'hang', // hang：永不 resolve；readback：立即报 readback 失败；ok：成功
  captureVisibleCalls: 0,
  windowUpdates: 0,
};

function resetWorld(mode) {
  world.mode = mode || 'hang';
  world.captureVisibleCalls = 0;
  world.windowUpdates = 0;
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
    throw new Error('capture-visible-budget 用例不应走到画布序列化');
  }
}

const chromeStub = {
  runtime: { getManifest: () => ({ version: 'test' }), lastError: null, getURL: (p) => 'chrome-extension://test/' + p },
  tabs: {
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://fake.test/doc', pendingUrl: '', active: true }),
    query: async () => [],
    captureVisibleTab: async () => {
      world.captureVisibleCalls += 1;
      if (world.mode === 'hang') return new Promise(() => {}); // 永不 resolve
      if (world.mode === 'readback') throw new Error('image readback failed');
      return fakePngDataUrl(800, 600);
    },
    update: async () => ({}),
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
    onActivated: listener(),
  },
  windows: {
    get: async (windowId) => ({ id: windowId, type: 'normal', state: 'normal' }),
    getLastFocused: async () => ({ id: 1 }),
    update: async () => {
      world.windowUpdates += 1;
      return {};
    },
    getAll: async () => [],
  },
  debugger: {
    // 挂调试器直接失败，让 screenshot 走 captureVisibleTab 回退分支。
    attach: async () => { throw new Error('debugger attach boom'); },
    detach: async () => {},
    onEvent: listener(),
    onDetach: listener(),
    sendCommand: async () => ({}),
  },
  scripting: {
    executeScript: async () => [],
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

const { takeScreenshot, CAPTURE_VISIBLE_LIMITS } = await import('../../extension/src/screenshot.js');

test.after(() => {
  console.log = originalLog;
  console.warn = originalWarn;
});

const DEFAULT_LIMITS = { totalMs: 12000, attemptMs: 10000, attempts: 3 };

function setLimits(limits) {
  Object.assign(CAPTURE_VISIBLE_LIMITS, limits);
}

function restoreLimits() {
  Object.assign(CAPTURE_VISIBLE_LIMITS, DEFAULT_LIMITS);
}

function rejection(promise) {
  return promise.then(
    (value) => ({ ok: true, value }),
    (error) => ({ ok: false, error }),
  );
}

// ---------------------------------------------------------------------------
// 1) 默认预算：整段 12s、单次 min(剩余预算, 10s)、最多 3 次
// ---------------------------------------------------------------------------
test('默认预算常量：整段 12s / 单次 10s / 最多 3 次', () => {
  assert.deepEqual({ ...CAPTURE_VISIBLE_LIMITS }, DEFAULT_LIMITS);
});

// ---------------------------------------------------------------------------
// 2) 行为：captureVisibleTab 永不 resolve 时，等待被总预算截断且只尝试有限次
// ---------------------------------------------------------------------------
test('captureVisibleTab 永不 resolve：等待被总预算截断，尝试次数有限', async () => {
  resetWorld('hang');
  setLimits({ totalMs: 400, attemptMs: 10000, attempts: 3 });
  let outcome;
  let elapsed = 0;
  try {
    const startedAt = Date.now();
    outcome = await rejection(takeScreenshot({ tabId: 1 }));
    elapsed = Date.now() - startedAt;
  } finally {
    restoreLimits();
  }
  assert.equal(outcome.ok, false, '窗口不可见时必须拒绝而不是成功返回');
  assert.equal(outcome.error && outcome.error.code, 'E_INTERNAL', '错误映射保持原样：' + (outcome.error && outcome.error.message));
  assert.match(String(outcome.error.message), /captureVisibleTab 超时/);
  assert.ok(
    world.captureVisibleCalls >= 1 && world.captureVisibleCalls <= DEFAULT_LIMITS.attempts,
    '只允许有限次尝试（<= ' + DEFAULT_LIMITS.attempts + '），实际 ' + world.captureVisibleCalls,
  );
  assert.ok(elapsed >= 150, '应至少等一次单次超时，实际 ' + elapsed + 'ms');
  assert.ok(elapsed < 1500, '单次超时必须取 min(剩余预算, 10s)，不应真的等 10s；实际 ' + elapsed + 'ms');
});

// ---------------------------------------------------------------------------
// 3) 行为：readback 退避重试受总预算约束，耗尽即按最后一次错误收尾
// ---------------------------------------------------------------------------
test('readback 退避受总预算约束：下一次退避会超预算时立刻收尾并保留错误映射', async () => {
  resetWorld('readback');
  setLimits({ totalMs: 1000, attemptMs: 200, attempts: 3 });
  let outcome;
  let elapsed = 0;
  try {
    const startedAt = Date.now();
    outcome = await rejection(takeScreenshot({ tabId: 1 }));
    elapsed = Date.now() - startedAt;
  } finally {
    restoreLimits();
  }
  assert.equal(outcome.ok, false);
  assert.equal(outcome.error && outcome.error.code, 'E_INTERNAL');
  assert.match(String(outcome.error.message), /image readback failed/, '最后错误不能被预算逻辑吞掉');
  assert.equal(world.captureVisibleCalls, 2, '第一次退避 700ms 后再试一次；第二次退避 1250ms 会超预算，不再睡');
  assert.ok(elapsed >= 600, '第一次退避应真的等过，实际 ' + elapsed + 'ms');
  assert.ok(elapsed < 2500, '总预算 1000ms 的用例不应拖到 3 次退避全睡完；实际 ' + elapsed + 'ms');
});

// ---------------------------------------------------------------------------
// 4) 成功路径不受预算影响
// ---------------------------------------------------------------------------
test('成功路径不变：一次 captureVisibleTab 成功即返回，不做额外重试', async () => {
  resetWorld('ok');
  const result = await takeScreenshot({ tabId: 1 });
  assert.equal(world.captureVisibleCalls, 1, '成功一次就该返回');
  assert.ok(String(result.dataUrl).startsWith('data:image/png;base64,'), '成功路径的 dataUrl 必须保留');
  assert.equal(result.width, 800);
  assert.equal(result.height, 600);
});
