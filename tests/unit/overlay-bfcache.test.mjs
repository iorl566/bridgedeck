// tests/unit/overlay-bfcache.test.mjs —— BFCache 恢复（pageshow persisted）时的浮层对账。
//
// 覆盖：probe 为 false 的浮层收起、probe 为 true/抛错/无 probe 的浮层不动、
// 对账回包不复活已结束的浮层，以及 bootstrap/bridge/tabs-help/record-overlay 的接线源码守护。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');

const {
  clearOverlayProbe,
  closeOverlay,
  getOverlayState,
  openOverlay,
  reconcileOverlays,
  setOverlayProbe,
} = await import('../../extension/src/overlay-state.js');

function kindsOf(tabId) {
  return getOverlayState(tabId).overlays.map((item) => item.kind);
}

function readSource(relativePath) {
  return fs.readFileSync(path.join(ROOT, relativePath), 'utf8');
}

test('reconcileOverlays：只收起 probe 返回 false 的浮层，并返回 closed', () => {
  openOverlay(501, 'help', { priority: 50 });
  openOverlay(501, 'record', { priority: 5 });
  setOverlayProbe(501, 'help', () => false);
  setOverlayProbe(501, 'record', () => true);

  const result = reconcileOverlays(501);
  assert.deepEqual(result.closed, ['help'], '只收起 help');
  assert.deepEqual(kindsOf(501), ['record'], '仍活跃的 record 不能被误删');
  closeOverlay(501, 'record');
  clearOverlayProbe(501, 'help');
  clearOverlayProbe(501, 'record');
});

test('reconcileOverlays：probe 为 true、抛错、或没有 probe 的 kind 都不关', () => {
  openOverlay(502, 'help', { priority: 50 });
  openOverlay(502, 'record', { priority: 5 });
  openOverlay(502, 'takeover', { priority: 10 });
  openOverlay(502, 'borrow', { priority: 100 });
  setOverlayProbe(502, 'help', () => true);
  setOverlayProbe(502, 'record', () => { throw new Error('probe 失效'); });
  // takeover / borrow 不注册 probe：对账必须保持原样（别人的浮层不归我们管）。

  const result = reconcileOverlays(502);
  assert.deepEqual(result.closed, []);
  assert.deepEqual(kindsOf(502).sort(), ['borrow', 'help', 'record', 'takeover'].sort());
  for (const kind of ['help', 'record', 'takeover', 'borrow']) closeOverlay(502, kind);
  clearOverlayProbe(502, 'help');
  clearOverlayProbe(502, 'record');
});

test('clearOverlayProbe：注销后不再参与对账', () => {
  openOverlay(503, 'help', { priority: 50 });
  setOverlayProbe(503, 'help', () => false);
  assert.equal(clearOverlayProbe(503, 'help'), true);
  assert.deepEqual(reconcileOverlays(503).closed, []);
  assert.equal(kindsOf(503).includes('help'), true);
  closeOverlay(503, 'help');
});

test('迟到的对账回包不能复活已结束的浮层：重复对账保持空、不回开', () => {
  openOverlay(504, 'help', { priority: 50 });
  setOverlayProbe(504, 'help', () => false);

  const first = reconcileOverlays(504);
  assert.deepEqual(first.closed, ['help']);
  // 第二次（迟到的回包）只能看到空结果，不能把浮层重新登记回来。
  const late = reconcileOverlays(504);
  assert.deepEqual(late.closed, []);
  assert.deepEqual(kindsOf(504), []);
  clearOverlayProbe(504, 'help');
});

test('对账是 per-tab 的：只处理该标签页的浮层', () => {
  openOverlay(505, 'help', { priority: 50 });
  openOverlay(506, 'help', { priority: 50 });
  setOverlayProbe(505, 'help', () => false);
  setOverlayProbe(506, 'help', () => true);

  assert.deepEqual(reconcileOverlays(505).closed, ['help']);
  assert.deepEqual(kindsOf(506), ['help'], '其它标签页的浮层不受影响');
  closeOverlay(506, 'help');
  clearOverlayProbe(505, 'help');
  clearOverlayProbe(506, 'help');
});

test('源码守护：bootstrap 只在 pageshow persisted 时上报，且零依赖、无定时器', () => {
  const source = readSource('extension/content/bootstrap.js');
  assert.match(source, /addEventListener\('pageshow'/, 'bootstrap 需要 pageshow 监听');
  assert.match(source, /event\.persisted/, 'bootstrap 必须限定 persisted');
  assert.match(source, /bb\.overlay\.pageshow/, 'bootstrap 上报 bb.overlay.pageshow');
  assert.doesNotMatch(source, /setInterval|setTimeout|requestAnimationFrame/, 'bootstrap 不能引入定时器/轮询');
  assert.doesNotMatch(source, /^\s*import\s/m, 'bootstrap 必须零依赖');
});

test('源码守护：bridge 处理 bb.overlay.pageshow 并调用 reconcileOverlays', () => {
  const source = readSource('extension/src/bridge.js');
  assert.match(source, /'bb\.overlay\.pageshow'/, 'bridge 消息路由缺少 bb.overlay.pageshow');
  assert.match(source, /reconcileOverlays\(tabId\)/, 'bridge 需要调用 reconcileOverlays');
  for (const hostId of ['__bb_help_host', '__bb_help_highlight', '__bb_record_host', '__bb_borrow_modal', '__bb_takeover_host']) {
    assert.match(source, new RegExp(hostId), 'bridge 需要按 kind 清掉 ' + hostId);
  }
});

test('源码守护：help / record 浮层注册并清理 probe', () => {
  const help = readSource('extension/src/tabs-help.js');
  assert.match(help, /setOverlayProbe\(tabId, 'help'/, 'tabs-help 需要注册 help probe');
  assert.match(help, /clearOverlayProbe\(tabId, 'help'/, 'tabs-help 需要清理 help probe');
  assert.match(help, /settled/, 'tabs-help 用 settled 标志判定请求是否已结束');

  const record = readSource('extension/src/record-overlay.js');
  assert.match(record, /setOverlayProbe\(id, 'record'/, 'record-overlay 需要注册 record probe');
  assert.match(record, /clearOverlayProbe\(id, 'record'/, 'record-overlay 需要清理 record probe');
});
