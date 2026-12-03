// 借用确认浮层的 timedOut 语义（跨标签页 Toast / 目标标签页模态）：
// - 倒计时到 0 必须走 finish(false, true)，手动拒绝/允许固定 timedOut=false；
// - finish 以严格布尔把 timedOut 回传给 SW（bb.borrow.decision）；
// - SW 侧把“超时决定”结算成 E_BORROW_TIMEOUT。
// 纯 Node：源码守护 + human-decisions/borrow-confirm 纯函数，不启动浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolveHumanDecision, waitHumanDecision } from '../../extension/src/human-decisions.js';

const overlay = readFileSync(new URL('../../extension/src/overlay-ui.js', import.meta.url), 'utf8');
const tabsBorrow = readFileSync(new URL('../../extension/src/tabs-borrow.js', import.meta.url), 'utf8');
const bridge = readFileSync(new URL('../../extension/src/bridge.js', import.meta.url), 'utf8');
const borrowConfirm = readFileSync(new URL('../../extension/src/lib/borrow-confirm.js', import.meta.url), 'utf8');

const bannerBlock = overlay.slice(overlay.indexOf('export function borrowBanner'), overlay.indexOf('export function borrowToast'));
const toastBlock = overlay.slice(overlay.indexOf('export function borrowToast'), overlay.indexOf('export function helpOverlayFunc'));
const SURFACES = [['borrowBanner', bannerBlock, 2], ['borrowToast', toastBlock, 3]];

// borrow-confirm.js 的依赖链在模块加载时会摸 chrome；给一份最小桩，避免真的连扩展。
const noopListener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
globalThis.chrome = {
  runtime: { getManifest: () => ({ version: '0.3.0' }), onMessage: noopListener(), onConnect: noopListener(), onInstalled: noopListener(), onStartup: noopListener(), sendMessage: async () => ({}), getURL: (path) => 'chrome-extension://stub/' + path, lastError: null },
  storage: { local: { get: async () => ({}), set: async () => {}, remove: async () => {} }, session: { get: async () => ({}), set: async () => {}, remove: async () => {} }, onChanged: noopListener() },
  alarms: { create: async () => {}, onAlarm: noopListener() },
  tabs: { onRemoved: noopListener(), onUpdated: noopListener(), onCreated: noopListener(), onActivated: noopListener(), query: async () => [], get: async (tabId) => ({ id: tabId }), sendMessage: async () => ({ ok: true }) },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1 }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
  debugger: { onEvent: noopListener(), onDetach: noopListener(), attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: { executeScript: async () => [] },
  downloads: { onCreated: noopListener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { BORROW_STATUS, createBorrowGate } = await import('../../extension/src/lib/borrow-confirm.js');

test('倒计时归零是唯一 timedOut=true 的出口：模态与 Toast 都调 finish(false, true)', () => {
  for (const [name, block, manualDenyCalls] of SURFACES) {
    assert.match(block, /const finish = \(ok, timedOut\) => \{/, name + ' 缺少 finish(ok, timedOut)');
    // 计时器每秒 left-1；到 0 立即 finish(false, true)，不再 paint 倒计时。
    assert.match(block, /left -= 1;[\s\S]{0,200}?if \(left <= 0\) \{[\s\S]{0,200}?finish\(false, true\);/, name + ' 倒计时路径没有回传 timedOut=true');
    assert.equal((block.match(/finish\(false, true\)/g) || []).length, 1, name + ' 只允许倒计时路径标记超时');
    assert.equal((block.match(/finish\(true, false\)/g) || []).length, 1, name + ' 允许必须 timedOut=false');
    assert.equal((block.match(/finish\(false, false\)/g) || []).length, manualDenyCalls, name + ' 手动拒绝/关闭必须 timedOut=false');
    assert.doesNotMatch(block, /finish\(true, true\)/, name + ' 不允许出现 allow 且超时的组合');
    // 结算只发一次（倒计时与点击竞争）。
    assert.match(block, /if \(settled\) return;/, name + ' 缺少 settled 幂等闸门');
  }
});

test('finish 把 timedOut 以严格布尔回传 bb.borrow.decision（每个浮层一处）', () => {
  const decisionSend = /chrome\.runtime\.sendMessage\(\{ type: 'bb\.borrow\.decision', requestId, allow: ok, timedOut: timedOut === true \}\)/g;
  assert.equal((overlay.match(decisionSend) || []).length, 2, '模态与 Toast 应各有一处 bb.borrow.decision 回传');
  for (const [name, block] of SURFACES) {
    const sends = block.match(/chrome\.runtime\.sendMessage\(\{ type: 'bb\.borrow\.decision'[^}]*\}\)/g) || [];
    assert.equal(sends.length, 1, name + ' 应在 finish 内发送唯一一次决策');
    assert.match(sends[0], /timedOut: timedOut === true/, name + ' 必须严格布尔化 timedOut');
  }
});

test('SW 收到决策消息后原样交给等待器；等待器超时给出 decision=timeout', async () => {
  const start = bridge.indexOf("if (type === 'bb.borrow.decision')");
  const end = bridge.indexOf("if (type === 'bb.record.finish')");
  assert.ok(start >= 0 && end > start, 'bridge.js 缺少 bb.borrow.decision 分支');
  const branch = bridge.slice(start, end);
  assert.match(branch, /resolveHumanDecision\(message\)/, '决策消息必须原样交给等待器（含 timedOut 字段）');
  assert.match(branch, /clearActionNotification\('borrow'/, '决策到达后应清掉借用系统通知');

  const answer = await waitHumanDecision('req-timeout-unit', 5, () => ({ decision: 'timeout' }));
  assert.deepEqual(answer, { decision: 'timeout' });
  const gate = createBorrowGate({ now: () => 1000 });
  gate.request(77, { requestId: 'req-timeout-unit', timeoutMs: 60000 });
  const decided = gate.resolve('req-timeout-unit', answer);
  assert.equal(decided.allowed, false);
  assert.equal(decided.status, BORROW_STATUS.TIMEOUT);
  assert.equal(decided.code, 'E_BORROW_TIMEOUT');
});

test('用户手动允许经等待器回到闸门：confirm 后动作放行（timedOut=false 不误判超时）', async () => {
  const pending = waitHumanDecision('req-allow-unit', 1000, () => ({ decision: 'timeout' }));
  assert.equal(resolveHumanDecision({ requestId: 'req-allow-unit', allow: true, timedOut: false }), true);
  const answer = await pending;
  assert.equal(answer.timedOut, false);
  const gate = createBorrowGate({ now: () => 1000 });
  gate.request(78, { requestId: 'req-allow-unit', timeoutMs: 60000 });
  const decided = gate.resolve('req-allow-unit', answer);
  assert.equal(decided.allowed, true);
  assert.equal(decided.status, BORROW_STATUS.CONFIRMED);
  assert.equal(decided.code, undefined);
});

test('tabs-borrow 把闸门 timeout 结算为 E_BORROW_TIMEOUT（60s 预算 + 拦截证据）', () => {
  assert.match(tabsBorrow, /const BORROW_TIMEOUT_MS = 60000;/, '借用确认预算应为 60s');
  assert.match(tabsBorrow, /waitHumanDecision\(requestId, BORROW_TIMEOUT_MS, \(\) => \(\{ decision: 'timeout' \}\)\)/, '等待器超时必须显式给出 decision=timeout');
  assert.match(tabsBorrow, /const timedOut = decided\.status === 'timeout';/);
  assert.match(tabsBorrow, /timedOut \? 'E_BORROW_TIMEOUT' : 'E_BORROW_DENIED'/, '超时与拒绝必须区分错误码');
  assert.match(tabsBorrow, /借用确认 ' \+ BORROW_TIMEOUT_MS \+ 'ms 内没有响应'/);
});

// R8 修复后：overlay 的 timedOut=true 由闸门消费，和 60s 等待器的 decision=timeout 走同一语义（TIMEOUT）。
test('overlay 的 timedOut 标记被闸门消费：{allow:false,timedOut:true} 结算为 TIMEOUT', () => {
  assert.match(borrowConfirm, /answerInput\.timedOut === true/, 'borrow-confirm.js 必须消费 timedOut');
  const gate = createBorrowGate({ now: () => 1000 });
  gate.request(79, { requestId: 'req-flag-unit', timeoutMs: 60000 });
  const decided = gate.resolve('req-flag-unit', { allow: false, timedOut: true });
  assert.equal(decided.allowed, false);
  assert.equal(decided.status, BORROW_STATUS.TIMEOUT);

  // 手动拒绝（timedOut=false）仍然是 DENIED，不能误判成超时。
  gate.request(80, { requestId: 'req-deny-unit', timeoutMs: 60000 });
  const denied = gate.resolve('req-deny-unit', { allow: false, timedOut: false });
  assert.equal(denied.status, BORROW_STATUS.DENIED);
});
