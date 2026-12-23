// F14（BSK 0.7.1 Fixed #14）图标字形/图标控件名：VOM 展示名剥离 PUA 图标字体字形；
// 图标-only 控件回落 title/alt；独立可点击的图标控件仍保留 button 语义；纯图标文本行丢弃。
// 纯 Node：从 injected/parts 分块切出 roleOf / accessibleName 实现在假 DOM 上跑；
// 真实 DOM 版本在 tests/browser/vom-icon-glyph.html（由 page-lib 构建后运行）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const walkPart = readFileSync(new URL('../../extension/injected/parts/25b-stealth-walk.part', import.meta.url), 'utf8');
const observePart = readFileSync(new URL('../../extension/injected/parts/20-observe.part', import.meta.url), 'utf8');
const headPart = readFileSync(new URL('../../extension/injected/parts/00-head.part', import.meta.url), 'utf8');
const graphFormatPart = readFileSync(new URL('../../extension/injected/parts/31-graph-format.part', import.meta.url), 'utf8');

function sliceBetween(source, startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  const end = source.indexOf(endMarker, start + startMarker.length);
  assert.ok(start >= 0, '缺少起始标记: ' + startMarker);
  assert.ok(end > start, '缺少结束标记: ' + endMarker);
  return source.slice(start, end);
}

function normalizeText(value) {
  return String(value == null ? '' : value).replace(/\s+/g, ' ').trim();
}

function truncate(value, max) {
  const text = String(value == null ? '' : value);
  return text.length > max ? text.slice(0, max) : text;
}

const helperBlock = sliceBetween(observePart, '// <icon-glyph>', '// </icon-glyph>');
const roleOfBlock = sliceBetween(observePart, 'function roleOf(el) {', '  // 容器角色：');
const accessibleNameBlock = sliceBetween(observePart, 'const CONTAINER_ROLES = new Set([', 'const FIELD_ROLES = new Set(');
const tagRolesBlock = sliceBetween(headPart, 'const TAG_ROLES = {', 'const state = {');

const roleOf = new Function(
  'normalizeText',
  tagRolesBlock + '\n' + helperBlock + '\n' + roleOfBlock + '\nreturn roleOf;',
)(normalizeText);

// document.getElementById 由每个测试按需注入；这里只用于 aria-labelledby。
let labelledByTargets = new Map();
const accessibleName = new Function(
  'normalizeText', 'truncate', 'NAME_MAX', 'document', 'getComputedStyle',
  helperBlock + '\n' + accessibleNameBlock
    + '\nreturn { accessibleName, cleanDisplayText };',
)(
  normalizeText,
  truncate,
  80,
  { getElementById: (id) => labelledByTargets.get(id) || null },
  () => ({ display: 'block', visibility: 'visible', textTransform: 'none' }),
).accessibleName;

const { cleanDisplayText } = new Function(
  'normalizeText',
  helperBlock + '\nreturn { cleanDisplayText };',
)(normalizeText);

function fakeEl(tag, attrs = {}, extra = {}) {
  const map = { ...attrs };
  return {
    nodeType: 1,
    tagName: String(tag).toUpperCase(),
    textContent: '',
    labels: [],
    parentElement: null,
    className: '',
    isContentEditable: false,
    multiple: false,
    querySelectorAll: () => [],
    getAttribute(name) { return Object.prototype.hasOwnProperty.call(map, name) ? map[name] : null; },
    hasAttribute(name) { return Object.prototype.hasOwnProperty.call(map, name); },
    ...extra,
  };
}

function iconNode(tag, attrs = {}, { hidden = false } = {}) {
  const map = { ...attrs };
  return {
    tagName: String(tag).toUpperCase(),
    getAttribute(name) { return Object.prototype.hasOwnProperty.call(map, name) ? map[name] : null; },
    closest(selector) { return hidden && selector === '[aria-hidden="true"]' ? {} : null; },
  };
}

test('cleanDisplayText：剥离 BMP 与补充 PUA 字形并折叠空白', () => {
  assert.equal(cleanDisplayText('\uE608'), '');
  assert.equal(cleanDisplayText('\uE615 Search'), 'Search');
  assert.equal(cleanDisplayText('Save\uE615Now'), 'Save Now');
  assert.equal(cleanDisplayText('A\u{F0001}B'), 'A B');
  assert.equal(cleanDisplayText('\u{F0001}\u{F0002}'), '');
  assert.equal(cleanDisplayText('\u{E000}\u{10FFFF}'), '');
  assert.equal(cleanDisplayText('  plain  text  '), 'plain text');
  assert.equal(cleanDisplayText(null), '');
});

test('roleOf：图标-only 可点击自绘控件仍是 button；纯图标段落丢弃；PUA alt 不当图片', () => {
  // 独立可点击的图标控件：类名 btn + PUA 文本 → button（剥离后名字为空仍可操作）。
  const iconBtn = fakeEl('span', { class: 'btn' }, { textContent: '\uE615', className: 'btn' });
  assert.equal(roleOf(iconBtn), 'button');
  const divBtn = fakeEl('div', { class: 'button' }, { textContent: '\uE608', className: 'button' });
  assert.equal(roleOf(divBtn), 'button');
  // 纯图标段落是空文本行噪声，丢弃；带文字或 aria-label 的段落保留。
  assert.equal(roleOf(fakeEl('p', {}, { textContent: '\uE608' })), null);
  assert.equal(roleOf(fakeEl('p', {}, { textContent: '\uE608 Trail Runner' })), 'paragraph');
  assert.equal(roleOf(fakeEl('p', { 'aria-label': '\uE608' }, { textContent: '\uE608' })), null);
  assert.equal(roleOf(fakeEl('p', { 'aria-label': 'Note' }, { textContent: '\uE608' })), 'paragraph');
  // 图标字体 alt 不当图片；带真实文字的 alt 仍保留 img。
  assert.equal(roleOf(fakeEl('img', { alt: '\uE615' })), null);
  assert.equal(roleOf(fakeEl('img', { alt: '\uE615 Logo' })), 'img');
  assert.equal(roleOf(fakeEl('img', { alt: '' })), null);
  // 链接与普通元素回归。
  assert.equal(roleOf(fakeEl('a', { href: '#wish', title: 'Add to Wish List' }, { textContent: '\uE611' })), 'link');
  assert.equal(roleOf(fakeEl('input', { type: 'hidden' })), null);
  assert.equal(roleOf(fakeEl('input', { type: 'text' })), 'textbox');
});

test('accessibleName：图标字形不进入名字，图标-only 控件回落 title / alt / 子图标', () => {
  // 控件自身 title。
  const titled = fakeEl('button', { title: 'Search' }, { textContent: '\uE615' });
  assert.equal(accessibleName(titled, 'button'), 'Search');
  const wish = fakeEl('a', { href: '#wish', title: 'Add to Wish List' }, { textContent: '\uE611' });
  assert.equal(accessibleName(wish, 'link'), 'Add to Wish List');
  // aria-label 只有图标时视为空，继续回落。
  const puaAria = fakeEl('button', { 'aria-label': '\uE608', title: 'Save' }, { textContent: '\uE615' });
  assert.equal(accessibleName(puaAria, 'button'), 'Save');
  // 子图标 alt：<button><img alt="Delete"></button>。
  const imgBtn = fakeEl('button', {}, {
    textContent: '',
    querySelectorAll: () => [iconNode('img', { alt: 'Delete' })],
  });
  assert.equal(accessibleName(imgBtn, 'button'), 'Delete');
  // aria-hidden 子图标不算名字，回落 title。
  const hiddenIconBtn = fakeEl('button', { title: 'Fallback' }, {
    textContent: '\uE615',
    querySelectorAll: () => [iconNode('img', { alt: 'Hidden' }, { hidden: true })],
  });
  assert.equal(accessibleName(hiddenIconBtn, 'button'), 'Fallback');
  // 子 svg aria-label / role=img aria-label 也作为图标控件名。
  const svgBtn = fakeEl('button', {}, {
    textContent: '',
    querySelectorAll: () => [iconNode('svg', { 'aria-label': 'Settings' })],
  });
  assert.equal(accessibleName(svgBtn, 'button'), 'Settings');
  // input[type=image] 自身 alt。
  const imageInput = fakeEl('input', { type: 'image', alt: 'Go' });
  assert.equal(accessibleName(imageInput, 'button'), 'Go');
  // 带真实文字时保持文字名（图标字形被剥离）。
  assert.equal(accessibleName(fakeEl('button', {}, { textContent: '\uE615 Save' }), 'button'), 'Save');
  // 纯图标无任何名字：返回空串，但节点仍会作为无名控件保留 ref（见浏览器夹具）。
  assert.equal(accessibleName(fakeEl('a', { href: '#bare' }, { textContent: '\uE611' }), 'link'), '');
});

test('accessibleName：表单控件名来自 label/placeholder 展示清洗，name/id 不误判', () => {
  // 无可见文本，placeholder 展示名剥离图标字形。
  const search = fakeEl('input', { type: 'search', placeholder: 'Search \uE615' });
  assert.equal(accessibleName(search, 'searchbox'), 'Search');
  // label 只有图标时回落到 placeholder。
  const labelled = fakeEl('input', { type: 'text', placeholder: 'Email' }, {
    labels: [{ textContent: '\uE608' }],
  });
  assert.equal(accessibleName(labelled, 'textbox'), 'Email');
  // label 正常文本优先。
  const normal = fakeEl('input', { type: 'text', placeholder: 'Email' }, {
    labels: [{ textContent: 'Correo \uE608' }],
  });
  assert.equal(accessibleName(normal, 'textbox'), 'Correo');
  // 无 label/placeholder/title 时保留 name 属性（普通字段）。
  const byName = fakeEl('input', { type: 'text', name: 'passport' });
  assert.equal(accessibleName(byName, 'textbox'), 'passport');
  // contenteditable 编辑宿主（role=textbox）：不把图标文本当名字，回落 aria-label/title/name。
  const editor = fakeEl('div', { contenteditable: 'true', 'aria-label': 'Comment' }, {
    textContent: '\uE608 hello',
    isContentEditable: true,
  });
  assert.equal(accessibleName(editor, 'textbox'), 'Comment');
});

test('源码级守护：VOM 展示名/正文剥离 PUA，form value/placeholder 原始数据不剥离', () => {
  assert.match(observePart, /function cleanDisplayText\(value\)/);
  assert.match(observePart, /const PUA_GLYPH_RE = \/\[\\uE000-\\uF8FF\]\|\[\\u\{F0000\}-\\u\{10FFFF\}\]\/gu;/);
  assert.match(graphFormatPart, /const body = ariaLabel \|\| cleanDisplayText\(el\.textContent \|\| ''\);/);
  assert.match(graphFormatPart, /placeholder: el\.getAttribute\('placeholder'\) \|\| null,/);
  // value 保持原始数据（仅敏感字段替换成 ********）。
  assert.match(graphFormatPart, /const rawValue = 'value' in el \? String\(el\.value == null \? '' : el\.value\) : '';/);
  // 25b 的 grid/table 展示文本走 cleanDisplayText；不再对 cell/row 展示文本用 normalizeText。
  assert.match(walkPart, /gridHeaderCells\(el\)\.map\(function \(cell\) \{ return cleanDisplayText\(cell\.textContent \|\| ''\); \}\)/);
  assert.match(walkPart, /const text = cleanDisplayText\(cell\.textContent \|\| ''\);/);
  assert.match(walkPart, /const rowText = \(entry\) => entry\.cells\.map\(function \(cell\) \{ return cleanDisplayText\(cell\.textContent \|\| ''\); \}\)/);
  assert.match(walkPart, /const cellText = cleanDisplayText\(el\.textContent \|\| ''\);/);
  assert.match(walkPart, /const text = cleanDisplayText\(row\.textContent \|\| ''\);/);
  assert.equal(/const text = normalizeText\(cell\.textContent/.test(walkPart), false);
  assert.equal(/const rowText = \(entry\) => entry\.cells\.map\(function \(cell\) \{ return normalizeText/.test(walkPart), false);
});
