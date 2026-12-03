// tests/browser/browser-suite-split.test.mjs —— R4 守护：真实浏览器用例只住在 tests/browser，
// tests/unit 保持纯 Node；CI 用独立 browser job 串行跑本目录。
// 本文件只做静态断言，不启动浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

// R4 从 tests/unit 迁出的真实浏览器用例（runHeadlessPage / runOverlayDomTests / runDomLayer 真启动）。
const BROWSER_TESTS = [
  'a11y-dialog',
  'a11y-overlay',
  'cooperation-controller-dom',
  'cooperation-dom',
  'cooperation-suppression',
  'eval-dom',
  'fill-fastpath',
  'fill-steps',
  'longshot-browser',
  'longshot-recovery-browser',
  'overlay-a11y-w5e',
  'overlay-dom',
  'rtl-layout',
  'trace-viewer-runtime-browser',
  'video-recovery-browser',
  'vom-parity-dom',
  'vom-relations-dom',
];

test('tests/browser 收齐真实浏览器用例，tests/unit 不再保留同名文件', () => {
  for (const name of BROWSER_TESTS) {
    assert.ok(
      fs.existsSync(path.join(ROOT, 'tests/browser', name + '.test.mjs')),
      '缺 tests/browser/' + name + '.test.mjs',
    );
    assert.equal(
      fs.existsSync(path.join(ROOT, 'tests/unit', name + '.test.mjs')),
      false,
      'tests/unit 仍保留 ' + name + '.test.mjs（应已迁入 tests/browser）',
    );
  }
});

test('tests/unit 里不再有真启动浏览器的用例（纯 Node）', () => {
  const dir = path.join(ROOT, 'tests/unit');
  const offenders = [];
  for (const file of fs.readdirSync(dir)) {
    if (!file.endsWith('.test.mjs')) continue;
    const source = fs.readFileSync(path.join(dir, file), 'utf8');
    if (/overlay-dom-harness\.mjs|runHeadlessPage\s*\(|runOverlayDomTests\s*\(|findBrowser\s*\(/.test(source)) {
      offenders.push(file);
    }
  }
  assert.deepEqual(offenders, [], 'tests/unit 仍有真实浏览器依赖：' + offenders.join(', '));
});

test('每个浏览器用例引用的 tests/browser 夹具页面都存在', () => {
  for (const name of BROWSER_TESTS) {
    const source = read('tests/browser/' + name + '.test.mjs');
    for (const match of source.matchAll(/tests\/browser\/([\w.-]+\.html)/g)) {
      assert.ok(
        fs.existsSync(path.join(ROOT, 'tests/browser', match[1])),
        name + '.test.mjs 引用的夹具不存在：tests/browser/' + match[1],
      );
    }
  }
});

test('package.json 的 test:unit 与 test:browser 作用域分离', () => {
  const pkg = JSON.parse(read('package.json'));
  const unit = pkg.scripts['test:unit'];
  const browser = pkg.scripts['test:browser'];
  assert.match(unit, /tests\/unit\/\*\.test\.mjs/);
  assert.doesNotMatch(unit, /tests\/browser/);
  assert.match(browser, /node --test --test-concurrency=1 tests\/browser\/\*\.test\.mjs/);
  assert.doesNotMatch(browser, /tests\/unit/);
  // test 链的既有语义不变：仍不含单测/浏览器套件。
  assert.doesNotMatch(pkg.scripts.test, /test:unit|test:browser/);
});

test('ci.yml 用独立 browser job 跑 tests/browser，unit job 仍只跑 tests/unit', () => {
  const ci = read('.github/workflows/ci.yml');
  assert.match(ci, /^\s{2}browser:\s*$/m, 'ci.yml 缺 browser job');
  assert.match(ci, /runs-on: windows-latest/);
  assert.match(ci, /node-version: '24'/);
  assert.match(ci, /npm run test:browser/);
  assert.match(ci, /node --test --test-concurrency=1 tests\/unit\/\*\.test\.mjs/);
  // 无浏览器时明确失败，不允许整目录静默 skip 后变绿。
  assert.match(ci, /Detect headless browser/);
  assert.match(ci, /if \(!browser\) process\.exit\(1\)/);
  // 单元 job 也跑一次拆分守护（纯 Node），防止浏览器用例回流 tests/unit。
  assert.match(ci, /Browser suite split guard \(pure Node\)/);
});

test('real-browser-e2e.yml 保留真实 Edge/Chrome E2E', () => {
  const e2e = read('.github/workflows/real-browser-e2e.yml');
  assert.match(e2e, /^\s{2}edge:\s*$/m);
  assert.match(e2e, /^\s{2}chrome:\s*$/m);
  assert.match(e2e, /tools\/eval-from-e2e\.mjs/);
});
