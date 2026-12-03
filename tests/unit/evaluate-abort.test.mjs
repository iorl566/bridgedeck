// tests/unit/evaluate-abort.test.mjs —— A03：evaluate 取消贯穿。
// 假 chrome/假 cdp 造一个永不 settle 的 Runtime.evaluate：
// * abort 后必须立刻结束等待（不能等浏览器恢复）；
// * 分类按“是否已派发”：未派发 none/dispatched:false，已派发被取消 unknown；
// * 迟到 settle 的 reject 必须被吞掉，不能出 unhandledRejection。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const state = {
  attachCalls: 0,
  detachCalls: 0,
  sendCalls: [],
  reply: { result: { type: 'number', value: 42 } },
  hang: null,
};

globalThis.chrome = {
  scripting: { executeScript: async () => [{ result: { ok: true, value: 42 } }] },
  debugger: {
    attach: async () => { state.attachCalls += 1; },
    detach: async () => { state.detachCalls += 1; },
    sendCommand: (target, method, params) => {
      state.sendCalls.push({ target, method, params });
      if (state.hang) return state.hang;
      return Promise.resolve(state.reply);
    },
    onEvent: { addListener() {} },
    onDetach: { addListener() {} },
  },
  tabs: { get: async (tabId) => ({ id: tabId, active: true }) },
};

const {
  bindCommandAbort, commandAbortSignal, evalByCdp, unbindCommandAbort,
} = await import('../../extension/src/inject.js');
const { cancelledEffectState, isAbortError } = await import('../../extension/src/browser-driver/command-deadline.js');
const { beginCommand, endCommand } = await import('../../extension/src/command-context.js');

function reset() {
  state.attachCalls = 0;
  state.detachCalls = 0;
  state.sendCalls = [];
  state.reply = { result: { type: 'number', value: 42 } };
  state.hang = null;
}

const until = async (predicate) => {
  for (let i = 0; i < 300; i += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setImmediate(resolve));
  }
  throw new Error('等待条件超时');
};

test('cancelledEffectState 按“是否已派发”分类副作用状态', () => {
  assert.deepEqual(cancelledEffectState(false), { effect_state: 'none', dispatched: false, phase: 'precondition' });
  assert.deepEqual(cancelledEffectState(true), { effect_state: 'unknown', dispatched: true, phase: 'execution' });
});

test('Runtime.evaluate 永不 settle：abort 后立即返回 E_CANCELLED（已派发 → unknown）', async () => {
  reset();
  state.hang = new Promise(() => {});
  const controller = new AbortController();
  let settled = false;
  const pending = evalByCdp(7, 'document.title', controller.signal)
    .then((value) => ({ value }), (error) => ({ error, isAbort: isAbortError(error) }));
  pending.then(() => { settled = true; });
  await until(() => state.sendCalls.length === 1);
  assert.equal(state.sendCalls[0].method, 'Runtime.evaluate');

  controller.abort();
  await until(() => settled);
  const { error, isAbort } = await pending;

  assert.equal(isAbort, false, '取消应被归类为 E_CANCELLED，而不是裸 AbortError');
  assert.equal(error.code, 'E_CANCELLED');
  assert.deepEqual(error.data, { effect_state: 'unknown', dispatched: true, phase: 'execution' });

  // 取消不能把该 tab 的读门关死：后续 evaluate 必须立刻可用。
  state.hang = null;
  assert.equal((await evalByCdp(7, '42')).value, 42);
});

test('派发前已取消：不碰 CDP，分类 none + dispatched:false', async () => {
  reset();
  const controller = new AbortController();
  controller.abort();
  await assert.rejects(() => evalByCdp(8, '1', controller.signal), (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.deepEqual(error.data, { effect_state: 'none', dispatched: false, phase: 'precondition' });
    return true;
  });
  assert.equal(state.attachCalls, 0, '已取消的命令不应再 attach debugger');
  assert.equal(state.sendCalls.length, 0, '已取消的命令不应派发 Runtime.evaluate');
});

test('bridge 登记的命令信号：evalByCdp 不显式传参也能被取消并标记已派发', async () => {
  reset();
  state.hang = new Promise(() => {});
  const controller = new AbortController();
  let dispatchFence = 0;
  beginCommand(9, 'cmd-9');
  bindCommandAbort('cmd-9', 9, controller.signal, () => { dispatchFence += 1; });
  assert.equal(commandAbortSignal(9), controller.signal);

  const pending = evalByCdp(9, '1').then((value) => ({ value }), (error) => ({ error }));
  await until(() => state.sendCalls.length === 1);
  assert.equal(dispatchFence, 1, '派发前应触发 onDispatch 栅栏');

  controller.abort();
  const { error } = await pending;
  assert.equal(error.code, 'E_CANCELLED');
  assert.deepEqual(error.data, { effect_state: 'unknown', dispatched: true, phase: 'execution' });

  unbindCommandAbort('cmd-9');
  endCommand(9, 'cmd-9');
  assert.equal(commandAbortSignal(9), null);
});

test('取消后迟到的原生 CDP reject 被吞掉：没有 unhandledRejection', async () => {
  reset();
  let rejectLate;
  state.hang = new Promise((_, reject) => { rejectLate = reject; });
  const controller = new AbortController();
  const unhandled = [];
  const onUnhandled = (reason) => unhandled.push(reason);
  process.on('unhandledRejection', onUnhandled);
  try {
    const pending = evalByCdp(10, '1', controller.signal).catch((error) => error);
    await until(() => state.sendCalls.length === 1);
    controller.abort();
    const error = await pending;
    assert.equal(error.code, 'E_CANCELLED');

    rejectLate(new Error('late debugger failure'));
    await new Promise((resolve) => setImmediate(resolve));
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(unhandled, [], '迟到 settle 的 reject 必须被 .catch 吞掉');
  } finally {
    process.removeListener('unhandledRejection', onUnhandled);
  }
});

test('bridge.js 在 deadline/取消时 abort 并按派发状态回 E_CANCELLED', () => {
  const bridge = readFileSync(new URL('../../extension/src/bridge.js', import.meta.url), 'utf8');
  assert.match(bridge, /ABORTABLE_COMMANDS = new Set\(\['evaluate', 'download'\]\)/);
  assert.match(bridge, /bindCommandAbort\(commandId, meta\.tabId, entry\.controller\.signal/);
  assert.match(bridge, /entry\.controller\.abort\(\)/);
  assert.match(bridge, /code: 'E_CANCELLED'/);
  assert.match(bridge, /cancelledEffectState\(entry\.dispatched\)/);
  assert.match(bridge, /endGuardedCommand\(commandId\)/);
});
