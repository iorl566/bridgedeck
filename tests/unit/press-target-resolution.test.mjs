// B#16：trusted press 必须先校验按键并解析/聚焦目标成功，才派发按键；非法 selector 归 E_BAD_ARG/E_NOT_FOUND/E_STALE_REF。
// 同时覆盖 B#21 的可信派发载荷（Shift 后字符 + 修饰键）与 B#20 的 frameId 贯通。
import test from 'node:test';
import assert from 'node:assert/strict';

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
const storage = {};
const cdpLog = [];
const execLog = [];

// 假页面：focus/point/hover 等命令按目标校验返回；未知命令返回 {}。
function pageCommand(name, args, frameId) {
  const target = args || {};
  const selector = target.selector;
  if (name === 'focus' || name === 'point' || name === 'hit-test' || name === 'hover') {
    if (selector === 'button:has-text("Go")' || selector === 'text=Go') {
      return { __error: { code: 'E_BAD_ARG', message: '无效的 CSS 选择器（invalid CSS selector）: ' + selector } };
    }
    if (selector === '#missing') return { __error: { code: 'E_NOT_FOUND', message: '找不到匹配选择器的元素: #missing' } };
    if (target.ref === '@e9' || (target.ref === '@e1' && frameId !== 7)) {
      return { __error: { code: 'E_STALE_REF', message: 'ref ' + target.ref + ' 不在当前 ref 表里，请重新 observe' } };
    }
    if (name === 'point' || name === 'hit-test') return { x: 60, y: 25, width: 100, height: 30, state: 'ok' };
    return { ok: true };
  }
  if (name === 'mark-agent-input') return true;
  if (name === 'media-progress') return { playing: 0 };
  if (name === 'ref-signatures') return { signatures: [] };
  return {};
}

globalThis.chrome = {
  runtime: { getManifest: () => ({ version: '0.4.5' }), onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(), sendMessage: async () => ({}), getURL: (p) => 'chrome-extension://stub/' + p, lastError: null },
  storage: {
    local: { get: async (key) => (key && typeof key === 'object' ? {} : key ? { [key]: storage[key] } : {}), set: async (payload) => Object.assign(storage, payload), remove: async () => {} },
    session: { get: async (key) => (typeof key === 'string' && storage[key] !== undefined ? { [key]: storage[key] } : {}), set: async (payload) => Object.assign(storage, payload), remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  tabs: {
    onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
    query: async () => [],
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/form', title: 'form', index: 0, active: true }),
    create: async () => ({ id: 1 }),
    remove: async () => {},
    update: async () => ({}),
    captureVisibleTab: async () => 'data:image/png;base64,',
    async sendMessage() { return { ok: true }; },
  },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1, type: 'normal' }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
  debugger: {
    onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {},
    sendCommand: async (target, method, params) => {
      cdpLog.push({ tabId: target.tabId, method, params: params || {} });
      return {};
    },
  },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: {
    async executeScript(options) {
      const args = options && Array.isArray(options.args) ? options.args : null;
      if (!args) return [{ frameId: 0, result: null }];
      const name = String(args[0] || '');
      const frameId = options.target && Array.isArray(options.target.frameIds) ? options.target.frameIds[0] : 0;
      execLog.push({ name, frameId, args: args[1] || {} });
      const result = pageCommand(name, args[1] || {}, frameId);
      if (result && result.__error) return [{ frameId, result: { ok: false, error: result.__error } }];
      return [{ frameId, result: { ok: true, result } }];
    },
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { press } = await import('../../extension/src/tools/fill-actions.js');

const keyEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchKeyEvent');
const mouseEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchMouseEvent');
const focusCalls = () => execLog.filter((item) => item.name === 'focus');
function reset() {
  cdpLog.length = 0;
  execLog.length = 0;
}

test('非法 CSS selector：E_BAD_ARG，0 次按键派发（不把按键发给当前焦点）', async () => {
  reset();
  await assert.rejects(
    press({ tabId: 701, key: 'a', selector: 'button:has-text("Go")', trusted: true }),
    (error) => error.code === 'E_BAD_ARG' && /invalid CSS selector|无效的 CSS 选择器/.test(error.message),
  );
  assert.equal(keyEvents().length, 0, '目标解析失败不得派发任何按键');
  assert.equal(focusCalls().length, 1, '应先尝试解析/聚焦目标');
  assert.equal(focusCalls()[0].frameId, 0);
  assert.equal(execLog.some((item) => item.name === 'press'), false, '不得回退到合成 press');
});

test('缺失目标：E_NOT_FOUND，0 次按键；失效 ref：E_STALE_REF，0 次按键', async () => {
  reset();
  await assert.rejects(press({ tabId: 702, key: 'a', selector: '#missing', trusted: true }), (error) => error.code === 'E_NOT_FOUND');
  assert.equal(keyEvents().length, 0);
  reset();
  await assert.rejects(press({ tabId: 703, key: 'a', ref: '@e9', trusted: true }), (error) => error.code === 'E_STALE_REF');
  assert.equal(keyEvents().length, 0);
  assert.equal(execLog.some((item) => item.name === 'press'), false);
});

test('合法目标：先 focus 再按键，不先派发 mouse click（避免 press --ref @button 触发点击副作用）', async () => {
  reset();
  const result = await press({ tabId: 704, key: 'a', selector: '#name', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.trusted, true);
  assert.deepEqual([result.key, result.code, result.modifiers], ['a', 'KeyA', []]);
  assert.equal(focusCalls().length, 1, '应解析并聚焦目标');
  assert.equal(mouseEvents().length, 0, 'press 不得先点击目标');
  const events = keyEvents();
  assert.deepEqual(events.map((item) => item.params.type), ['rawKeyDown', 'char', 'keyUp']);
  assert.equal(events[0].params.key, 'a');
  assert.equal(events[0].params.code, 'KeyA');
  assert.equal(events[0].params.windowsVirtualKeyCode, 65);
  assert.equal(events[1].params.text, 'a');
});

test('未给目标：保持对当前焦点按键（不解析目标、不点击）', async () => {
  reset();
  const result = await press({ tabId: 705, key: 'Tab', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(focusCalls().length, 0, '无目标时不应解析/聚焦任何元素');
  assert.equal(mouseEvents().length, 0);
  assert.deepEqual(keyEvents().map((item) => item.params.type), ['rawKeyDown', 'keyUp'], 'Tab 不发送 char 文本');
});

test('Shift 组合键（可信派发）：Shift+a→A、Shift+1→!、Shift+;→:，同物理键且回包 key/code/modifiers', async () => {
  const cases = [
    ['Shift+a', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: 8, names: ['shift'] }],
    ['Shift+1', { key: '!', code: 'Digit1', vk: 49, text: '!', modifiers: 8, names: ['shift'] }],
    ['Shift+;', { key: ':', code: 'Semicolon', vk: 186, text: ':', modifiers: 8, names: ['shift'] }],
    ['a', { key: 'a', code: 'KeyA', vk: 65, text: 'a', modifiers: 0, names: [] }],
    ['A', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: 0, names: [] }],
    ['Shift+A', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: 8, names: ['shift'] }],
    ['Shift++', { key: '+', code: 'Equal', vk: 187, text: '+', modifiers: 8, names: ['shift'] }],
  ];
  for (let index = 0; index < cases.length; index += 1) {
    const [spec, expected] = cases[index];
    reset();
    const result = await press({ tabId: 710 + index, key: spec, trusted: true });
    assert.deepEqual([result.key, result.code, result.modifiers], [expected.key, expected.code, expected.names], spec + ' 回包');
    const events = keyEvents();
    assert.deepEqual(events.map((item) => item.params.type), ['rawKeyDown', 'char', 'keyUp'], spec + ' 事件序列');
    assert.equal(events[0].params.key, expected.key, spec + ' keydown key');
    assert.equal(events[0].params.code, expected.code, spec + ' keydown code');
    assert.equal(events[0].params.windowsVirtualKeyCode, expected.vk, spec + ' keydown vk');
    assert.equal(events[0].params.modifiers, expected.modifiers, spec + ' keydown modifiers');
    assert.equal(events[1].params.key, expected.key, spec + ' char key');
    assert.equal(events[1].params.text, expected.text, spec + ' char text');
    assert.equal(events[1].params.modifiers, expected.modifiers, spec + ' char modifiers');
  }
});

test('Ctrl+a 抑制字符文本；press.modifiers 被消费并合并进组合键', async () => {
  reset();
  const ctrlA = await press({ tabId: 720, key: 'Ctrl+a', trusted: true });
  assert.deepEqual(ctrlA.modifiers, ['ctrl']);
  assert.equal(ctrlA.key, 'a');
  assert.deepEqual(keyEvents().map((item) => item.params.type), ['rawKeyDown', 'keyUp'], 'Ctrl+a 不发送 char（不会把 a 输入到输入框）');
  for (const item of keyEvents()) {
    assert.equal(item.params.modifiers, 2);
    assert.equal(item.params.text, undefined);
  }
  reset();
  const explicit = await press({ tabId: 721, key: 'a', modifiers: ['shift'], trusted: true });
  assert.equal(explicit.key, 'A');
  assert.deepEqual(explicit.modifiers, ['shift']);
  const events = keyEvents();
  assert.equal(events[1].params.text, 'A');
  assert.equal(events[1].params.modifiers, 8);
});

test('未知按键：在任何目标解析/按键派发之前报 E_BAD_ARG', async () => {
  reset();
  await assert.rejects(
    press({ tabId: 730, key: 'bogus-key', selector: '#name', trusted: true }),
    (error) => error.code === 'E_BAD_ARG' && /不支持的按键/.test(error.message),
  );
  assert.equal(focusCalls().length, 0, '未知按键不应先触碰目标');
  assert.equal(keyEvents().length, 0);
});

test('iframe 目标：press 的 focus 在 dispatch 解析出的 frameId 上执行（不错帧）', async () => {
  reset();
  const result = await press({ tabId: 740, key: 'a', ref: '@e1', frameId: 7, trusted: true });
  assert.equal(result.ok, true, 'frame 内 ref 必须能解析');
  assert.equal(focusCalls()[0].frameId, 7, 'focus 必须落在 frame 7，而不是主 frame');
  assert.equal(keyEvents().length, 3);
  // 同一 ref 若错落在主 frame（frameId=0）会被假页面拒绝：验证不是“解析失败后静默成功”。
  reset();
  await assert.rejects(press({ tabId: 741, key: 'a', ref: '@e1', trusted: true }), (error) => error.code === 'E_STALE_REF');
  assert.equal(keyEvents().length, 0);
});
