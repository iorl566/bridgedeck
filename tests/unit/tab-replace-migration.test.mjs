// tests/unit/tab-replace-migration.test.mjs —— 标签生命周期事件（A#11a / A#11b，BSK 0.7 对齐）。
//
// 直接驱动 daemon/extension-events.js 的 handler（ctx 注入真实 IntentLedger / SessionRunLog /
// SessionLeases / TabControl / TabReservations），不启动 daemon 进程，覆盖：
// - tab-replaced：owner 校验、先迁 Intent WAL（UNKNOWN 冻结迁移并落盘）、session.tabId/runLog/
//   租约/预占/控制权/队列键、共享会话、非法 id / 重复事件 / 未知 tab；
// - tab-closed/tab-removed：owner 校验、非法 id、共享会话逐个清理、死缓存/租约释放、重复事件幂等、
//   isWindowClosing 仍清理（本 daemon 无独立 window-closed 通道）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createExtensionEventHandler } from '../../daemon/extension-events.js';
import { IntentLedger, createMemoryLedgerStorage } from '../../lib/intent-ledger.mjs';
import { SessionRunLog } from '../../lib/run-log.mjs';
import { createSessionLeases } from '../../lib/session-lease.mjs';
import { TabReservations } from '../../lib/tab-reservations.mjs';
import { TabControl } from '../../lib/tab-control.mjs';

function makeHarness({ storage = createMemoryLedgerStorage() } = {}) {
  const sessions = new Map();
  const calls = {
    saved: [], aliasesCleared: [], transfers: [], finished: [], dropped: [],
    events: [], logs: [], queueMoves: [],
  };
  const intentLedger = new IntentLedger({ storage });
  const sessionLeases = createSessionLeases({ defaultTtlMs: 60_000 });
  const tabReservations = new TabReservations();
  const tabControl = new TabControl();
  const sessionQueue = {
    drop: (key) => calls.dropped.push('session:' + key),
    replaceTabKey: (from, to) => { calls.queueMoves.push([from, to]); return { ok: true, from, to, moved: true }; },
  };
  const tabQueue = {
    drop: (key) => calls.dropped.push('tab:' + key),
    replaceTabKey: (from, to) => { calls.queueMoves.push([from, to]); return { ok: true, from, to, moved: true }; },
  };
  const ctx = {
    normalizeSettings: (params) => ({ borrowConfirm: params.borrowConfirm !== false, allowHelp: params.allowHelp !== false }),
    log: (message) => calls.logs.push(String(message)),
    humanEventSeen: new Map(),
    sessions,
    sendInstanceEvent: (instance, type, payload) => calls.events.push({ type, payload }),
    stopSession: async () => {},
    aliases: { clear: (sessionId) => calls.aliasesCleared.push(sessionId) },
    releaseTransfersForSession: (sessionId) => calls.transfers.push(sessionId),
    sessionState: {
      finish: (sessionId) => calls.finished.push(sessionId),
      pause: () => {}, resume: () => {},
    },
    sessionQueue,
    tabQueue,
    saveSessions: (options) => calls.saved.push(options || {}),
    sessionLeases,
    intentLedger,
    tabControl,
    tabReservations,
  };
  return { ctx, handler: createExtensionEventHandler(ctx), sessions, calls, intentLedger, sessionLeases, tabReservations, tabControl, storage };
}

function addSession(sessions, id, overrides = {}) {
  const session = {
    sessionId: id,
    instanceId: 'i1',
    tabId: 7,
    windowId: 111,
    shared: false,
    borrowed: false,
    paused: false,
    url: 'https://old.test/',
    title: 'Old',
    observation: { text: 'cached', at: 1 },
    runLog: new SessionRunLog(),
    ...overrides,
  };
  sessions.set(id, session);
  return session;
}

test('runLog.replaceTab：只迁移旧 tabId 的步骤，非法参数返回 0', () => {
  const log = new SessionRunLog();
  log.record({ method: 'click', tabId: 7, target: { ref: '@e1' } });
  log.record({ method: 'navigate', tabId: 8, url: 'https://other.test/a' });
  log.record({ method: 'navigate', tabId: 7, url: 'https://old.test/page?x=1' });
  assert.equal(log.replaceTab(7, 17), 2);
  const steps = log.snapshot().steps;
  assert.deepEqual(steps.map((step) => step.tabId), [17, 8, 17]);
  assert.equal(steps[2].origin, 'https://old.test');
  assert.equal(steps[2].dropped_query, true);
  assert.equal(log.replaceTab(0, 17), 0);
  assert.equal(log.replaceTab(17, 17), 0);
  assert.equal(log.replaceTab('bad', 17), 0);
});

test('tab-replaced：先迁 Intent WAL 冻结，再迁 session.tabId/runLog/租约/预占/控制权/队列键并落盘', () => {
  const storage = createMemoryLedgerStorage();
  const h = makeHarness({ storage });
  const s1 = addSession(h.sessions, 's1');
  s1.runLog.record({ method: 'click', tabId: 7, target: { ref: '@e1' } });
  s1.runLog.record({ method: 'navigate', tabId: 7, url: 'https://old.test/a' });
  // 旧 tab 上的 UNKNOWN 冻结（带 target.tabId）。
  const entry = h.intentLedger.begin('click', { ref: '@e1', tabId: 7 }, { tabId: 7, sessionId: 's1' });
  h.intentLedger.finish(entry, 'unknown');
  h.sessionLeases.acquire(7, 's1', { reason: 'session-start' });
  h.tabReservations.reserve(7, 's1');
  h.tabControl.attach(7, 's1', { mode: 'exclusive' });

  h.handler({ instanceId: 'i1' }, {
    event: 'tab-replaced',
    params: { removedTabId: 7, addedTabId: 17, windowId: 222, url: 'https://new.test/', title: 'New' },
  });

  // 会话字段迁移 + 观测缓存失效。
  assert.equal(s1.tabId, 17);
  assert.equal(s1.windowId, 222);
  assert.equal(s1.url, 'https://new.test/');
  assert.equal(s1.title, 'New');
  assert.equal(s1.observation, null);
  // runLog 步骤迁到新 tabId（顺序/内容不变）。
  assert.deepEqual(s1.runLog.snapshot().steps.map((step) => step.tabId), [17, 17]);
  // 账本：条目与 target.tabId 都迁到 17，新 tab 继续冻结、旧 tab 不再被拦。
  assert.equal(h.intentLedger.entries[0].tabId, 17);
  assert.equal(h.intentLedger.entries[0].target.tabId, 17);
  assert.equal(h.intentLedger.entries[0].state, 'unknown');
  const blockedNew = h.intentLedger.checkReplay('click', { tabId: 17, sessionId: 's1' });
  assert.equal(blockedNew.ok, false);
  assert.equal(blockedNew.code, 'E_LEDGER_PENDING');
  assert.equal(blockedNew.blocker.tabId, 17);
  assert.equal(h.intentLedger.checkReplay('click', { tabId: 7, sessionId: 's1' }).ok, true);
  // 账本迁移已写 WAL（replace 帧）：用同一存储重开账本，新 tab 依然冻结（崩溃恢复语义）。
  const reopened = new IntentLedger({ storage });
  assert.equal(reopened.checkReplay('click', { tabId: 17, sessionId: 's1' }).ok, false);
  assert.equal(reopened.checkReplay('click', { tabId: 7, sessionId: 's1' }).ok, true);
  // 租约 / 预占 / 控制权随 tabId 迁移。
  assert.equal(h.sessionLeases.status(7), null);
  const lease = h.sessionLeases.status(17);
  assert.equal(lease.holder, 's1');
  assert.equal(lease.participants.some((item) => item.sessionId === 's1'), true);
  assert.equal(h.tabReservations.owner(7), undefined);
  assert.equal(h.tabReservations.owner(17), 's1');
  assert.equal(h.tabControl.status(7), null);
  const control = h.tabControl.status(17);
  assert.equal(control.mode, 'exclusive');
  assert.equal(control.primary, 's1');
  assert.equal(control.holder, 's1');
  // 队列键迁移（sessionQueue/tabQueue 同一对象时只调一次或去重）。
  assert.ok(h.calls.queueMoves.length >= 1);
  assert.deepEqual(h.calls.queueMoves[0], ['tab:7', 'tab:17']);
  // 立即落盘 + 通知浮层对齐新 tab。
  assert.ok(h.calls.saved.length >= 1);
  assert.equal(h.calls.saved[h.calls.saved.length - 1].immediate, true);
  const takeover = h.calls.events.find((item) => item.type === 'takeover.state');
  assert.ok(takeover);
  assert.equal(takeover.payload.tabId, 17);
  assert.equal(takeover.payload.sessionId, 's1');
});

test('tab-replaced：共享会话（同一 tab 多 session）全部迁移，租约/控制权保留 holder 与参与者', () => {
  const h = makeHarness();
  const s1 = addSession(h.sessions, 's1');
  const s2 = addSession(h.sessions, 's2', { shared: true });
  s1.runLog.record({ method: 'click', tabId: 7, target: { ref: '@e1' } });
  s2.runLog.record({ method: 'fill', tabId: 7, target: { selector: '#q' } });
  h.intentLedger.begin('click', { ref: '@e1' }, { tabId: 7, sessionId: 's1' });
  h.sessionLeases.acquire(7, 's1', { reason: 'session-start' });
  h.sessionLeases.join(7, 's2', { reason: 'share-attach' });
  h.tabControl.attach(7, 's1', { mode: 'exclusive' });
  h.tabControl.attach(7, 's2');
  // 共享会话暂时持有控制权（holder 非 primary），迁移后应保留。
  h.tabControl.handoff(7, 's1', 's2');

  h.handler({ instanceId: 'i1' }, { event: 'tab-replaced', params: { removedTabId: 7, addedTabId: 17 } });

  assert.equal(s1.tabId, 17);
  assert.equal(s2.tabId, 17);
  assert.deepEqual(s1.runLog.snapshot().steps.map((step) => step.tabId), [17]);
  assert.deepEqual(s2.runLog.snapshot().steps.map((step) => step.tabId), [17]);
  const lease = h.sessionLeases.status(17);
  assert.equal(lease.holder, 's1');
  assert.deepEqual(lease.participants.map((item) => item.sessionId).sort(), ['s1', 's2']);
  const control = h.tabControl.status(17);
  assert.equal(control.primary, 's1');
  assert.equal(control.holder, 's2');
  assert.deepEqual(control.sessions.slice().sort(), ['s1', 's2']);
});

test('tab-replaced：非 owner 实例 / 非法 id / 未知 tab / 重复事件均被忽略或幂等', () => {
  const h = makeHarness();
  addSession(h.sessions, 's1', { instanceId: 'i1', tabId: 7 });
  addSession(h.sessions, 's2', { instanceId: 'i2', tabId: 7 });
  const e1 = h.intentLedger.begin('click', { ref: '@e1' }, { tabId: 7, sessionId: 's1' });
  h.intentLedger.finish(e1, 'done');
  // 为验证 owner 过滤，构造一条 i2 会话的未知条目（同一数字 tabId，不同浏览器实例）。
  h.sessions.get('s1').tabId = 7;
  const e2 = h.intentLedger.begin('fill', { ref: '@e9', tabId: 7 }, { tabId: 7, sessionId: 's2' });
  h.intentLedger.finish(e2, 'done');
  e1.state = 'unknown';
  e2.state = 'unknown';

  // 非 owner：i2 连接不能迁移 i1 的会话，也不能带走 i1 的账本条目。
  h.handler({ instanceId: 'i2' }, { event: 'tab-replaced', params: { removedTabId: 7, addedTabId: 17 } });
  assert.equal(h.sessions.get('s1').tabId, 7, 'i1 的会话不应被 i2 的事件迁移');
  assert.equal(h.sessions.get('s2').tabId, 17, 'i2 自己的会话应迁移');
  const entryS1 = h.intentLedger.entries.find((item) => item.id === e1.id);
  const entryS2 = h.intentLedger.entries.find((item) => item.id === e2.id);
  assert.equal(entryS1.tabId, 7, 'i1 的账本条目不应被 i2 的事件迁移');
  assert.equal(entryS2.tabId, 17);

  // 非法 id / 未知 tab：全部忽略，不再 saveSessions。
  const savedBefore = h.calls.saved.length;
  for (const params of [
    { removedTabId: 0, addedTabId: 17 },
    { removedTabId: -1, addedTabId: 17 },
    { removedTabId: 17, addedTabId: 17 },
    { removedTabId: 'x', addedTabId: 17 },
    { removedTabId: 99, addedTabId: 199 },
    { removedTabId: 17, addedTabId: 0 },
  ]) {
    h.handler({ instanceId: 'i1' }, { event: 'tab-replaced', params });
  }
  assert.equal(h.calls.saved.length, savedBefore);
  assert.equal(h.sessions.get('s2').tabId, 17, '非法事件不应改变会话');

  // 重复事件：原 removed 已无匹配会话 → 幂等忽略。
  const savedAfterFirst = h.calls.saved.length;
  h.handler({ instanceId: 'i2' }, { event: 'tab-replaced', params: { removedTabId: 7, addedTabId: 17 } });
  assert.equal(h.calls.saved.length, savedAfterFirst);
  assert.equal(h.sessions.get('s2').tabId, 17);
});

test('tab-removed：owner 校验、共享会话逐个清理并释放租约/预占/控制权/队列，重复事件幂等', () => {
  const h = makeHarness();
  addSession(h.sessions, 's1', { instanceId: 'i1', tabId: 7 });
  addSession(h.sessions, 's2', { instanceId: 'i1', tabId: 7, shared: true });
  addSession(h.sessions, 's3', { instanceId: 'i2', tabId: 7 });
  addSession(h.sessions, 's4', { instanceId: 'i1', tabId: 8 });
  h.sessionLeases.acquire(7, 's1', { reason: 'session-start' });
  h.sessionLeases.join(7, 's2', { reason: 'share-attach' });
  h.tabReservations.reserve(7, 's1');
  h.tabControl.attach(7, 's1');
  h.tabControl.attach(7, 's2');

  // 非 owner（i2）事件只清 i2 自己的 s3；i1 的共享会话不受影响。
  h.handler({ instanceId: 'i2' }, { event: 'tab-closed', params: { tabId: 7 } });
  assert.equal(h.sessions.has('s3'), false);
  assert.equal(h.sessions.has('s1'), true);
  assert.equal(h.sessions.has('s2'), true);
  assert.equal(h.calls.aliasesCleared.includes('s1'), false);

  // owner 关闭：s1/s2 都清理，s4（另一个 tab）保留。
  h.calls.saved.length = 0;
  h.calls.aliasesCleared.length = 0;
  h.calls.transfers.length = 0;
  h.calls.finished.length = 0;
  h.calls.dropped.length = 0;
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: 7, windowId: 111, isWindowClosing: false } });
  assert.equal(h.sessions.has('s1'), false);
  assert.equal(h.sessions.has('s2'), false);
  assert.equal(h.sessions.has('s4'), true);
  assert.deepEqual(h.calls.aliasesCleared.sort(), ['s1', 's2']);
  assert.deepEqual(h.calls.transfers.sort(), ['s1', 's2']);
  assert.deepEqual(h.calls.finished.sort(), ['s1', 's2']);
  assert.ok(h.calls.dropped.includes('session:s1'));
  assert.ok(h.calls.dropped.includes('session:s2'));
  assert.ok(h.calls.dropped.includes('tab:tab:7'));
  assert.equal(h.sessionLeases.status(7), null);
  assert.equal(h.tabReservations.owner(7), undefined);
  assert.equal(h.tabControl.status(7), null);
  assert.equal(h.calls.saved.length, 1);

  // 重复事件幂等：无匹配会话 → 不再 saveSessions。
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: 7 } });
  assert.equal(h.calls.saved.length, 1);

  // 非法 tabId 忽略；isWindowClosing=true 仍逐个清理（本 daemon 没有独立 window-closed 事件）。
  addSession(h.sessions, 's5', { instanceId: 'i1', tabId: 9 });
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: 0 } });
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: -3 } });
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: 'bad' } });
  assert.equal(h.sessions.has('s5'), true);
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: 9, windowId: 111, isWindowClosing: true } });
  assert.equal(h.sessions.has('s5'), false);
  assert.ok(h.calls.logs.some((line) => line.includes('isWindowClosing=true')));
});

test('tab-closed / session.tab_closed 事件名与 tab-removed 等价（向后兼容）', () => {
  const h = makeHarness();
  addSession(h.sessions, 's1', { instanceId: 'i1', tabId: 7 });
  h.handler({ instanceId: 'i1' }, { event: 'session.tab_closed', params: { tabId: 7 } });
  assert.equal(h.sessions.has('s1'), false);
  addSession(h.sessions, 's2', { instanceId: 'i1', tabId: 8 });
  h.handler({ instanceId: 'i1' }, { event: 'tab-removed', params: { tabId: 8 } });
  assert.equal(h.sessions.has('s2'), false);
});
