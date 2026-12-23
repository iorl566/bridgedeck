// F17（BSK 0.7.1 Fixed #17）真实 DOM 夹具：页面点“显示密码”切到 type=text 后，
// observe nodes.value / read / extract 仍输出 ********；name/id 启发式与敏感 autocomplete 命中，
// passport/bypass/email 不误伤。依赖已构建的 extension/injected/page-lib.js（先运行 node tools/build-page-lib.mjs）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { findBrowser, runHeadlessPage } from '../../tools/lib/overlay-dom-harness.mjs';

const browser = findBrowser();

test('真实 headless DOM：显示密码后 observe/read/extract 仍脱敏，passport/bypass/email 不误伤', { skip: !browser }, async () => {
  const result = await runHeadlessPage('tests/browser/vom-password-privacy.html', { timeoutMs: 30000 });
  assert.match(
    result.title,
    /^VOM_PW_OK:\d+$/,
    result.title + (result.stderr ? ' | ' + String(result.stderr).slice(0, 400) : ''),
  );
  const count = Number(/^VOM_PW_OK:(\d+)$/.exec(result.title)[1]);
  assert.ok(count >= 35, '断言数过少：' + count);
});
