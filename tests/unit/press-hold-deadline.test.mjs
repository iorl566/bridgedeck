// tests/unit/press-hold-deadline.test.mjs —— press 的 hold 上限、每步 abort/deadline 与 finally 松键（S10 / A04）。
//
// 只读源码断言 + 行为断言：
// - 源码层面守住“不再硬夹 5000ms / 每步有检查点 / finally 补 keyUp / CLI 不静默夹 hold”；
// - 行为层面用最小 chrome.debugger stub 驱动真实的 keyboard.js（hold 用真实计时器，deadline 用 80ms 级别）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = (relative) => readFileSync(new URL('../../' + relative, import.meta.url), 'utf8');

// 扩展 runtime 顶层会读 chrome（debugger/alarms 等）；先装最小 stub 再动态导入，
// 保证测的是扩展运行时同一份实现（与 tests/unit/input-coalesce.test.mjs 同口径）。
const listener = () => ({ addListener() {}, removeListener() {} });
const sent = [];
if (!globalThis.chrome) {
  globalThis.chrome = {
    runtime: { onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(), sendMessage: async () => ({}), getURL: (p) => 'chrome-extension://stub/' + p, lastError: null, getManifest: () => ({ version: '0.1.2' }) },
    storage: {
      session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
      local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
      onChanged: listener(),
    },
    alarms: { create: async () => {}, onAlarm: listener() },
    tabs: { onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(), query: async () => [], get: async () => ({ id: 1 }), create: async () => ({ id: 1 }), remove: async () => {}, update: async () => ({}), captureVisibleTab: async () => '' },
    windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1 }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
    debugger: {
      onEvent: listener(),
      onDetach: listener(),
      attach: async () => {},
      detach: async () => {},
      sendCommand: async (target, method, params) => {
        sent.push({ tabId: target.tabId, method, params });
        return {};
      },
    },
    offscreen: { hasDocument: async () => false, createDocument: async () => {} },
    scripting: { executeScript: async () => [] },
    webRequest: { onBeforeRequest: listener(), onSendHeaders: listener(), onCompleted: listener(), onErrorOccurred: listener() },
    downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
    action: { openPopup: async () => {} },
    permissions: { contains: async () => true },
  };
}

const { clampPressHoldMs, MAX_PRESS_HOLD_MS, trustedKey } = await import('../../extension/src/tools/keyboard.js');
const { cancelCommand, registerCommand, unregisterCommand } = await import('../../extension/src/command-cancel.js');
const { inputTransactions } = await import('../../extension/src/lib/input-transaction.js');

const typesOf = () => sent.map((item) => item.params && item.params.type);

test('clampPressHoldMs：8000ms 原样保留，只按协议上限 60000ms 收敛', () => {
  assert.equal(MAX_PRESS_HOLD_MS, 60000, '上限必须与 lib/schemas.mjs press.holdMs maximum 一致');
  assert.equal(clampPressHoldMs(8000), 8000, '请求 8000ms 不能被夹成 5000ms');
  assert.equal(clampPressHoldMs(59999), 59999);
  assert.equal(clampPressHoldMs(60001), 60000);
  assert.equal(clampPressHoldMs('250'), 250);
  assert.equal(clampPressHoldMs(-100), 0);
  assert.equal(clampPressHoldMs(undefined), 0);
});

test('源码：keyboard.js 不再有 5000 硬夹，keyDown/char/hold/keyUp 前均有检查点与 finally keyUp', () => {
  const source = read('extension/src/tools/keyboard.js');
  assert.doesNotMatch(source, /Math\.min\(\s*5000\s*,/, 'keyboard.js 不得再把 holdMs 夹到 5000ms');
  assert.match(source, /MAX_PRESS_HOLD_MS\s*=\s*60000/);
  for (const step of ['keyDown', 'char', 'hold', 'keyUp']) {
    assert.match(source, new RegExp("check\\('" + step + "'\\)"), '缺少 ' + step + ' 前的 abort/deadline 检查点');
  }
  assert.match(source, /isCommandCancelled\(/, '检查点必须消费命令取消标记');
  assert.match(source, /finally\s*\{[\s\S]*?await keyUp\(\)[\s\S]*?\}/, 'finally 必须 best-effort 补 keyUp');
});

test('源码：page.mjs 不再按 timeout-500 静默夹 holdMs，只做协议上限校验', () => {
  const source = read('cli/commands/page.mjs');
  assert.doesNotMatch(source, /params\.holdMs\s*=\s*Math\.min\(/, 'CLI 不得再静默夹 holdMs');
  assert.doesNotMatch(source, /timeoutOf\(flags\)\s*-\s*500/, 'CLI 不得再按命令预算裁剪 hold');
  assert.match(source, /params\.holdMs\s*=\s*hold;/, 'holdMs 应原样透传');
  assert.match(source, /MAX_PRESS_HOLD_MS/, '只保留上限校验常量');
});

test('行为：deadline 到点停止 hold、抛 E_TIMEOUT 并在 finally 补 keyUp', async () => {
  sent.length = 0;
  const started = Date.now();
  await assert.rejects(trustedKey(311, 'a', 8000, { timeoutMs: 80 }), (error) => {
    assert.equal(error.code, 'E_TIMEOUT');
    assert.equal(error.data.phase, 'hold');
    assert.equal(error.data.dispatched, 'partial');
    assert.equal(error.data.holdMs, 8000, '证据里保留请求的 hold，而不是夹后的值');
    return true;
  });
  assert.ok(Date.now() - started < 2000, 'deadline 到点应立即停止，不能等满 8000ms');
  assert.deepEqual(typesOf(), ['rawKeyDown', 'char', 'keyUp'], '文本键：rawKeyDown → char → 到点松键');
  assert.equal(inputTransactions.get(311), null, 'finally 必须释放输入事务');
});

test('行为：hold 中被取消 → 停止后续派发但 finally 仍松键', async () => {
  sent.length = 0;
  registerCommand('cmd-press-cancel');
  const pending = trustedKey(312, 'Enter', 8000, { commandId: 'cmd-press-cancel' });
  await new Promise((resolve) => setTimeout(resolve, 40));
  cancelCommand('cmd-press-cancel');
  await assert.rejects(pending, (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.equal(error.data.phase, 'hold');
    return true;
  });
  unregisterCommand('cmd-press-cancel');
  assert.deepEqual(typesOf(), ['keyDown', 'keyUp'], 'Enter 的 text 合进 keyDown；取消后只补一次 keyUp');
  assert.equal(inputTransactions.get(312), null, '取消路径也要释放输入事务');
});

test('行为：派发前已取消 → 零派发、无残留输入事务', async () => {
  sent.length = 0;
  registerCommand('cmd-press-before');
  cancelCommand('cmd-press-before');
  await assert.rejects(trustedKey(313, 'Enter', 50, { commandId: 'cmd-press-before' }), (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.equal(error.data.phase, 'keyDown');
    assert.equal(error.data.dispatched, 'none');
    return true;
  });
  unregisterCommand('cmd-press-before');
  assert.equal(sent.length, 0, 'keyDown 前已 abort，不应再产生任何按键事件');
  assert.equal(inputTransactions.get(313), null);
});

test('行为：正常 hold 不被 deadline 误杀，按请求时长松键', async () => {
  sent.length = 0;
  const started = Date.now();
  await trustedKey(314, 'Enter', 60, { timeoutMs: 5000 });
  assert.ok(Date.now() - started >= 50, 'hold=60ms 必须真的按住，而不是立即松键');
  assert.deepEqual(typesOf(), ['keyDown', 'keyUp']);
  assert.equal(inputTransactions.get(314), null);
});
