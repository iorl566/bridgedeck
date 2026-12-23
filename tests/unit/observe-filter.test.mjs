// tests/unit/observe-filter.test.mjs —— 0.7.1 #1/#2：observe --find/--context-lines/--start-line/--line-count 纯函数。
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  collectFindNeedles,
  filterObservation,
  OBSERVE_FIND_DEFAULT_CONTEXT,
  OBSERVE_FIND_MAX_CONTEXT,
} from '../../cli/lib/observe-filter.mjs';

const TEXT = [
  '- document "App"',
  '  - navigation "Menu"',
  '    - link "Home" [@e1]',
  '    - link "Docs" [@e2]',
  '  - main',
  '    - textbox "Search" [@e3]',
  '    - heading "Welcome"',
  '    - paragraph: hello world',
  '    - button "Sign in" [@e4]',
].join('\n');

test('collectFindNeedles：支持 string/数组、去空、去重、保序', () => {
  assert.deepEqual(collectFindNeedles('  Docs '), ['Docs']);
  assert.deepEqual(collectFindNeedles(['Docs', 'docs', '', 'Sign in', 'Docs']), ['Docs', 'Sign in']);
  assert.deepEqual(collectFindNeedles(undefined), []);
});

test('--find 大小写不敏感、带上下文与祖先链，行号为完整观察行号', () => {
  const r = filterObservation(TEXT, { find: ['docs'], contextLines: 1 });
  assert.equal(r.search.totalMatches, 1);
  assert.deepEqual(r.matchedLines, [4]);
  assert.deepEqual(r.lines.map((item) => item.line), [1, 2, 3, 4, 5]);
  assert.match(r.text, /link "Docs"/);
  assert.match(r.text, /- document "App"/);
  assert.match(r.text, /- navigation "Menu"/);
  assert.equal(r.truncated, false);
  assert.equal(r.search.find[0], 'docs');
});

test('--find 多词命中求并集，默认上下文 4 行', () => {
  const r = filterObservation(TEXT, { find: ['Sign in', 'Welcome'] });
  assert.equal(r.search.totalMatches, 2);
  assert.deepEqual(r.matchedLines, [7, 9]);
  assert.equal(OBSERVE_FIND_DEFAULT_CONTEXT, 4);
  assert.match(r.text, /button "Sign in"/);
  assert.match(r.text, /heading "Welcome"/);
});

test('--start-line/--line-count 读行区间并夹紧边界', () => {
  const r = filterObservation(TEXT, { startLine: 2, lineCount: 3 });
  assert.deepEqual(r.lines.map((item) => item.line), [2, 3, 4]);
  assert.deepEqual(r.lineRange, { startLine: 2, endLine: 4, lineCount: 3, totalLines: 9 });
  assert.equal(r.search, null);
  const tail = filterObservation(TEXT, { startLine: 8, lineCount: 100 });
  assert.deepEqual(tail.lines.map((item) => item.line), [8, 9]);
  assert.deepEqual(tail.lineRange, { startLine: 8, endLine: 9, lineCount: 2, totalLines: 9 });
});

test('--find 与 --start-line 同时给出时只保留区间内的命中/上下文/祖先', () => {
  const r = filterObservation(TEXT, { find: ['Docs'], contextLines: 1, startLine: 3, lineCount: 2 });
  assert.equal(r.search.totalMatches, 1);
  assert.deepEqual(r.lines.map((item) => item.line), [3, 4]);
  assert.equal(r.lines[1].match, true);
});

test('8KiB 上限：命中过多时截断并统计未显示命中；--full 取消上限', () => {
  const big = Array.from({ length: 300 }, (_, i) => `  - button "needle ${i} ${'x'.repeat(60)}" [@e${i + 1}]`).join('\n');
  const capped = filterObservation(big, { find: ['needle'], contextLines: 0 });
  assert.equal(capped.truncated, true);
  assert.ok(Buffer.byteLength(capped.text, 'utf8') <= 8192, '不应超过 8KiB');
  assert.ok(capped.omittedMatches > 0, '应统计未显示的命中');
  assert.ok(capped.search.shownMatches < capped.search.totalMatches);
  const uncapped = filterObservation(big, { find: ['needle'], contextLines: 0, maxBytes: 0 });
  assert.equal(uncapped.truncated, false);
  assert.equal(uncapped.search.shownMatches, 300);
});

test('无匹配时返回空文本与 totalMatches=0；context-lines 上限夹到 20', () => {
  const r = filterObservation(TEXT, { find: ['no-such-text'] });
  assert.equal(r.text, '');
  assert.equal(r.search.totalMatches, 0);
  assert.equal(r.search.shownMatches, 0);
  const ctx = filterObservation(TEXT, { find: ['Docs'], contextLines: 99 });
  assert.equal(ctx.search.contextLines, OBSERVE_FIND_MAX_CONTEXT);
});

test('空文本与 CRLF 归一化', () => {
  assert.equal(filterObservation('', { find: ['x'] }).text, '');
  const r = filterObservation('  - a "x"\r\n  - b "needle"\r\n', { find: ['needle'], contextLines: 0 });
  assert.equal(r.text, '  - b "needle"');
  assert.equal(r.totalLines, 3);
});
