// debugger attach 硬超时与迟到完成 fencing（reports/gap/global.json A02）。
// chrome.debugger.attach 用永不 resolve 的桩模拟挂起，验证：
//   1) attach 到点 reject E_TIMEOUT，并尝试 detach；
//   2) attachInFlight 不残留，同一 tab 之后还能重新发起 attach；
//   3) 超时后才 resolve 的 attach 不会被当成已挂载，会再 detach 回滚；
//   4) 超时后才 reject 的 attach 被吞掉，不产生 unhandledRejection。
import test from 'node:test';
import assert from 'node:assert/strict';

const state = { attachCalls: 0, detachCalls: 0, attachImpl: null };

globalThis.chrome = {
  debugger: {
    attach: (...args) => {
      state.attachCalls += 1;
      if (state.attachImpl) return state.attachImpl(...args);
      return new Promise(() => {});
    },
    detach: async () => {
      state.detachCalls += 1;
    },
    sendCommand: async () => ({}),
    onEvent: { addListener() {} },
    onDetach: { addListener() {} },
  },
  tabs: {},
};

const { attach, isAttached, attachedCount, ATTACH_TIMEOUT_MS } = await import('../../extension/src/debugger.js');

function pendingForever() {
  return new Promise(() => {});
}

test('默认超时常量是 10s', () => {
  assert.equal(ATTACH_TIMEOUT_MS, 10000);
});

test('attach 挂起时按 timeoutMs 超时：reject E_TIMEOUT 并尝试 detach', async () => {
  state.attachCalls = 0;
  state.detachCalls = 0;
  state.attachImpl = pendingForever;
  const error = await attach(7, { timeoutMs: 30 }).then(
    () => { throw new Error('attach 不应成功'); },
    (err) => err,
  );
  assert.equal(error.code, 'E_TIMEOUT');
  assert.match(error.message, /挂载调试器超时/);
  assert.equal(typeof error.hint, 'string');
  assert.match(error.hint, /DevTools/);
  assert.equal(state.attachCalls, 1);
  assert.ok(state.detachCalls >= 1, '超时后必须尝试 chrome.debugger.detach');
  assert.equal(isAttached(7), false);
  assert.equal(attachedCount(), 0);
});

test('超时后 attachInFlight 不残留：同一 tab 能再次发起 attach', async () => {
  state.attachImpl = pendingForever;
  const before = state.attachCalls;
  await assert.rejects(attach(7, { timeoutMs: 30 }), (err) => err.code === 'E_TIMEOUT');
  assert.equal(state.attachCalls, before + 1, '必须重新调用 chrome.debugger.attach，而不是复用超时的 promise');
});

test('超时后才 resolve 的 attach 不能当成已挂载：清状态并 detach 回滚', async () => {
  let releaseLate;
  state.attachImpl = () => new Promise((resolve) => {
    releaseLate = resolve;
  });
  state.detachCalls = 0;
  await assert.rejects(attach(8, { timeoutMs: 30 }), (err) => err.code === 'E_TIMEOUT');
  const detachAfterTimeout = state.detachCalls;
  assert.equal(isAttached(8), false);
  releaseLate();
  await new Promise((resolve) => setTimeout(resolve, 30));
  assert.equal(isAttached(8), false, '迟到 attach 不能写入 states');
  assert.equal(state.detachCalls, detachAfterTimeout + 1, '迟到 attach 需要再次 detach 回滚');
});

test('超时后才 reject 的 attach 被吞掉，不产生 unhandledRejection', async () => {
  let rejectLate;
  state.attachImpl = () => new Promise((_, reject) => {
    rejectLate = reject;
  });
  const unhandled = [];
  const onUnhandled = (reason) => unhandled.push(reason);
  process.on('unhandledRejection', onUnhandled);
  try {
    await assert.rejects(attach(9, { timeoutMs: 30 }), (err) => err.code === 'E_TIMEOUT');
    rejectLate(new Error('Another debugger is already attached'));
    await new Promise((resolve) => setTimeout(resolve, 50));
    assert.deepEqual(unhandled, []);
  } finally {
    process.off('unhandledRejection', onUnhandled);
  }
});
