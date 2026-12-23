// extract 单元格取值：input/textarea 的 value 也要进提取结果，并套同一 CSS text-transform。
// page-lib 是注入页面执行的 IIFE，这里按源码切片取出 applyTextTransform + cellText，
// 用假单元格 + 桩直接调用，不启动浏览器；同时守护分块源文件与生成产物 page-lib.js 同口径。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const partSource = readFileSync(new URL('../../extension/injected/parts/70-extract.part', import.meta.url), 'utf8');
const pageLib = readFileSync(new URL('../../extension/injected/page-lib.js', import.meta.url), 'utf8');

function normalizeText(value) {
  return String(value == null ? '' : value).replace(/\s+/g, ' ').trim();
}

/** 从 page-lib 分块/产物中切出 applyTextTransform 与 cellText 两段实现。 */
function sliceCellText(source) {
  const start = source.indexOf('function applyTextTransform(el, text) {');
  const end = source.indexOf('function rowIsHeader(row) {');
  assert.ok(start >= 0 && end > start, '缺少 applyTextTransform/cellText 实现（page-lib 分块可能改名/移动）');
  return source.slice(start, end);
}

/** 用桩注入 normalizeText / getComputedStyle / sensitiveField，返回可调用的 cellText。 */
function buildCellText(source) {
  const slice = sliceCellText(source);
  const factory = new Function(
    'normalizeText', 'getComputedStyle', 'sensitiveField',
    slice + '\nreturn { applyTextTransform, cellText };',
  );
  const lib = factory(
    normalizeText,
    (el) => ({ textTransform: (el && el.textTransform) || 'none' }),
    (el) => !!(el && el.sensitive === true),
  );
  return lib.cellText;
}

function fakeField(tagName, value, textTransform = 'none') {
  return { tagName, value, textTransform };
}

function fakeCell({ select = null, field = null, text = '', textTransform = 'none' } = {}) {
  return {
    tagName: 'TD',
    textContent: text,
    textTransform,
    querySelector(selector) {
      if (selector === 'select') return select;
      if (selector === 'input,textarea') return field;
      return null;
    },
  };
}

function fakeSelect(text, selected = true, textTransform = 'none') {
  return {
    tagName: 'SELECT',
    textTransform,
    selectedOptions: selected ? [{ textContent: text, label: text }] : [],
  };
}

// 分块源与生成产物必须同口径，避免 page-lib.js 过期导致注入旧逻辑。
assert.equal(sliceCellText(partSource), sliceCellText(pageLib), '分块与产物 cellText 实现不一致，运行 npm run build:page-lib');

for (const [origin, source] of [['分块 70-extract.part', partSource], ['生成产物 page-lib.js', pageLib]]) {
  const cellText = buildCellText(source);

  test(origin + '：input 的 value 被提取并应用 uppercase', () => {
    const cell = fakeCell({ field: fakeField('INPUT', 'alice', 'uppercase') });
    assert.equal(cellText(cell), 'ALICE');
  });

  test(origin + '：textarea 的 value 被提取并应用 uppercase（空白折叠）', () => {
    const multiline = fakeCell({ field: fakeField('TEXTAREA', '  hello   world  ', 'uppercase') });
    assert.equal(cellText(multiline), 'HELLO WORLD');
    const plain = fakeCell({ field: fakeField('TEXTAREA', 'note text') });
    assert.equal(cellText(plain), 'note text');
  });

  test(origin + '：空 value 仍回落到 textContent（不返回空串）', () => {
    const empty = fakeCell({ field: fakeField('INPUT', '', 'uppercase'), text: 'fallback text' });
    assert.equal(cellText(empty), 'fallback text');
    const blank = fakeCell({ field: fakeField('TEXTAREA', '   ', 'uppercase'), text: 'fallback text' });
    assert.equal(cellText(blank), 'fallback text');
    const missing = fakeCell({ field: fakeField('INPUT', null, 'uppercase'), text: 'fallback text' });
    assert.equal(cellText(missing), 'fallback text');
  });

  test(origin + '：select 分支仍优先于 input（回归）', () => {
    const cell = fakeCell({
      select: fakeSelect('one', true, 'uppercase'),
      field: fakeField('INPUT', 'alice', 'uppercase'),
    });
    assert.equal(cellText(cell), 'ONE');
  });

  test(origin + '：纯文本单元格仍按 textContent + text-transform 输出（回归）', () => {
    const cell = fakeCell({ text: 'hello', textTransform: 'uppercase' });
    assert.equal(cellText(cell), 'HELLO');
    const none = fakeCell({ text: 'hello world' });
    assert.equal(cellText(none), 'hello world');
  });
}

test('源码级守护：input/textarea 值分支在分块与产物里都在', () => {
  for (const source of [partSource, pageLib]) {
    assert.match(source, /querySelector\('input,textarea'\)/);
    assert.match(source, /normalizeText\(field\.value == null \? '' : field\.value\)/);
    assert.match(source, /if \(value\) return applyTextTransform\(field, value\);/);
    assert.match(source, /return applyTextTransform\(cell, normalizeText\(cell\.textContent \|\| ''\)\);/);
  }
});
