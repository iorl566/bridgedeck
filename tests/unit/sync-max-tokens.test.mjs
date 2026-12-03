// cooperate.sync 的 max_tokens 消费点（R9 M2-sync）：
// 扩展按 4 字符≈1 token 对**折叠后的观察文本**做近似裁剪，并在返回里追加 budget 证据；
// 既有字段不变，且没传 max_tokens 时不加预算证据。
import test from 'node:test';
import assert from 'node:assert/strict';

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
const pageResults = {};
const storage = {};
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
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/sync', title: 'sync', index: 0, active: true }),
    create: async () => ({ id: 1 }),
    remove: async () => {},
    update: async () => ({}),
    captureVisibleTab: async () => 'data:image/png;base64,',
    async sendMessage() { return { ok: true }; },
  },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1, type: 'normal' }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
  debugger: { onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: {
    async executeScript(options) {
      const args = options && Array.isArray(options.args) ? options.args : null;
      if (args) {
        const name = String(args[0] || '');
        const result = Object.prototype.hasOwnProperty.call(pageResults, name) ? pageResults[name] : {};
        return [{ frameId: 0, result: { ok: true, result } }];
      }
      return [{ frameId: 0, result: pageResults.__cooperation || null }];
    },
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { cooperateSync } = await import('../../extension/src/control.js');

function stubPage(text, extra = {}) {
  pageResults.observe = { observation: text, revision: 1, url: 'https://example.test/sync', title: 'sync', refs: 1, ...extra };
  pageResults['media-progress'] = { playing: 0 };
  pageResults['ref-signatures'] = { signatures: [] };
  pageResults['frame-meta'] = { hidden: false };
  pageResults.__cooperation = null;
}

test('max_tokens：按 4 字符≈1 token 截断折叠后的观察文本并回填 budget', async () => {
  stubPage('x'.repeat(100));
  const reply = await cooperateSync({ tabId: 501, policy: 'target', maxTokens: 10 });
  assert.equal(reply.observation.text.length, 40, '10 token × 4 字符');
  assert.deepEqual(reply.budget, { maxTokens: 10, truncated: true, chars: 40 });
});

test('max_tokens：文本在预算内时不截断，budget.truncated=false', async () => {
  stubPage('short text');
  const reply = await cooperateSync({ tabId: 502, maxTokens: 100 });
  assert.equal(reply.observation.text, 'short text');
  assert.deepEqual(reply.budget, { maxTokens: 100, truncated: false, chars: 10 });
});

test('max_tokens 在折叠之后生效（fold 先剪枝再按预算裁剪）', async () => {
  const header = 'H'.repeat(200);
  const footer = 'F'.repeat(200);
  stubPage([header, 'KEEP ME', footer].join('\n'));
  const reply = await cooperateSync({ tabId: 503, matchText: 'KEEP', contextLines: 0, maxTokens: 20 });
  // foldObservation 只保留命中行，折叠结果远小于 20 token 预算：不应再被截断。
  assert.match(reply.observation.text, /KEEP ME/);
  assert.equal(reply.budget.truncated, false);
  assert.equal(reply.budget.chars, reply.observation.text.length);
});

test('未传 max_tokens：行为与既有字段不变，也不追加 budget', async () => {
  stubPage('unchanged text');
  const reply = await cooperateSync({ tabId: 504 });
  assert.equal(reply.observation.text, 'unchanged text');
  assert.equal(Object.hasOwn(reply, 'budget'), false, '没给预算就不伪造 budget 证据');
  for (const key of ['control_policy', 'context_id', 'observation_id', 'observation', 'authority', 'revisions', 'toolbar']) {
    assert.ok(Object.hasOwn(reply, key), '既有字段缺失：' + key);
  }
});
