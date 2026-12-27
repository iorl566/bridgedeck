// Real headless DOM: VOM noise rules for the 0.7.x line (empty alert/status, search
// container names, derived container names, icon-only control naming).
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：VOM 空告警/search 容器/派生名降噪', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/vom-noise-071.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^VOM_NOISE_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^VOM_NOISE_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 13, '场景数量变了（期望 13 项全部通过）：' + result.title);
});
