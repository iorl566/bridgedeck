// tests/unit/intent-ledger-fail-closed.test.mjs —— Intent WAL 预写失败 fail-closed（C#12 / BSK 0.7）。
//
// BSK 0.7 对齐点：变更动作派发前必须先把 begin 帧落盘；写失败时拒绝派发、回滚内存条目，
// 返回 E_LEDGER_WAL_IO + { reason: 'intent_wal_write_failed', effect_state: 'none', dispatched: false }，
// 不写 finish、不污染 UNKNOWN；而 finish 阶段写失败仍只留 degraded 证据、不抛错（已派发的动作不能回滚成假象）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  IntentLedger,
  createFileLedgerStorage,
  createMemoryLedgerStorage,
  hasNoEffect,
  isUnknownOutcome,
} from '../../lib/intent-ledger.mjs';

function tempHome(prefix = 'bb-wal-fail-closed-') {
  return fs.mkdtempSync(path.join(os.tmpdir(), prefix));
}

test('内存存储：begin 写失败 fail-closed、回滚条目、恢复可写后重试成功', () => {
  const storage = createMemoryLedgerStorage({ failAppendAfter: 0 });
  const ledger = new IntentLedger({ storage });
  let caught = null;
  try {
    ledger.begin('click', { ref: '@e1', selector: '#go' }, { tabId: 13, sessionId: 's13' });
  } catch (error) {
    caught = error;
  }
  assert.ok(caught, 'WAL 写失败必须抛错而不是返回 entry');
  assert.equal(caught.code, 'E_LEDGER_WAL_IO');
  assert.equal(caught.data.reason, 'intent_wal_write_failed');
  assert.equal(caught.data.effect_state, 'none');
  assert.equal(caught.data.dispatched, false);
  assert.equal(caught.data.method, 'click');
  assert.equal(caught.data.tabId, 13);
  assert.equal(caught.data.sessionId, 's13');
  assert.equal(caught.data.walError.code, 'E_LEDGER_WAL_IO');
  assert.equal(caught.effectState, 'none');
  assert.equal(caught.dispatched, false);
  // 错误不携带参数值（仍走脱敏摘要）。
  assert.equal(JSON.stringify(caught.data).includes('#go'), false);
  assert.equal(hasNoEffect(caught), true, 'WAL 写失败属于确定未派发');
  assert.equal(isUnknownOutcome(caught), false, '不能把未派发的动作误判为 UNKNOWN');

  // 回滚：entries 为空、status().pending 为空、checkReplay 放行、不写 finish/UNKNOWN。
  assert.equal(ledger.entries.length, 0);
  assert.equal(ledger.status().pending.length, 0);
  assert.equal(ledger.checkReplay('click', { tabId: 13 }).ok, true);
  assert.equal(ledger.durability.degraded, true);
  assert.equal(ledger.durability.lastError.code, 'E_LEDGER_WAL_IO');
  assert.equal(storage.readWalRaw(), '', '失败帧不应残留半条记录');

  // 存储恢复后同一账本重试：begin 成功并正常结算。
  storage.setFailAppendAfter(Infinity);
  const entry = ledger.begin('click', { ref: '@e1' }, { tabId: 13, sessionId: 's13' });
  assert.ok(entry && entry.id);
  assert.equal(entry.state, 'active');
  assert.equal(ledger.entries.length, 1);
  ledger.finish(entry, 'done');
  assert.equal(ledger.entries[0].state, 'done');
  ledger.flush();
});

test('文件存储：ledger.wal 不可写（被目录占位）时 begin fail-closed，移除后可恢复', () => {
  const dir = tempHome();
  try {
    const ledger = new IntentLedger({ dir, staleMs: 60_000 });
    const walPath = ledger.wal;
    fs.rmSync(walPath, { force: true });
    fs.mkdirSync(walPath, { recursive: true });
    let caught = null;
    try {
      ledger.begin('fill', { ref: '@e2', value: 'secret' }, { tabId: 21, sessionId: 's21' });
    } catch (error) {
      caught = error;
    }
    assert.ok(caught);
    assert.equal(caught.code, 'E_LEDGER_WAL_IO');
    assert.equal(caught.data.reason, 'intent_wal_write_failed');
    assert.equal(caught.data.dispatched, false);
    assert.equal(caught.data.effect_state, 'none');
    assert.equal(ledger.entries.length, 0);
    assert.equal(ledger.status().pending.length, 0);
    assert.equal(ledger.checkReplay('fill', { tabId: 21 }).ok, true);
    assert.equal(ledger.durability.degraded, true);

    // 只读/非变异方法不写 WAL，不受影响。
    assert.equal(ledger.begin('observe', {}, { tabId: 21 }), null);

    // 恢复 WAL 路径后可正常预写。
    fs.rmdirSync(walPath);
    const entry = ledger.begin('fill', { ref: '@e2' }, { tabId: 21, sessionId: 's21' });
    assert.ok(entry && entry.id);
    assert.equal(fs.existsSync(walPath), true);
    const walText = fs.readFileSync(walPath, 'utf8');
    assert.match(walText, /"kind":"begin"/);
    assert.equal(walText.includes('secret'), false, 'WAL 不保存参数值');
    ledger.finish(entry, 'done');
    const stats = ledger.checkpoint();
    assert.equal(stats.entries.total, 1);
    assert.equal(stats.entries.active, 0);
    const snapshot = JSON.parse(fs.readFileSync(ledger.file, 'utf8'));
    assert.equal(snapshot.entries[0].state, 'done');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('finish 写失败仍不抛错：保留已完成内存态与 degraded 证据（已派发动作不回滚）', () => {
  const storage = createMemoryLedgerStorage({ failAppendAfter: 1 });
  const ledger = new IntentLedger({ storage });
  const entry = ledger.begin('click', { ref: '@e1' }, { tabId: 31, sessionId: 's31' });
  assert.ok(entry, 'begin 帧是第 1 次 append，应成功');
  ledger.finish(entry, 'done');
  assert.equal(entry.state, 'done');
  assert.equal(ledger.durability.degraded, true);
  assert.equal(ledger.durability.lastError.code, 'E_LEDGER_WAL_IO');
  assert.equal(ledger.checkReplay('click', { tabId: 31 }).ok, true);
  // 不应因为 finish 失败而变成 UNKNOWN/active。
  assert.equal(ledger.status().pending.length, 0);
});

test('已有的 UNKNOWN 冻结先于 WAL 预写生效：begin 抛 E_LEDGER_PENDING 且不新增条目', () => {
  const storage = createMemoryLedgerStorage();
  const ledger = new IntentLedger({ storage });
  const entry = ledger.begin('click', { ref: '@e1' }, { tabId: 41, sessionId: 's41' });
  ledger.finish(entry, 'unknown');
  const before = ledger.entries.length;
  let caught = null;
  try {
    ledger.begin('fill', { ref: '@e2' }, { tabId: 41, sessionId: 's41' });
  } catch (error) {
    caught = error;
  }
  assert.equal(caught && caught.code, 'E_LEDGER_PENDING');
  assert.equal(ledger.entries.length, before);
  assert.equal(ledger.durability.degraded, false);
});
