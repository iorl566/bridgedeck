// 真实 headless 夹具：VOM token 折叠（option 折叠 / 单控件 listitem 折叠 / 空被动容器剪枝）。
// 依赖已构建的 extension/injected/page-lib.js（先运行 npm run build:page-lib）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：VOM 折叠选项/listitem 包装/空容器，保留控件 ref 与信息标记', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/vom-token-fold.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^VOM_FOLD_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + result.stderr.slice(0, 400) : ''),
  );
  const count = Number(/^VOM_FOLD_OK:(\d+)$/.exec(result.title)[1]);
  assert.equal(count, 19, '场景数量变了（期望 19 项全部通过）：' + result.title);
});
