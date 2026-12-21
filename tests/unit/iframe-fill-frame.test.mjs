// B#20 / B#17：fill 的 frameId 贯通（fill-focus / fill-select-contents / fill-clear-editor / fill-verify / point）、
// iframe body 编辑宿主 hasFocus 后台冲刷、空值删除、空编辑器先判空、Draft.js 式选区替换、--no-clear 追加、caret 拒绝回退。
import test from 'node:test';
import assert from 'node:assert/strict';

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
const storage = {};
const cdpLog = [];
const execLog = [];

// 假页面状态（每个 fill 用例前重置）。
let pageState = null;
let focusQueue = [];
let expectedFrame = null;

function defaultPrep(extra = {}) {
  return {
    ok: true,
    textLike: true,
    tag: pageState.tag,
    type: pageState.type || '',
    focused: true,
    hasFocus: true,
    hadValue: pageState.text !== '',
    before: pageState.text,
    caretAccepted: true,
    editorEmpty: pageState.text === '',
    editorDecorated: false,
    ...extra,
  };
}

function pageCommand(name, args, frameId) {
  const target = args || {};
  // 目标在指定 frame：其它 frame 一律按“该本地 ref 不在本帧”处理（错帧会被立即发现）。
  const frameBound = ['fill-focus', 'fill-verify', 'fill-select-contents', 'fill-clear-editor', 'fill-clear-native', 'point', 'focus'];
  if (expectedFrame != null && frameBound.includes(name) && frameId !== expectedFrame) {
    return { __error: { code: 'E_STALE_REF', message: 'ref ' + (target.ref || target.selector) + ' 不在当前 ref 表里（frame ' + frameId + '，期望 ' + expectedFrame + '）' } };
  }
  if (target.selector && /has-text|text=/.test(String(target.selector))) {
    return { __error: { code: 'E_BAD_ARG', message: '无效的 CSS 选择器（invalid CSS selector）: ' + target.selector } };
  }
  if (name === 'fill-focus') {
    if (focusQueue.length) return focusQueue.shift();
    return defaultPrep();
  }
  if (name === 'fill-select-contents') {
    pageState.selected = true;
    return { ok: true, selected: true, collapsed: false, coversContents: true, focused: true, textLength: pageState.text.length };
  }
  if (name === 'fill-clear-editor') {
    const beforeLength = pageState.text.length;
    pageState.text = '';
    return { ok: true, deleted: true, cleared: beforeLength > 0, beforeLength, afterLength: 0, empty: true, value: '' };
  }
  if (name === 'fill-clear-native') {
    const before = pageState.text;
    pageState.text = '';
    return { ok: true, cleared: before !== '', value: '', empty: true };
  }
  if (name === 'fill-verify') {
    const expected = typeof target.expected === 'string' ? target.expected : '';
    const actual = pageState.text;
    return { ok: true, sensitive: false, value: actual, expected_value: expected, formatted: actual !== expected, matches: actual === expected, editorEmpty: actual === '' };
  }
  if (name === 'point' || name === 'hit-test') {
    return { x: 60, y: 25, width: 100, height: 30, state: 'ok' };
  }
  if (name === 'focus') return { ok: true };
  if (name === 'mark-agent-input') return true;
  if (name === 'media-progress') return { playing: 0 };
  if (name === 'ref-signatures') return { signatures: [] };
  if (name === 'node-signature') return { present: true, tag: pageState.tag };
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
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/editor', title: 'editor', index: 0, active: true }),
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
      if (method === 'Input.insertText') {
        const text = String((params && params.text) || '');
        pageState.text = pageState.append === true ? pageState.text + text : text;
      }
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

const { fill } = await import('../../extension/src/tools/fill-actions.js');
// 真实会话里标签页由 debugger.armTab 预挂（isTabArmed=true）；fast 路径只在已挂载的会话标签页上执行，
// 这里按同一前置条件武装标签页，避免落到“未挂载 → 回退 trusted 点击”的旧路径。
const { armTab } = await import('../../extension/src/debugger.js');

const inserts = () => cdpLog.filter((item) => item.method === 'Input.insertText');
const keyEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchKeyEvent');
const mouseEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchMouseEvent');
const calls = (name) => execLog.filter((item) => item.name === name);

function setup(next) {
  cdpLog.length = 0;
  execLog.length = 0;
  focusQueue = [];
  pageState = {
    tag: 'div',
    type: '',
    text: 'Existing draft',
    append: false,
    selected: false,
    ...next,
  };
  expectedFrame = pageState.frameId === undefined ? 0 : pageState.frameId;
}

test('iframe body 编辑宿主：整段替换只选中+insertText，fill-focus / fill-select-contents / fill-verify 全在 frameId=7', async () => {
  await armTab(901);
  setup({ tag: 'body', type: '', text: 'Existing draft', frameId: 7 });
  const result = await fill({ tabId: 901, ref: '@e1', frameId: 7, value: 'Body text', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.trusted, true);
  assert.equal(result.matches, true);
  assert.equal(result.actual_value, 'Body text');
  assert.equal(result.fill_strategy, 'fast');
  assert.deepEqual(result.fill_steps, ['focus', 'clear', 'insert']);
  assert.equal(result.fill_clear_via, 'editor-select', '富文本替换走整段选中，不再 Ctrl+A');
  assert.equal(keyEvents().length, 0, '富文本替换不应依赖 Ctrl+A 键盘清空');
  assert.deepEqual(inserts().map((item) => item.params.text), ['Body text']);
  assert.equal(calls('fill-focus')[0].frameId, 7, 'fill-focus 必须落在 frame 7');
  assert.equal(calls('fill-select-contents')[0].frameId, 7, 'fill-select-contents 必须落在 frame 7');
  assert.equal(calls('fill-verify')[0].frameId, 7, 'fill-verify 必须落在 frame 7');
  assert.equal(execLog.some((item) => item.name === 'fill'), false, '不得回退到合成 fill');
  // 未命中错误帧（若 frameId 丢失，假页面会在 frame 0 报 E_STALE_REF，上面断言会失败）。
  assert.equal(calls('fill-focus').some((item) => item.frameId === 0), false);
});

test('iframe body 编辑宿主：空值只删除（execCommand delete），不 insertText', async () => {
  await armTab(902);
  setup({ tag: 'body', type: '', text: 'Existing draft', frameId: 7 });
  const result = await fill({ tabId: 902, ref: '@e1', frameId: 7, value: '', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true, '清空后读回必须为空');
  assert.equal(result.actual_value, '');
  assert.deepEqual(result.fill_steps, ['focus', 'clear']);
  assert.equal(result.fill_clear_via, 'editor-delete');
  assert.equal(result.fill_step_count, 2);
  assert.equal(inserts().length, 0, '空值不得再调用 insertText');
  assert.equal(calls('fill-clear-editor').length, 1);
  assert.equal(calls('fill-clear-editor')[0].frameId, 7);
  assert.equal(pageState.text, '');
  assert.equal(calls('fill').length, 0);
});

test('空编辑器首次 fill：不清空、不选全，只聚焦后 insertText', async () => {
  await armTab(903);
  setup({ tag: 'div', type: '', text: '' });
  const result = await fill({ tabId: 903, selector: '#draft', value: 'hello', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.deepEqual(result.fill_steps, ['focus', 'insert']);
  assert.equal(result.fill_needs_clear, false);
  assert.equal(calls('fill-select-contents').length, 0, '空编辑器不应先选全（会被当成替换）');
  assert.equal(calls('fill-clear-editor').length, 0, '空编辑器不应被清空');
  assert.deepEqual(inserts().map((item) => item.params.text), ['hello']);
});

test('空值 + 本就为空：什么都不做（不 insertText、不清空），读回 matches', async () => {
  await armTab(904);
  setup({ tag: 'div', type: '', text: '' });
  const result = await fill({ tabId: 904, selector: '#draft', value: '', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.deepEqual(result.fill_steps, ['focus']);
  assert.equal(result.fill_needs_clear, false);
  assert.equal(result.fill_step_count, 1);
  assert.equal(inserts().length, 0);
  assert.equal(calls('fill-clear-editor').length, 0);
  assert.equal(calls('fill-select-contents').length, 0);
});

test('原生 input 空值清空：走 fill-clear-native（原生 setter），不 insertText', async () => {
  await armTab(905);
  setup({ tag: 'input', type: 'text', text: 'old value' });
  const result = await fill({ tabId: 905, selector: '#name', value: '', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.deepEqual(result.fill_steps, ['focus', 'clear']);
  assert.equal(result.fill_clear_via, 'native-clear');
  assert.equal(inserts().length, 0);
  assert.equal(calls('fill-clear-native').length, 1);
  assert.equal(calls('fill-clear-native')[0].frameId, 0);
  assert.equal(pageState.text, '');
});

test('复选（hasFocus=false）：先空按键冲刷后台焦点再复核 fill-focus，然后正常写入', async () => {
  await armTab(906);
  setup({ tag: 'body', type: '', text: 'Draft', frameId: 7 });
  focusQueue = [
    { ...defaultPrep(), hasFocus: false },
    { ...defaultPrep(), hasFocus: true },
  ];
  const result = await fill({ tabId: 906, ref: '@e1', frameId: 7, value: 'Draft 2', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.equal(calls('fill-focus').length, 2, 'hasFocus=false 后应冲刷焦点并复核');
  assert.equal(calls('fill-focus').every((item) => item.frameId === 7), true);
  const flush = keyEvents();
  assert.equal(flush.length >= 2, true, '应发送空 rawKeyDown/keyUp 冲刷焦点');
  assert.equal(flush[0].params.type, 'rawKeyDown');
  assert.deepEqual(flush[0].params.commands, []);
  assert.equal(flush[1].params.type, 'keyUp');
  assert.deepEqual(result.fill_steps, ['focus', 'clear', 'insert']);
});

test('空富文本 caret 不可接受：回退 trusted 路径（聚焦/点击后按值感知规划写入）', async () => {
  await armTab(907);
  setup({ tag: 'div', type: '', text: '' });
  const base = defaultPrep({ hadValue: false, caretAccepted: false, editorEmpty: true });
  focusQueue = [base, { ...base, caretAccepted: true }];
  const result = await fill({ tabId: 907, selector: '#draft', value: 'hello', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.equal(result.fill_strategy, 'trusted', '快路径 caret 拒绝后回退 trusted');
  assert.equal(result.fill_path, 'trusted-click-insert');
  assert.deepEqual(result.fill_steps, ['focus', 'insert'], '回退路径同样按 value-aware 规划');
  assert.equal(mouseEvents().length >= 2, true, '回退路径仍按旧语义点击坐标聚焦');
  assert.equal(calls('fill-select-contents').length, 0);
  assert.deepEqual(inserts().map((item) => item.params.text), ['hello']);
});

test('--no-clear 追加：fill-focus 收到 noClear，caret 放末尾，不选全/不清空，只 insertText', async () => {
  await armTab(908);
  setup({ tag: 'div', type: '', text: 'hello' });
  pageState.append = true;
  const result = await fill({ tabId: 908, selector: '#draft', value: ' more', noClear: true, trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.equal(result.actual_value, 'hello more');
  assert.deepEqual(result.fill_steps, ['focus', 'insert']);
  assert.equal(result.fill_needs_clear, false);
  assert.equal(calls('fill-focus')[0].args.noClear, true, 'fill-focus 必须收到 noClear（放置末尾 caret）');
  assert.equal(calls('fill-select-contents').length, 0, '--no-clear 不应选中全部内容');
  assert.equal(calls('fill-clear-editor').length, 0);
  assert.deepEqual(inserts().map((item) => item.params.text), [' more']);
});

test('真实 Draft.js 式模型：hello → bye 替换 → ! 追加（选区替换/追加均可读回）', async () => {
  await armTab(909);
  setup({ tag: 'div', type: '', text: 'hello' });
  const replaced = await fill({ tabId: 909, selector: '#draft', value: 'bye', trusted: true });
  assert.equal(replaced.matches, true);
  assert.equal(replaced.actual_value, 'bye');
  assert.equal(replaced.fill_clear_via, 'editor-select');
  assert.equal(keyEvents().length, 0, '替换不发送 Ctrl+A');
  assert.deepEqual(inserts().map((item) => item.params.text), ['bye']);

  // 同一编辑器再追加：不选中全部，insertText 追加到末尾。
  cdpLog.length = 0;
  execLog.length = 0;
  pageState.append = true;
  const appended = await fill({ tabId: 909, selector: '#draft', value: '!', noClear: true, trusted: true });
  assert.equal(appended.matches, true);
  assert.equal(appended.actual_value, 'bye!');
  assert.deepEqual(appended.fill_steps, ['focus', 'insert']);
  assert.equal(calls('fill-select-contents').length, 0);
});

test('非法 selector：E_BAD_ARG，0 次 insertText 且不回退合成 fill', async () => {
  await armTab(910);
  setup({ tag: 'input', type: 'text', text: '' });
  await assert.rejects(
    fill({ tabId: 910, selector: 'button:has-text("Go")', value: 'x', trusted: true }),
    (error) => error.code === 'E_BAD_ARG' && /invalid CSS selector|无效的 CSS 选择器/.test(error.message),
  );
  assert.equal(inserts().length, 0);
  assert.equal(execLog.some((item) => item.name === 'fill'), false, '目标解析失败不得回退到合成 fill');
});

test('原生 input 非空替换保持 select + insertText（向后兼容）', async () => {
  await armTab(911);
  setup({ tag: 'input', type: 'text', text: 'old' });
  const result = await fill({ tabId: 911, selector: '#name', value: 'new', trusted: true });
  assert.equal(result.ok, true);
  assert.equal(result.matches, true);
  assert.deepEqual(result.fill_steps, ['focus', 'clear', 'insert']);
  assert.equal(result.fill_clear_via, 'page-select');
  assert.equal(calls('fill-select-contents').length, 0);
  assert.equal(calls('fill-clear-native').length, 0);
  assert.deepEqual(inserts().map((item) => item.params.text), ['new']);
  assert.equal(result.fill_path, 'trusted-insert');
});
