// A#8：hover 打开 CSS :hover 菜单后 sync 必须重新采集；页面库 unchanged 快路不得让 cooperate.sync 返回空文本；
// hover 后旧 observation 令牌失效但带 ref 的定向动作仍可用；MCP 类调用（未显式 trusted）默认走可信鼠标。
import test from 'node:test';
import assert from 'node:assert/strict';

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
const storage = {};
const cdpLog = [];
const execLog = [];
const observeCalls = [];

const TEXT_BASE = '- heading "Menu demo"\n- button "Menu" [@e1]';
const TEXT_MENU = '- heading "Menu demo"\n- button "Menu" [@e1]\n- menuitem "Item A" [@e2]';

// 假页面：模拟 page-lib 的 unchanged 快路、hover 只改显示不改 DOM、invalidate-observation 丢基线。
const page = { lastObservation: null, hoverOpen: false, invalidations: 0 };
function resetPage() {
  page.lastObservation = null;
  page.hoverOpen = false;
  page.invalidations = 0;
}
function pageCommand(name, args) {
  const target = args || {};
  if (name === 'observe') {
    observeCalls.push({ ...target });
    if (args.force === true || page.lastObservation == null) {
      const text = page.hoverOpen ? TEXT_MENU : TEXT_BASE;
      page.lastObservation = text;
      return { observation: text, revision: 1, url: 'https://example.test/menu', title: 'Menu', refs: page.hoverOpen ? 2 : 1 };
    }
    // 0.7 页面库 unchanged 快路：只回标记、不回文本（旧实现让 sync 拿到空 observation.text）。
    return { unchanged: true, revision: 1, url: 'https://example.test/menu', title: 'Menu', refs: page.hoverOpen ? 2 : 1 };
  }
  if (name === 'invalidate-observation') {
    page.lastObservation = null;
    page.invalidations += 1;
    return true;
  }
  if (name === 'hit-test' || name === 'point') {
    if (target.selector === '#missing' || target.ref === '@missing') {
      return { __error: { code: 'E_NOT_FOUND', message: '找不到匹配选择器的元素: ' + (target.selector || target.ref) } };
    }
    return { x: 60, y: 25, width: 100, height: 30, state: 'ok' };
  }
  if (name === 'hover') {
    if (target.selector === '#missing' || target.ref === '@missing') {
      return { __error: { code: 'E_NOT_FOUND', message: '找不到匹配选择器的元素: ' + (target.selector || target.ref) } };
    }
    // 合成 hover（旧路径）只派发 mouseover；同时模拟 actionHover 丢弃基线。
    page.lastObservation = null;
    return { ok: true };
  }
  if (name === 'mark-agent-input') return true;
  if (name === 'media-progress') return { playing: 0 };
  if (name === 'ref-signatures') return { signatures: [] };
  if (name === 'frame-meta') return { hidden: false };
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
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/menu', title: 'Menu', index: 0, active: true }),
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
      // 真实 mouseMoved 激活 CSS :hover（菜单只改显示、不产生 DOM mutation）。
      if (method === 'Input.dispatchMouseEvent' && params && params.type === 'mouseMoved') page.hoverOpen = true;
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
      const result = pageCommand(name, args[1] || {});
      if (result && result.__error) return [{ frameId, result: { ok: false, error: result.__error } }];
      return [{ frameId, result: { ok: true, result } }];
    },
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { checkControl, cooperateSync } = await import('../../extension/src/control.js');
const { hover } = await import('../../extension/src/tools/pointer-actions.js');

const keyEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchKeyEvent');
const mouseEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchMouseEvent');

test('unchanged 快路不返回空文本：第二次 sync 用本 tab 上次全文 hydrate', async () => {
  resetPage();
  observeCalls.length = 0;
  const first = await cooperateSync({ tabId: 801, policy: 'target' });
  assert.equal(first.observation.text, TEXT_BASE);
  assert.equal(first.observation.hydrated, undefined, '首次 sync 是真实采集');
  assert.equal(first.unchanged, undefined);

  const second = await cooperateSync({ tabId: 801, policy: 'target' });
  assert.equal(second.observation.text, TEXT_BASE, 'unchanged 快路必须 hydrate 上次全文，不能是空串');
  assert.equal(second.unchanged, true);
  assert.equal(second.observation.unchanged, true);
  assert.equal(second.observation.hydrated, true, 'hydrate 证据显式标记');
  assert.notEqual(second.observation.observation_id, first.observation.observation_id, '每次 sync 仍签发新 observation');
  assert.equal(second.url, 'https://example.test/menu');
  assert.equal(second.title, 'Menu');
  // 页面库确实走了 unchanged 快路：第一次是全文采集，第二次没有再次落盘全文。
  assert.equal(observeCalls[0].force, undefined, '首次 sync 不应强制重采');
  // 第二次 observe 也带了缓存判断：页面库 unchanged 后 hydrate。
  assert.equal(observeCalls.length >= 2, true);
});

test('没有可用缓存时 unchanged 一律强制重采（首次 sync / SW 重启后）', async () => {
  resetPage();
  observeCalls.length = 0;
  // 页面库已有基线（例如之前 CLI observe 过），但本 tab 还没有 sync 缓存。
  page.lastObservation = TEXT_BASE;
  const reply = await cooperateSync({ tabId: 802, policy: 'target' });
  assert.equal(reply.observation.text, TEXT_BASE, '不能返回空文本');
  assert.equal(reply.observation.hydrated, undefined);
  assert.equal(observeCalls.length, 2, '先普通 observe（unchanged），再 force 重采');
  assert.equal(observeCalls[1].force, true);
});

test('hover（默认可信鼠标）后 sync 重新采集菜单项；旧 observation 令牌失效、带 ref 的定向动作仍可用', async () => {
  resetPage();
  cdpLog.length = 0;
  observeCalls.length = 0;
  const before = await cooperateSync({ tabId: 803, policy: 'target' });
  assert.equal(before.observation.text, TEXT_BASE);
  const oldObs = before.observation_id;
  const oldCtx = before.context_id;
  assert.equal(page.hoverOpen, false);

  // MCP browser_hover 不传 trusted：扩展侧默认走可信鼠标（真实 mouseMoved 才能展开 CSS :hover 菜单）。
  const hovered = await hover({ tabId: 803, ref: '@e1' });
  assert.equal(hovered.ok, true);
  assert.equal(hovered.trusted, true, '默认 trusted');
  assert.equal(hovered.observation_stale, true);
  assert.equal(hovered.observation_invalidated, true, '页面库 invalidate-observation 已调用');
  assert.equal(page.hoverOpen, true, '应派发真实 mouseMoved 打开 :hover 菜单');
  assert.equal(mouseEvents().length >= 1, true);
  assert.equal(execLog.some((item) => item.name === 'hover'), false, '默认可信模式不应回退到页面内合成 hover');
  assert.equal(page.invalidations, 1);
  assert.equal(execLog.some((item) => item.name === 'invalidate-observation'), true);

  // 旧 observation 令牌失效；context 与 ref 定向动作仍可用（不要求先 sync）。
  assert.throws(
    () => checkControl({ tabId: 803, method: 'click', ref: '@e1', observation: oldObs }),
    (error) => error.code === 'E_OBSERVATION_STALE',
  );
  assert.doesNotThrow(() => checkControl({ tabId: 803, method: 'click', ref: '@e1' }), '带 ref 的定向动作不应被 hover 阻断');
  assert.doesNotThrow(() => checkControl({ tabId: 803, method: 'click', ref: '@e1', context: oldCtx }), '旧 context 仍可用于定向动作');

  // 下一次 sync 强制重新采集：菜单项出现且有新 observation 令牌。
  const after = await cooperateSync({ tabId: 803, policy: 'target' });
  assert.match(after.observation.text, /menuitem "Item A"/, 'hover 后的 sync 必须看到 :hover 菜单项');
  assert.notEqual(after.observation.text, before.observation.text);
  assert.equal(after.unchanged, undefined, 'hover 后不是 unchanged');
  assert.equal(after.observation.hydrated, undefined);
  assert.notEqual(after.observation_id, oldObs);
  assert.equal(observeCalls[observeCalls.length - 1].force, true, 'hover 后的下一次 sync 强制重采');
  assert.doesNotThrow(() => checkControl({ tabId: 803, method: 'click', ref: '@e2', observation: after.observation_id }));
  assert.throws(
    () => checkControl({ tabId: 803, method: 'click', ref: '@e2', observation: oldObs }),
    (error) => error.code === 'E_OBSERVATION_STALE',
  );
});

test('hover 失败不失效观察：旧 observation 仍可校验，也不触发页面库失效命令', async () => {
  resetPage();
  execLog.length = 0;
  const before = await cooperateSync({ tabId: 804, policy: 'target' });
  const oldObs = before.observation_id;
  const invalidationsBefore = page.invalidations;
  await assert.rejects(hover({ tabId: 804, selector: '#missing' }), (error) => error.code === 'E_NOT_FOUND');
  assert.equal(page.invalidations, invalidationsBefore, '失败/超时不触发 invalidate-observation');
  assert.doesNotThrow(() => checkControl({ tabId: 804, method: 'click', ref: '@e1', observation: oldObs }), '失败后旧 observation 令牌仍有效');
  // 下一次 sync 仍走缓存 hydrate（页面库基线未丢）。
  const after = await cooperateSync({ tabId: 804, policy: 'target' });
  assert.equal(after.observation.text, TEXT_BASE);
  assert.equal(after.observation.hydrated, true);
});

test('显式 trusted:false（--synthetic）仍走页面内合成 hover', async () => {
  resetPage();
  cdpLog.length = 0;
  execLog.length = 0;
  await cooperateSync({ tabId: 805, policy: 'target' });
  const hovered = await hover({ tabId: 805, selector: '#menu', trusted: false });
  assert.equal(hovered.ok, true);
  assert.equal(mouseEvents().length, 0, '合成 hover 不派发可信鼠标');
  assert.equal(execLog.some((item) => item.name === 'hover'), true, '应调用页面内合成 hover');
  assert.equal(hovered.observation_stale, true, '合成 hover 成功同样失效观察');
  assert.equal(execLog.some((item) => item.name === 'invalidate-observation'), true);
});

test('源码断言：hover 失效链路与页面库命令都在', async () => {
  const { readFileSync } = await import('node:fs');
  const read = (rel) => readFileSync(new URL('../../' + rel, import.meta.url), 'utf8');
  const pointer = read('extension/src/tools/pointer-actions.js');
  assert.match(pointer, /import \{ noteObservationStale \} from '\.\.\/control\.js'/);
  assert.match(pointer, /clearObservationCache\(tabId\)/);
  assert.match(pointer, /invalidate-observation/);
  assert.match(pointer, /params\.trusted === undefined \? \{ \.\.\.params, trusted: true \}/, 'hover 默认可信');
  assert.match(pointer, /observation_stale: true/);
  const control = read('extension/src/control.js');
  assert.match(control, /export function noteObservationStale\(tabId\)/);
  assert.match(control, /state\.observationId = null/);
  assert.match(control, /state\.forceSync = true/);
  assert.match(control, /hydratedFromCache/);
  const closePart = read('extension/injected/parts/99-close.part');
  assert.match(closePart, /case 'invalidate-observation':[\s\S]*?state\.lastObservation = null/);
  const visualPart = read('extension/injected/parts/50-visual.part');
  assert.match(visualPart, /actionHover[\s\S]*?state\.lastObservation = null/);
  // 悬停后键盘事件不受影响（回归护栏）。
  assert.equal(keyEvents().length, 0);
});
