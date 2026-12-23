// tests/unit/plan-shorthand.test.mjs —— 0.7.1 #10：`plan -- fill @e1 'Ada' click @e2` 与 `plan --stdin`。
import test from 'node:test';
import assert from 'node:assert/strict';
import { parsePlanScript, parsePlanTokens, tokenizePlanScript } from '../../cli/lib/plan-shorthand.mjs';

test('简洁动作：fill/click/hover/focus/scroll-to/navigate/evaluate', () => {
  const steps = parsePlanTokens(['fill', '@e1', 'Ada Lovelace', 'click', '#go', 'hover', '.item', 'focus', '@e3']);
  assert.deepEqual(steps, [
    { method: 'fill', params: { ref: '@e1', value: 'Ada Lovelace' } },
    { method: 'click', params: { selector: '#go' } },
    { method: 'hover', params: { selector: '.item' } },
    { method: 'focus', params: { ref: '@e3' } },
  ]);
  assert.deepEqual(parsePlanTokens(['navigate', 'https://example.com/', 'evaluate', 'document.title']), [
    { method: 'navigate', params: { url: 'https://example.com/' } },
    { method: 'evaluate', params: { expression: 'document.title' } },
  ]);
  assert.deepEqual(parsePlanTokens(['goto', 'https://example.com/']), [
    { method: 'navigate', params: { url: 'https://example.com/' } },
  ]);
});

test('press：key 后可选目标；紧跟动作名时不被当作目标', () => {
  assert.deepEqual(parsePlanTokens(['press', 'Enter', '@e3']), [
    { method: 'press', params: { key: 'Enter', ref: '@e3' } },
  ]);
  assert.deepEqual(parsePlanTokens(['press', 'Tab', 'click', '@e2']), [
    { method: 'press', params: { key: 'Tab' } },
    { method: 'click', params: { ref: '@e2' } },
  ]);
  assert.deepEqual(parsePlanTokens(['press', 'Shift+a', 'select', '@e1', '1']), [
    { method: 'press', params: { key: 'Shift+a' } },
    { method: 'select', params: { ref: '@e1', value: '1' } },
  ]);
});

test('select 的 value 可以是动作同名词（按位置消费）', () => {
  assert.deepEqual(parsePlanTokens(['select', '@e1', 'click']), [
    { method: 'select', params: { ref: '@e1', value: 'click' } },
  ]);
  assert.deepEqual(parsePlanTokens(['wait-for-element', '#result']), [
    { method: 'wait-for-element', params: { selector: '#result' } },
  ]);
});

test('错误：未知动作 / 缺参数 / 空输入', () => {
  assert.throws(() => parsePlanTokens(['dance', '@e1']), /未知动作 "dance"/);
  assert.throws(() => parsePlanTokens(['fill', '@e1']), /缺少参数/);
  assert.throws(() => parsePlanTokens(['click']), /缺少参数/);
  assert.throws(() => parsePlanScript('   \n# only comment\n'), /输入为空/);
});

test('脚本：行内注释保留 #selector，行首 # 为注释；引号支持空格与转义', () => {
  const tokens = tokenizePlanScript([
    '# comment line',
    'fill @e1 "Ada Lovelace"',
    "click #submit",
    "fill @e2 'say \"hi\"'",
  ].join('\n'));
  assert.deepEqual(tokens, ['fill', '@e1', 'Ada Lovelace', 'click', '#submit', 'fill', '@e2', 'say "hi"']);
  const steps = parsePlanScript('click #submit\n# comment\nfill .search "hello world"\n');
  assert.deepEqual(steps, [
    { method: 'click', params: { selector: '#submit' } },
    { method: 'fill', params: { selector: '.search', value: 'hello world' } },
  ]);
  assert.throws(() => parsePlanScript('click "unclosed'), /引号未闭合/);
});

test('脚本：JSON 数组与 {"steps":[...]} 原样通过；非法 JSON 报错', () => {
  const arr = [{ method: 'click', params: { ref: '@e1' } }];
  assert.deepEqual(parsePlanScript(JSON.stringify(arr)), arr);
  assert.deepEqual(parsePlanScript(JSON.stringify({ steps: arr })), arr);
  assert.throws(() => parsePlanScript('[{"method":}]'), /JSON 解析失败/);
  assert.throws(() => parsePlanScript('{"steps": []}'), /不能为空/);
  assert.throws(() => parsePlanScript('{"foo": 1}'), /步骤数组/);
});
