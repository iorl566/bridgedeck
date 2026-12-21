import test from 'node:test';
import assert from 'node:assert/strict';
import { createSubmit } from '../../daemon/submit.js';
import { runInQueues } from '../../daemon/route-queue.js';

/**
 * C#12 后 begin/settle 由 route-queue 在队列临界区内调用：测试里的 routeExtension 必须像真实
 * 实现一样走 runInQueues（否则钩子永远不会被调用，WAL 不会落账）。
 */
function make(overrides = {}) {
  const finished = [];
  const sessionQueue = { enqueue: async (key, fn) => fn() };
  const tabQueue = { enqueue: async (key, fn) => fn() };
  const api = createSubmit({
    intentLedger: {
      begin: () => ({ id: 'i1' }),
      finish: (intent, status) => finished.push(status),
    },
    routeExtension: async (route, method, timeoutMs) => runInQueues({
      route, method, run: async () => ({ ok: true }), sessionQueue, tabQueue, bypass: new Set(), commandQueue: null,
    }),
    withEffectState: (error, state) => { error.data = { ...(error.data || {}), effect_state: state }; return error; },
    annotateEffectSuccess: (result) => ({ ...result, effectState: 'committed' }),
    sessions: new Map([['s1', { sessionId: 's1' }]]),
    resolveSessionByScope: () => ({ session: { sessionId: 's1' } }),
    BridgeError: class extends Error {},
    ledgerTargetFromRoute: () => null,
    ...overrides,
  });
  return { api, finished, sessionQueue, tabQueue };
}

test('submitRouted 成功落账并标 committed', async () => {
  const { api, finished } = make();
  const result = await api.submitRouted({}, 'click', {}, 1000);
  assert.equal(result.effectState, 'committed');
  assert.deepEqual(finished, ['done']);
});

test('submitRouted 失败落账 unknown', async () => {
  const { api, finished, sessionQueue, tabQueue } = make({
    routeExtension: async (route, method) => runInQueues({
      route,
      method,
      run: async () => {
        const error = new Error('timeout');
        error.code = 'E_TIMEOUT';
        error.effectState = 'unknown';
        throw error;
      },
      sessionQueue: { enqueue: async (key, fn) => fn() },
      tabQueue: { enqueue: async (key, fn) => fn() },
      bypass: new Set(),
      commandQueue: null,
    }),
  });
  await assert.rejects(() => api.submitRouted({}, 'click', {}, 1000));
  assert.deepEqual(finished, ['unknown']);
});

test('submitRouted：WAL begin 失败时 fail-closed，不派发且不写 finish', async () => {
  let dispatched = 0;
  const { api, finished } = make({
    intentLedger: {
      begin: () => {
        const error = new Error('拒绝派发：意图 WAL 未能持久化');
        error.code = 'E_LEDGER_WAL_IO';
        error.effectState = 'none';
        error.dispatched = false;
        error.data = { reason: 'intent_wal_write_failed', effect_state: 'none', dispatched: false };
        throw error;
      },
      finish: (intent, status) => finished.push(status),
    },
    routeExtension: async (route, method) => runInQueues({
      route,
      method,
      run: async () => { dispatched += 1; return { ok: true }; },
      sessionQueue: { enqueue: async (key, fn) => fn() },
      tabQueue: { enqueue: async (key, fn) => fn() },
      bypass: new Set(),
      commandQueue: null,
    }),
  });
  await assert.rejects(
    () => api.submitRouted({}, 'click', {}, 1000),
    (error) => error.code === 'E_LEDGER_WAL_IO' && error.data.dispatched === false && error.data.effect_state === 'none',
  );
  assert.equal(dispatched, 0, 'WAL 预写失败时动作不得派发');
  assert.deepEqual(finished, [], 'begin 失败后不得再写 finish');
});

test('applySessionScope 解析并删除 sessionScope', () => {
  const { api } = make();
  const params = { sessionScope: 'project:x' };
  api.applySessionScope(params);
  assert.equal(params.session, 's1');
  assert.equal(params.sessionScope, undefined);
});
