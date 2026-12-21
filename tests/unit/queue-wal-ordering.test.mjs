// tests/unit/queue-wal-ordering.test.mjs —— C#12：Intent WAL 的 begin/settle 必须在队列临界区内。
//
// 覆盖：
// - route-queue 钩子顺序：begin 在拿到队列槽位后、run 之前；settle 在 run 结束之后、下一个排队者开始之前；
// - begin 抛错（E_LEDGER_WAL_IO）时 run 不执行、队列不卡死；
// - 排队期间会话 tabId 被替换/重绑：执行前同步 route.params.tabId（派发到会话当前 tab）；
// - command-queue.replaceTabKey：旧 tab 键的 holder/等待者迁到新键，释放时按别名清 holder 且不丢等待者。
import test from 'node:test';
import assert from 'node:assert/strict';
import { runInQueues, INTENT_QUEUE_HOOK } from '../../daemon/route-queue.js';
import { createCommandQueue } from '../../daemon/command-queue.js';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function deferred() {
  let resolve;
  const promise = new Promise((res) => { resolve = res; });
  return { promise, resolve };
}

function hookedRoute(sessionId, tabId) {
  const route = {
    session: { sessionId, tabId },
    params: { tabId },
  };
  return route;
}

test('route-queue：begin 在 run 前、settle 在队列释放前，下一排队者只能看到已结算状态', async () => {
  const queue = createCommandQueue({});
  const events = [];
  const gate = deferred();
  let firstStarted = deferred();
  const route1 = hookedRoute('s1', 7);
  route1[INTENT_QUEUE_HOOK] = {
    enter() { events.push('enter:1'); return { id: 'i1' }; },
    settle(error) { events.push('settle:1:' + (error ? 'error' : 'done')); },
  };
  const route2 = hookedRoute('s1', 7);
  route2[INTENT_QUEUE_HOOK] = {
    enter() { events.push('enter:2'); return { id: 'i2' }; },
    settle(error) { events.push('settle:2:' + (error ? 'error' : 'done')); },
  };

  const p1 = runInQueues({
    route: route1, method: 'click',
    run: async () => {
      events.push('run:1:start');
      firstStarted.resolve();
      await gate.promise;
      events.push('run:1:end');
      return 'one';
    },
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  await firstStarted.promise;
  const p2 = runInQueues({
    route: route2, method: 'fill',
    run: async () => { events.push('run:2'); return 'two'; },
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  await sleep(10);
  // 第一个命令仍在执行：第二个的 begin 绝不能已经发生。
  assert.deepEqual(events, ['enter:1', 'run:1:start']);
  gate.resolve();
  assert.equal(await p1, 'one');
  assert.equal(await p2, 'two');
  assert.deepEqual(events, [
    'enter:1', 'run:1:start', 'run:1:end', 'settle:1:done',
    'enter:2', 'run:2', 'settle:2:done',
  ]);
});

test('route-queue：begin 抛 E_LEDGER_WAL_IO 时 run 不执行，且队列随后可继续工作', async () => {
  const queue = createCommandQueue({});
  const events = [];
  const routeFail = hookedRoute('s1', 7);
  routeFail[INTENT_QUEUE_HOOK] = {
    enter() {
      const error = new Error('拒绝派发：意图 WAL 未能持久化');
      error.code = 'E_LEDGER_WAL_IO';
      throw error;
    },
    settle() { events.push('settle-fail-should-not-run'); },
  };
  await assert.rejects(
    () => runInQueues({
      route: routeFail, method: 'click',
      run: async () => { events.push('run-should-not-happen'); return 'nope'; },
      sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
    }),
    (error) => error.code === 'E_LEDGER_WAL_IO',
  );
  assert.deepEqual(events, []);

  // 队列槽位必须已释放：下一条命令正常 begin/run/settle。
  const okRoute = hookedRoute('s1', 7);
  okRoute[INTENT_QUEUE_HOOK] = {
    enter() { events.push('enter:ok'); return { id: 'ok' }; },
    settle(error) { events.push('settle:ok:' + (error ? 'error' : 'done')); },
  };
  const result = await runInQueues({
    route: okRoute, method: 'click',
    run: async () => { events.push('run:ok'); return 'ok'; },
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  assert.equal(result, 'ok');
  assert.deepEqual(events, ['enter:ok', 'run:ok', 'settle:ok:done']);
});

test('route-queue：run 抛错时在队列内按错误结算（settle 收到原始错误），下一个排队者看到错误结算之后的状态', async () => {
  const queue = createCommandQueue({});
  const events = [];
  let firstStarted = deferred();
  const gate = deferred();
  const route1 = hookedRoute('s1', 7);
  route1[INTENT_QUEUE_HOOK] = {
    enter() { events.push('enter:1'); return { id: 'i1' }; },
    settle(error) { events.push('settle:1:' + (error && error.code)); },
  };
  const route2 = hookedRoute('s1', 7);
  route2[INTENT_QUEUE_HOOK] = {
    enter() { events.push('enter:2'); return { id: 'i2' }; },
    settle(error) { events.push('settle:2:' + (error ? 'error' : 'done')); },
  };
  const p1 = runInQueues({
    route: route1, method: 'click',
    run: async () => {
      events.push('run:1:start');
      firstStarted.resolve();
      await gate.promise;
      events.push('run:1:throw');
      const error = new Error('timed out');
      error.code = 'E_TIMEOUT';
      throw error;
    },
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  await firstStarted.promise;
  const p2 = runInQueues({
    route: route2, method: 'fill',
    run: async () => { events.push('run:2'); return 'two'; },
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  await sleep(10);
  assert.deepEqual(events, ['enter:1', 'run:1:start']);
  gate.resolve();
  await assert.rejects(() => p1, (error) => error.code === 'E_TIMEOUT');
  assert.equal(await p2, 'two');
  assert.deepEqual(events, [
    'enter:1', 'run:1:start', 'run:1:throw', 'settle:1:E_TIMEOUT',
    'enter:2', 'run:2', 'settle:2:done',
  ]);
});

test('route-queue：排队期间会话 tab 被替换，执行前把 route.params.tabId 同步为会话当前 tabId', async () => {
  const queue = createCommandQueue({});
  const session = { sessionId: 's1', tabId: 7 };
  const gate = deferred();
  let firstStarted = deferred();
  const route1 = { session, params: { tabId: 7 } };
  const p1 = runInQueues({
    route: route1, method: 'click',
    run: async () => {
      firstStarted.resolve();
      await gate.promise;
      return 'first:' + route1.params.tabId;
    },
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  await firstStarted.promise;
  // 模拟标签页替换（daemon 把 session.tabId 从 7 迁到 17）后，一条已 prepareRoute 的排队命令执行。
  session.tabId = 17;
  const route2 = { session, params: { tabId: 7 } };
  const p2 = runInQueues({
    route: route2, method: 'fill',
    run: async () => ({ tabId: route2.params.tabId }),
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  await sleep(10);
  gate.resolve();
  assert.equal(await p1, 'first:7', '已开始执行的命令不改写参数');
  assert.deepEqual(await p2, { tabId: 17 }, '排队中的命令跟随会话当前 tabId');

  // 实例方法（tab.close 等）允许显式指定别的 tabId：即使带 session 也不能被改写成 session.tabId。
  const route3 = { session, params: { tabId: 99 } };
  const r3 = await runInQueues({
    route: route3, method: 'tab.close',
    run: async () => ({ tabId: route3.params.tabId }),
    sessionQueue: queue, tabQueue: queue, bypass: new Set(), commandQueue: queue,
  });
  assert.deepEqual(r3, { tabId: 99 }, '实例方法的显式 tabId 不得被会话当前 tabId 覆盖');
});

test('command-queue.replaceTabKey：旧 tab 键 holder/等待者迁到新键，释放后按顺序唤醒且不丢命令', async () => {
  const queue = createCommandQueue({});
  const log = [];
  let releaseA;
  const gateA = new Promise((resolve) => { releaseA = resolve; });
  let aStarted;
  const startedA = new Promise((resolve) => { aStarted = resolve; });

  const pA = queue.dispatch({
    sessionId: 's1', tabKey: 'tab:7', method: 'click',
    run: async () => {
      log.push('A:start');
      aStarted();
      await gateA;
      log.push('A:end');
      return 'A';
    },
  });
  await startedA;
  const pB = queue.dispatch({
    sessionId: 's2', tabKey: 'tab:7', method: 'click',
    run: async () => { log.push('B'); return 'B'; },
  });
  await sleep(10);
  const moved = queue.replaceTabKey('tab:7', 'tab:17');
  assert.equal(moved.ok, true);
  assert.equal(moved.moved, true);
  assert.equal(queue.replaceTabKey('tab:7', 'tab:17').idempotent, true, '重复迁移幂等');
  // 替换后按新 tab 键入队的命令：排在已迁移的 B 之后。
  const pC = queue.dispatch({
    sessionId: 's3', tabKey: 'tab:17', method: 'click',
    run: async () => { log.push('C'); return 'C'; },
  });
  await sleep(10);
  assert.deepEqual(log, ['A:start'], 'A 未结束时 B/C 都不能开始');
  releaseA();
  assert.deepEqual(await Promise.all([pA, pB, pC]), ['A', 'B', 'C']);
  assert.deepEqual(log, ['A:start', 'A:end', 'B', 'C'], 'B（旧键等待者）先于按新键入队的 C');
  // 旧键名现在解析到新键：仍可派发且顺序执行。
  const moved2 = await queue.dispatch({
    sessionId: 's4', tabKey: 'tab:7', method: 'click',
    run: async () => { log.push('D'); return 'D'; },
  });
  assert.equal(moved2, 'D');
  assert.deepEqual(log, ['A:start', 'A:end', 'B', 'C', 'D']);
  // 诊断里只有新 tab 键；旧键不再单独占一个队列。
  const tabs = queue.diagnostics().fairness.tabs.map((item) => item.tabKey);
  assert.equal(tabs.includes('tab:17'), true);
  assert.equal(tabs.includes('tab:7'), false);
});

test('runInQueues：未注入 commandQueue 的旧两层队列路径同样在队列内执行 begin/settle', async () => {
  const calls = [];
  const sessionQueue = { enqueue: async (key, fn) => { calls.push('session:' + key); return fn(); } };
  const tabQueue = { enqueue: async (key, fn) => { calls.push('tab:' + key); return fn(); } };
  const route = hookedRoute('s1', 7);
  route[INTENT_QUEUE_HOOK] = {
    enter() { calls.push('begin'); return { id: 'i1' }; },
    settle(error) { calls.push('settle:' + (error ? 'error' : 'done')); },
  };
  const result = await runInQueues({
    route, method: 'click',
    run: async () => { calls.push('run'); return 'legacy-ok'; },
    sessionQueue, tabQueue, bypass: new Set(), commandQueue: null,
  });
  assert.equal(result, 'legacy-ok');
  assert.deepEqual(calls, ['session:s1', 'tab:tab:7', 'begin', 'run', 'settle:done']);
});
