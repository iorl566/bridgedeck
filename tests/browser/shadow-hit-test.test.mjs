// F22（BSK 0.7.1 #22）真实 headless 夹具：web-component 控件（shadow / slotted）不被误判遮挡，
// 真实覆盖层仍 blocked；VOM 影子树内层 button 的 ref 可 hit-test/actionable/hover/click。
// 依赖已构建的 extension/injected/page-lib.js（先运行 npm run build:page-lib）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：shadow/slotted 控件命中归属目标而非 blocked，真实遮挡仍 blocked', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/shadow-hit-test.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^SHADOW_HIT_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^SHADOW_HIT_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 68, '场景数量变了（期望 68 项全部通过）：' + result.title);
});
