// tests/browser/record-autocomplete.test.mjs —— F21（BSK 0.7.1 Fixed #21）真实浏览器夹具。
// 真实加载 content/record-capture.js，用真实 DOM 事件覆盖 autocomplete/combobox 选值场景。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 Chromium：录制 autocomplete/combobox 选值（click/mousedown/Enter/Tab/chip）', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/record-autocomplete.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^RECORD_AUTOCOMPLETE_OK:(\d+)$/,
    result.title + (result.stderr ? ' | ' + String(result.stderr).slice(0, 400) : ''),
  );
  const count = Number(/^RECORD_AUTOCOMPLETE_OK:(\d+)$/.exec(result.title)[1]);
  // 13 个场景 + 密码场景：每场景至少断言 步骤 + trace（额外断言见夹具）。
  assert.ok(count >= 26, '断言数过少：' + count);
});
