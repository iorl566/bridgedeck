// B#17 / B#20 真实 DOM 夹具：加载 extension/injected/page-lib.js（需先构建 page-lib），
// 在真实 Chromium 里验证 fill-focus 编辑宿主/空态/hasFocus、fill-select-contents、
// fill-clear-editor（execCommand delete）、fill-clear-native 与合成 fill 的 execCommand 路径。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：富文本替换/空值删除/空编辑器先判空/编辑宿主校验/合成 fill 走 execCommand', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/rich-fill-dom.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^RICH_FILL_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^RICH_FILL_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 31, '场景数量变了（期望 31 项全部通过）：' + result.title);
});
