// 0.7 对齐（#20/#23）真实 DOM 夹具：contenteditable 编辑宿主 → textbox + @eN；
// 内部段落/格式词不再被当 button；contenteditable=false 内嵌控件保留 ref；invalidate 后重新采集。
// 依赖已构建的 extension/injected/page-lib.js（先运行 node tools/build-page-lib.mjs）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：contenteditable 编辑宿主为 textbox ref，内部段落不成 button，非编辑内嵌控件保留 ref', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/observe-contenteditable.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^OBS_CE_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^OBS_CE_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 9, '场景数变了（期待 9 项全部通过）：' + result.title);
});
