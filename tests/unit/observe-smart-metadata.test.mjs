// tests/unit/observe-smart-metadata.test.mjs —— 0.7.1 #15 回归：
// open 后首次默认 observe 走 observeSmart → observeFrames；observeFrames 曾漏返回顶层 url/title，
// 导致首次 observe 得到 url="" / title=""（第二次才正常）。这里用假 chrome + 假页面库锁定修复。
import test from 'node:test';
import assert from 'node:assert/strict';

const listener = () => ({ addListener() {}, removeListener() {} });

const state = {
  observeResult: {
    url: 'https://example.test/app',
    title: 'Example App',
    observation: '- document "Example App"\n  - heading "Hello"',
    refs: 1,
    nodes: [],
    blocking: null,
    revision: 7,
    mutations: { text: 0, added: 0, removed: 0, attributes: 0, total: 0, layout: false, interaction: false },
  },
  frameMeta: { children: [], hidden: false, width: 1280, height: 720 },
};

globalThis.chrome = {
  tabs: {
    get: async (tabId) => ({ id: tabId, url: state.observeResult.url, title: state.observeResult.title, windowId: 1 }),
    query: async () => [],
    sendMessage: async () => ({}),
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
  },
  scripting: {
    executeScript: async (options) => {
      if (options && Array.isArray(options.files)) return [{ frameId: 0, result: null }];
      const args = Array.isArray(options && options.args) ? options.args : [];
      const name = typeof args[0] === 'string' ? args[0] : '';
      if (name === 'observe') {
        return [{ frameId: 0, result: { ok: true, result: state.observeResult } }];
      }
      if (name === 'frame-meta') {
        return [{ frameId: 0, result: { ok: true, result: state.frameMeta } }];
      }
      return [{ frameId: 0, result: null }];
    },
  },
  debugger: {
    attach: async () => {},
    detach: async () => {},
    sendCommand: async () => ({}),
    onEvent: listener(),
    onDetach: listener(),
  },
  runtime: {
    onConnect: listener(),
    onMessage: listener(),
    sendMessage: async () => ({}),
    getManifest: () => ({ manifest_version: 3, version: '0.4.5' }),
  },
  storage: {
    local: { get: async () => ({}), set: async () => {} },
    session: { get: async () => ({}), set: async () => {} },
  },
  webNavigation: {
    onCommitted: listener(),
    onCreatedNavigationTarget: listener(),
    getAllFrames: async () => [{ frameId: 0, parentFrameId: -1, url: state.observeResult.url, documentId: 'doc-1' }],
  },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1 }) },
  alarms: { create: async () => {}, clear: async () => {}, onAlarm: listener() },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { observeSmart, observeFrames } = await import('../../extension/src/tools/observation.js');
const { observeFrames: observeFramesOnly } = await import('../../extension/src/tools/observe-frames.js');

test('observeFrames 顶层返回主帧 url/title（首采就有，不依赖缓存）', async () => {
  const all = await observeFramesOnly({ tabId: 1, smart: true });
  assert.equal(all.url, 'https://example.test/app');
  assert.equal(all.title, 'Example App');
  assert.equal(all.frames.length, 1);
  assert.equal(all.frames[0].url, 'https://example.test/app');
});

test('observeSmart 首次调用（无缓存）返回 url/title/observation', async () => {
  const result = await observeSmart({ tabId: 1 });
  assert.equal(result.url, 'https://example.test/app');
  assert.equal(result.title, 'Example App');
  assert.match(result.observation, /Example App/);
  assert.equal(result.refs, 1);
});
