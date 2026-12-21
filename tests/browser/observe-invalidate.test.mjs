// A#8 页面库侧真实 DOM 夹具：unchanged 快路（不回文本）→ invalidate-observation / hover 成功后必须重采全文。
// 依赖已构建的 extension/injected/page-lib.js（先运行 npm run build:page-lib）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：observe 二次 unchanged、invalidate-observation 与 hover 后重采全文', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/observe-invalidate.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^OBS_INVALIDATE_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^OBS_INVALIDATE_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 12, '场景数量变了（期望 12 项全部通过）：' + result.title);
});
