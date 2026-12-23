// F14（BSK 0.7.1 Fixed #14）真实 DOM 夹具：VOM 展示名/正文剥离 PUA 图标字体字形、
// icon-only 控件回落 title/alt 并保持可操作、纯图标文本行丢弃、value/placeholder 原始数据不修改。
// 依赖已构建的 extension/injected/page-lib.js（先运行 node tools/build-page-lib.mjs）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：VOM 剥离 PUA 图标字形、图标控件命名与可操作性、原始表单数据保留', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/vom-icon-glyph.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^VOM_ICON_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + String(result.stderr).slice(0, 400) : ''),
  );
  const count = Number(/^VOM_ICON_OK:(\d+)$/.exec(result.title)[1]);
  assert.ok(count >= 25, '断言数过少：' + count);
});
