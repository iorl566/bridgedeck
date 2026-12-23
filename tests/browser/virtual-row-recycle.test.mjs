// F23（BSK 0.7.1 #23）真实 headless 夹具：池化虚拟列表滚动回收后，同一 ref 的
// click/fill/select 在改页面之前被拒绝（E_TARGET_MISMATCH / virtual_row_recycled），
// row-anchor 探针读到新行身份；同记录仅布局漂移时身份字段不变；重新 observe 后恢复。
// 依赖已构建的 extension/injected/page-lib.js（先运行 npm run build:page-lib）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：虚拟列表行回收后 click/fill/select 拒绝且不改页面，重新 observe 后恢复', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/virtual-row-recycle.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^ROW_RECYCLE_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^ROW_RECYCLE_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 31, '场景数量变了（期望 31 项全部通过）：' + result.title);
});
