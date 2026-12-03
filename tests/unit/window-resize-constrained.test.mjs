// tests/unit/window-resize-constrained.test.mjs —— A08/A27 回归：
// 1) 扩展 windowResize 的 constrained 判定带 2px 容差：125% 缩放下 1100x700 被系统回成
//    1101x701 属正常取整，不算“被工作区上限夹住”；
// 2) CLI window resize 真正消费 result.constrained：受限时打印实际尺寸与提示并退出 2，
//    非受限时保持 ok 与退出码 0。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createWindowCommand } from '../../cli/commands/window.mjs';
import { ArgError, intFlag, requirePos } from '../../cli/lib/args.mjs';
import { renderTable } from '../../cli/lib/format.mjs';

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });

// 扩展 tabs.js 顶层会碰 chrome.storage.session 与 chrome.tabs.* 事件；给最小可用 stub。
globalThis.chrome = {
  runtime: { getManifest: () => ({ version: '0.4.5' }), onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(), sendMessage: async () => ({}), getURL: (p) => 'chrome-extension://stub/' + p, lastError: null },
  storage: {
    local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  tabs: {
    onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
    onDetached: listener(), onAttached: listener(),
    query: async () => [],
    get: async (tabId) => ({ id: tabId, windowId: 42, url: 'https://example.test/', title: 'example', index: 0, active: true }),
    create: async () => ({ id: 1, windowId: 42 }),
    remove: async () => {},
    update: async () => ({}),
    captureVisibleTab: async () => 'data:image/png;base64,',
    sendMessage: async () => ({ ok: true }),
  },
  windows: {
    getLastFocused: async () => ({ id: 42 }),
    get: async () => ({ id: 42, type: 'normal' }),
    create: async () => ({ id: 42 }),
    getAll: async () => [],
    update: async () => ({}),
  },
  debugger: { onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: { executeScript: async () => [] },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { windowResize } = await import('../../extension/src/tabs.js');

function stubUpdate(returned, calls = []) {
  chrome.windows.update = async (windowId, info) => {
    calls.push({ windowId, info });
    return returned;
  };
  return calls;
}

test('windowResize：1100x700 被回成 1101x701（差 1px）→ constrained=false', async () => {
  const calls = stubUpdate({ width: 1101, height: 701 });
  const result = await windowResize({ tabId: 7, width: 1100, height: 700 });
  assert.deepEqual(result, { ok: true, width: 1101, height: 701, constrained: false });
  assert.deepEqual(calls, [{ windowId: 42, info: { width: 1100, height: 700 } }]);
});

test('windowResize：任一轴差 >2px 才判 constrained', async () => {
  stubUpdate({ width: 1000, height: 600 });
  assert.deepEqual(await windowResize({ tabId: 7, width: 1100, height: 700 }), { ok: true, width: 1000, height: 600, constrained: true });

  stubUpdate({ width: 1103, height: 701 });
  assert.equal((await windowResize({ tabId: 7, width: 1100, height: 700 })).constrained, true);

  stubUpdate({ width: 1102, height: 702 });
  assert.equal((await windowResize({ tabId: 7, width: 1100, height: 700 })).constrained, false);

  stubUpdate({ width: 900, height: 650 });
  assert.equal((await windowResize({ tabId: 7, width: 900, height: 650 })).constrained, false);
});

function makeWindow(handler, { json = false } = {}) {
  const printed = [];
  const jsonBodies = [];
  return {
    printed,
    jsonBodies,
    cmd: createWindowCommand({
      callRpc: async (method, params) => handler(method, params),
      timeoutOf: () => 5000,
      outputFailure: (body) => { throw new Error(body.error.code + ': ' + body.error.message); },
      outputJsonBody: (body) => { jsonBodies.push(body); return 0; },
      isJson: () => json,
      print: (line) => printed.push(line),
      renderTable,
      requirePos,
      intFlag,
      ArgError,
    }),
  };
}

test('CLI window resize：constrained 打印实际尺寸与提示，退出码 2', async () => {
  const { cmd, printed } = makeWindow(() => ({ ok: true, result: { ok: true, width: 1000, height: 600, constrained: true } }));
  assert.equal(await cmd({ width: '1100', height: '700' }, ['window', 'resize']), 2);
  const text = printed.join('\n');
  assert.match(text, /窗口已被系统约束到 1000x600（工作区上限）/);
  assert.match(text, /bridge window <tab> --json/);
});

test('CLI window resize：非 constrained 保持 ok 与退出码 0', async () => {
  const { cmd, printed } = makeWindow(() => ({ ok: true, result: { ok: true, width: 1101, height: 701, constrained: false } }));
  assert.equal(await cmd({ width: '1100', height: '700' }, ['window', 'resize']), 0);
  assert.equal(printed.join('\n'), 'ok');
});

test('CLI window resize --json：constrained 仍输出单份 JSON，但退出码 2', async () => {
  const body = { ok: true, result: { ok: true, width: 1000, height: 600, constrained: true } };
  const { cmd, jsonBodies } = makeWindow(() => body, { json: true });
  assert.equal(await cmd({ width: '1100', height: '700' }, ['window', 'resize']), 2);
  assert.deepEqual(jsonBodies, [body]);

  const okBody = { ok: true, result: { ok: true, width: 1100, height: 700, constrained: false } };
  const jsonOk = makeWindow(() => okBody, { json: true });
  assert.equal(await jsonOk.cmd({ width: '1100', height: '700' }, ['window', 'resize']), 0);
});
