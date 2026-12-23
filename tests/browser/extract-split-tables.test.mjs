// 真实 headless DOM 夹具：extract 双表合并（表头表+表体表 / 分组表头 / 每行 gutter）。
// 依赖本机 Edge/Chrome 与已构建的 extension/injected/page-lib.js；找不到浏览器时跳过。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('extract 双表合并：discover/target/selector/ref 全路径（拆分表头表/分组表头/每行 gutter）', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/extract-split-tables.html', { timeoutMs: 20000 });
  assert.match(
    result.title,
    /^EXTRACT_SPLIT_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + String(result.stderr).slice(0, 400) : ''),
  );
  const count = Number(result.title.split(':')[1]);
  assert.ok(count >= 40, '断言数过少：' + count);
});
