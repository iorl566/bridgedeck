// F16（BSK 0.7.1 #16）：后台输入就绪检查用 isolated world 的 rAF。
// 覆盖：
// 1) ensureInputFocus 后台路径的调用顺序：active 生命周期 → 焦点仿真 → 两帧 rAF 就绪；
// 2) waitForPaint 注入/超时失败时的回退（不无限挂起、不阻断动作）；
// 3) 源码守护：waitForPaint 跑在 ISOLATED world（页面暂停自己的 rAF 不影响），
//    pointer-actions / fill-actions 在直接派发原生输入前真的 await 了它。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = (rel) => readFileSync(new URL('../../' + rel, import.meta.url), 'utf8');
const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });

const timeline = [];
const calls = [];
let paintMode = 'ok'; // ok | throw
let frames = 0;
const foreground = { tabsUpdate: 0, windowsUpdate: 0, tabsGet: 0 };

globalThis.requestAnimationFrame = (callback) => {
  frames += 1;
  return setTimeout(callback, 0);
};
globalThis.cancelAnimationFrame = (id) => clearTimeout(id);

globalThis.chrome = {
  runtime: {
    getManifest: () => ({ version: '0.4.5' }),
    onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(),
    sendMessage: async () => ({}),
    getURL: (p) => 'chrome-extension://stub/' + p,
    lastError: null,
  },
  storage: {
    local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  tabs: {
    onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
    query: async () => [],
    get: async (tabId) => {
      foreground.tabsGet += 1;
      return { id: tabId, windowId: 1, url: 'https://example.test/', title: 'Test', index: 0, active: false };
    },
    create: async () => ({ id: 1 }),
    remove: async () => {},
    update: async () => { foreground.tabsUpdate += 1; return {}; },
    captureVisibleTab: async () => 'data:image/png;base64,',
  },
  windows: {
    getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1, type: 'normal' }),
    create: async () => ({ id: 1 }), update: async () => { foreground.windowsUpdate += 1; return {}; }, getAll: async () => [],
  },
  debugger: {
    onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {},
    sendCommand: async (target, method, params) => {
      timeline.push('cdp:' + method);
      calls.push({ target, method, params: params || {} });
      return {};
    },
  },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: {
    async executeScript(options) {
      assert.equal(options.world, 'ISOLATED', '就绪探针必须跑在扩展 isolated world');
      timeline.push('waitForPaint');
      calls.push({ world: options.world, target: options.target, args: options.args });
      if (paintMode === 'throw') throw new Error('注入失败：无法创建 isolated world');
      const func = options.func;
      const result = await func(...(options.args || []));
      return [{ frameId: 0, result }];
    },
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { waitForPaint } = await import('../../extension/src/inject.js');
const { ensureInputFocus } = await import('../../extension/src/tools/action-common.js');

function reset(mode = 'ok') {
  timeline.length = 0;
  calls.length = 0;
  frames = 0;
  paintMode = mode;
  foreground.tabsUpdate = 0;
  foreground.windowsUpdate = 0;
  foreground.tabsGet = 0;
}

test('ensureInputFocus 后台路径：先 active 生命周期 + 焦点仿真，再用 isolated world rAF 等两帧', async () => {
  reset('ok');
  const result = await ensureInputFocus(1001, {});
  assert.equal(result, true);
  assert.deepEqual(
    timeline,
    ['cdp:Page.setWebLifecycleState', 'cdp:Emulation.setFocusEmulationEnabled', 'waitForPaint'],
    '顺序必须是 生命周期 → 焦点仿真 → 就绪检查',
  );
  const lifecycle = calls.find((item) => item.method === 'Page.setWebLifecycleState');
  assert.equal(lifecycle.params.state, 'active');
  const focus = calls.find((item) => item.method === 'Emulation.setFocusEmulationEnabled');
  assert.equal(focus.params.enabled, true);
  const probe = calls.find((item) => item.world);
  assert.equal(probe.world, 'ISOLATED');
  assert.deepEqual(probe.target, { tabId: 1001, frameIds: [0] });
  assert.equal(frames, 2, '应等待两帧 rAF');
  assert.equal(foreground.tabsUpdate, 0, '后台路径不得切 tab');
  assert.equal(foreground.windowsUpdate, 0, '后台路径不得抢窗口焦点');
  assert.equal(foreground.tabsGet, 0, '后台路径不需要读 tab 前台状态');
});

test('ensureInputFocus 后台路径：就绪探针失败时退回短等待，仍返回 true（不阻断输入）', async () => {
  reset('throw');
  const started = Date.now();
  const result = await ensureInputFocus(1002, {});
  const elapsed = Date.now() - started;
  assert.equal(result, true, '就绪探测失败不应阻断后续输入');
  assert.deepEqual(timeline.slice(0, 2), ['cdp:Page.setWebLifecycleState', 'cdp:Emulation.setFocusEmulationEnabled']);
  assert.equal(timeline[2], 'waitForPaint');
  assert.ok(elapsed >= 25, '探针失败后应退回短等待（实际 ' + elapsed + 'ms）');
});

test('waitForPaint：rAF 被页面/浏览器暂停时按超时返回 false，不无限挂起', async () => {
  reset('ok');
  // 永不回调的 rAF：模拟隐藏/冻结页面拿不到帧。
  const saved = globalThis.requestAnimationFrame;
  const savedCancel = globalThis.cancelAnimationFrame;
  globalThis.requestAnimationFrame = () => 7;
  globalThis.cancelAnimationFrame = () => {};
  try {
    const started = Date.now();
    const result = await waitForPaint(1003, 0, 30);
    const elapsed = Date.now() - started;
    assert.equal(result, false, '超时应返回 false（未确认渲染）');
    assert.ok(elapsed >= 25, '应至少等到超时（' + elapsed + 'ms）');
    assert.ok(elapsed < 1000, '超时应及时返回，不能无限挂起（' + elapsed + 'ms）');
  } finally {
    globalThis.requestAnimationFrame = saved;
    globalThis.cancelAnimationFrame = savedCancel;
  }
});

test('waitForPaint：两帧都到达才返回 true（正常路径）', async () => {
  reset('ok');
  assert.equal(await waitForPaint(1004), true);
  assert.equal(frames, 2);
  assert.equal(timeline[0], 'waitForPaint');
});

test('源码守护：F16 就绪链路（isolated world rAF + 直接派发前 await）都在', () => {
  const inject = read('extension/src/inject.js');
  const waitForPaintStart = inject.indexOf('export async function waitForPaint');
  const waitForPaintBody = inject.slice(waitForPaintStart, inject.indexOf('export async function injectPageLib'));
  assert.match(waitForPaintBody, /runInjection\(tabId, 'ISOLATED'/, 'waitForPaint 必须跑在扩展 isolated world');
  assert.ok((waitForPaintBody.match(/requestAnimationFrame/g) || []).length >= 2, '应等待两帧 rAF');
  assert.match(waitForPaintBody, /setTimeout\(/, '必须有超时兜底');
  assert.match(waitForPaintBody, /cancelAnimationFrame/, '超时应取消挂起的帧');
  assert.match(waitForPaintBody, /result === true/, '只有确实拿到两帧才返回 true');

  const common = read('extension/src/tools/action-common.js');
  assert.match(common, /import \{[^}]*waitForPaint[^}]*\} from '\.\.\/inject\.js'/, 'ensureInputFocus 必须导入 waitForPaint（否则运行时 ReferenceError 被 catch 吞掉）');
  const ensureBody = common.slice(common.indexOf('export async function ensureInputFocus'), common.indexOf('export async function trustedFocusPoint'));
  const lifecycleAt = ensureBody.indexOf("Page.setWebLifecycleState");
  const focusAt = ensureBody.indexOf("Emulation.setFocusEmulationEnabled", lifecycleAt);
  const paintAt = ensureBody.indexOf('waitForPaint(tabId)', focusAt);
  assert.ok(lifecycleAt >= 0 && focusAt > lifecycleAt && paintAt > focusAt, '顺序应为 生命周期 → 焦点仿真 → waitForPaint');
  assert.match(ensureBody, /if \(!painted\) await sleep\(32\)/, '就绪未确认时应退回短等待');

  const pointer = read('extension/src/tools/pointer-actions.js');
  assert.match(pointer, /import \{ execPage, waitForPaint \} from '\.\.\/inject\.js'/, 'pointer-actions 的 waitForPaint 导入必须被真正使用');
  assert.equal((pointer.match(/await waitForPaint\(tabId\)/g) || []).length >= 4, true, 'click/hover、drag、click-backend 直接派发前都应 await waitForPaint');
  const pointerTrusted = pointer.slice(pointer.indexOf('async function trustedOrFallback'), pointer.indexOf('async function trustedDrag'));
  const trustedSetup = pointerTrusted.slice(pointerTrusted.indexOf('Page.setWebLifecycleState'), pointerTrusted.indexOf('Input.dispatchMouseEvent'));
  assert.ok(trustedSetup.indexOf('Emulation.setFocusEmulationEnabled') >= 0 && trustedSetup.indexOf('Emulation.setFocusEmulationEnabled') < trustedSetup.indexOf('waitForPaint'), '焦点仿真之后才等帧');
  assert.ok(trustedSetup.indexOf('waitForPaint') >= 0, '就绪检查必须在首个鼠标事件之前');
  assert.ok(pointerTrusted.indexOf('waitForPaint') < pointerTrusted.indexOf('coalescePointerMoves'), '就绪检查必须在移动合并/鼠标事件之前');
  const dragBody = pointer.slice(pointer.indexOf('async function trustedDrag'), pointer.indexOf('async function guardRowAnchorForAction'));
  assert.equal((dragBody.match(/await waitForPaint\(tabId\)/g) || []).length >= 2, true, '普通拖拽与 HTML5 拖拽都要等就绪');
  const backendBody = pointer.slice(pointer.indexOf('async function clickBackendTrusted'), pointer.indexOf('const rawDrag'));
  assert.ok(backendBody.indexOf('await waitForPaint(tabId)') >= 0 && backendBody.indexOf('await waitForPaint(tabId)') < backendBody.indexOf("inputEventStamp(tabId, 'click-backend-move')"), 'click-backend 在首个鼠标事件前等就绪');

  const fill = read('extension/src/tools/fill-actions.js');
  assert.match(fill, /import \{ execPage, waitForPaint \} from '\.\.\/inject\.js'/, 'fill-actions 必须导入 waitForPaint');
  assert.equal((fill.match(/await waitForPaint\(tabId\)/g) || []).length >= 3, true, 'fill 快路径、trusted fill、press 都应等就绪');
  const fillFast = fill.slice(fill.indexOf('async function trustedFillFast'), fill.indexOf('async function trustedFill('));
  assert.ok(fillFast.indexOf('ensureInputFocus') < fillFast.indexOf('waitForPaint'), '快路径在焦点准备前等就绪');
  assert.ok(fillFast.indexOf('waitForPaint') < fillFast.indexOf('readFillFocus'), '就绪检查必须在 fill-focus/insertText 之前');
});
