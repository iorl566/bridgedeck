// A1：read 的 text 口径必须剥离 script/style/template/noscript 与 [data-bb-overlay] 子树。
// page-lib 是注入页面执行的 IIFE，这里按源码切片取出 textOf / readFieldsFrom / fieldValue，
// 用假 DOM 直接调用，不启动浏览器；同时守护分块源与生成产物 page-lib.js 同口径。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const partSource = readFileSync(new URL('../../extension/injected/parts/70-extract.part', import.meta.url), 'utf8');
const pageLib = readFileSync(new URL('../../extension/injected/page-lib.js', import.meta.url), 'utf8');
const expectPartSource = readFileSync(new URL('../../extension/injected/parts/52-select-facts.part', import.meta.url), 'utf8');

function normalizeText(value) {
  return String(value == null ? '' : value).replace(/\s+/g, ' ').trim();
}

/** 从 70-extract 分块/产物中切出 textOf + readFieldsFrom。 */
function sliceTextOf(source) {
  const start = source.indexOf('const TEXT_STRIP_SELECTOR =');
  const end = source.indexOf('function actionReadFields(args) {');
  assert.ok(start >= 0 && end > start, '缺少 textOf/readFieldsFrom 实现（page-lib 分块可能改名/移动）');
  return source.slice(start, end);
}

/** 从 52-select-facts 分块/产物中切出 expect 的 fieldValue。 */
function sliceFieldValue(source) {
  const start = source.indexOf('function fieldValue(el, condition) {');
  const end = source.indexOf('function expectCheck(args) {');
  assert.ok(start >= 0 && end > start, '缺少 fieldValue 实现（page-lib 分块可能改名/移动）');
  return source.slice(start, end);
}

/** 用桩注入 normalizeText / sensitiveField，返回可调用的 textOf、readFieldsFrom、fieldValue。 */
function buildLib(source, conditionSource) {
  const factory = new Function(
    'normalizeText', 'sensitiveField',
    sliceTextOf(source) + '\n' + sliceFieldValue(conditionSource)
      + '\nreturn { textOf, readFieldsFrom, fieldValue };',
  );
  return factory(normalizeText, (el) => el && el.sensitive === true);
}

// ---------- 极简假 DOM：只实现 textOf 用到的 cloneNode/querySelectorAll/remove/textContent ----------

function textNode(value) {
  return { textNode: true, value: String(value), parent: null };
}

/** 造元素节点：children 里字符串按文本节点处理。 */
function element(tagName, children = [], attributes = {}) {
  const el = {
    tagName: String(tagName).toUpperCase(),
    attrs: { ...attributes },
    childNodes: [],
    parent: null,
    get textContent() {
      return this.childNodes.map((child) => (child.textNode ? child.value : child.textContent)).join('');
    },
    getAttribute(name) { return Object.prototype.hasOwnProperty.call(this.attrs, name) ? this.attrs[name] : null; },
    hasAttribute(name) { return Object.prototype.hasOwnProperty.call(this.attrs, name); },
    cloneNode() {
      const copy = element(this.tagName, [], this.attrs);
      copy.childNodes = this.childNodes.map((child) => {
        const cloned = child.textNode ? textNode(child.value) : child.cloneNode(true);
        cloned.parent = copy;
        return cloned;
      });
      return copy;
    },
    querySelectorAll(selector) {
      const matchers = selector.split(',').map((part) => part.trim()).filter(Boolean);
      const out = [];
      const visit = (node) => {
        for (const child of node.childNodes) {
          if (child.textNode) continue;
          if (matchers.some((matcher) => matches(child, matcher))) out.push(child);
          visit(child);
        }
      };
      visit(this);
      return out;
    },
    remove() {
      if (!this.parent) return;
      this.parent.childNodes = this.parent.childNodes.filter((child) => child !== this);
      this.parent = null;
    },
  };
  for (const child of children) {
    const node = child.textNode ? child : child;
    node.parent = el;
    node.parentElement = el;
    el.childNodes.push(node);
  }
  return el;
}

function matches(node, matcher) {
  if (matcher.startsWith('[')) {
    const inner = matcher.slice(1, -1).trim();
    const eq = inner.indexOf('=');
    if (eq < 0) return node.hasAttribute(inner);
    const name = inner.slice(0, eq).trim();
    const value = inner.slice(eq + 1).trim().replace(/^["']|["']$/g, '');
    return node.getAttribute(name) === value;
  }
  return node.tagName === matcher.toUpperCase();
}

/** 带表单值的假元素（readFieldsFrom 的其他字段用）。 */
function fieldElement(extra = {}) {
  const el = element('div', [textNode('visible ')]);
  return Object.assign(el, extra);
}

// 分块源与生成产物必须同口径，避免 page-lib.js 过期导致注入旧逻辑。
assert.equal(sliceTextOf(pageLib), sliceTextOf(partSource), 'page-lib.js 与本分块 textOf/readFieldsFrom 不一致');
assert.equal(sliceFieldValue(pageLib), sliceFieldValue(expectPartSource), 'page-lib.js 与 52-select-facts.part fieldValue 不一致');

for (const [origin, source, conditionSource] of [
  ['分块 70-extract.part', partSource, expectPartSource],
  ['生成产物 page-lib.js', pageLib, pageLib],
]) {
  const { readFieldsFrom, fieldValue } = buildLib(source, conditionSource);
  const readText = (el) => readFieldsFrom(el, [{ key: 'text', read: 'text' }]).text;

  test(origin + '：script/style 源码不进 read text', () => {
    const el = element('div', [
      textNode('Hello '),
      element('script', [textNode('var a=1;')]),
      element('style', [textNode('.x{color:red}')]),
      textNode(' world'),
    ]);
    assert.equal(readText(el), 'Hello world');
  });

  test(origin + '：可见文本保留、顺序不变', () => {
    const el = element('div', [
      element('span', [textNode('第一')]),
      textNode(' '),
      element('b', [textNode('second')]),
      textNode(' '),
      element('p', [textNode('third')]),
    ]);
    assert.equal(readText(el), '第一 second third');
  });

  test(origin + '：嵌套 template/noscript 与浮层子树也被剥离', () => {
    const el = element('div', [
      textNode('keep '),
      element('div', [element('template', [textNode('TPL')])]),
      element('section', [element('noscript', [textNode('NOSCRIPT')])]),
      element('div', [textNode('overlay')], { 'data-bb-overlay': '' }),
      textNode('tail'),
    ]);
    assert.equal(readText(el), 'keep tail');
    assert.equal(readText(el).includes('TPL'), false);
    assert.equal(readText(el).includes('NOSCRIPT'), false);
    assert.equal(readText(el).includes('overlay'), false);
  });

  test(origin + '：剥离不修改原 DOM', () => {
    const el = element('div', [textNode('before '), element('script', [textNode('boom()')])]);
    const before = el.textContent;
    assert.equal(readText(el), 'before');
    assert.equal(el.textContent, before);
    assert.equal(el.querySelectorAll('script').length, 1);
  });

  test(origin + '：空文本行为不变（容器只有 script/style 时仍为空串）', () => {
    const el = element('div', [element('script', [textNode('var a=1')]), element('style', [textNode('.x{}')])]);
    assert.equal(readText(el), '');
    assert.equal(readText(element('div')), '');
    assert.equal(readFieldsFrom(el, [{ key: 'text' }]).text, '');
  });

  test(origin + '：value/attribute/checked 语义不受影响', () => {
    const el = fieldElement({ value: '  raw  ', checked: true });
    el.attrs['data-note'] = 'meta';
    el.childNodes.push(element('script', [textNode('var a=1')]));
    const out = readFieldsFrom(el, [
      { key: 'text', read: 'text' },
      { key: 'v', read: 'value' },
      { key: 'attr', read: 'attribute', attribute: 'data-note' },
      { key: 'checked', read: 'checked' },
    ]);
    assert.equal(out.text, 'visible');
    assert.equal(out.v, '  raw  ');
    assert.equal(out.attr, 'meta');
    assert.equal(out.checked, true);
  });

  test(origin + '：无可写 value 的元素，value 回退也走剥离后的 text', () => {
    const el = element('div', [textNode('label '), element('script', [textNode('var a=1')])]);
    assert.equal(readFieldsFrom(el, [{ key: 'v', read: 'value' }]).v, 'label');
  });

  test(origin + '：expect 的 text 字段校验忽略 script/style', () => {
    const el = element('div', [
      textNode('Hello '),
      element('script', [textNode('var a=1;')]),
      element('style', [textNode('.x{}')]),
      textNode(' world'),
    ]);
    assert.equal(fieldValue(el, { field: 'text' }), 'Hello world');
    assert.equal(fieldValue(el, { field: 'text', equals: 'Hello world' }), 'Hello world');
    const mismatch = fieldValue(el, { field: 'text', equals: 'nope' });
    assert.equal(mismatch.includes('var a=1'), false);
    assert.equal(mismatch.includes('.x{}'), false);
  });
}

test('生产顺序（52 在前、70 在后）下函数提升仍让 fieldValue 调得到 textOf', () => {
  // 分块按文件名拼接：52-select-facts.part 在 70-extract.part 之前，textOf 物理位置在后。
  // 全部分块在同一 IIFE 作用域，函数声明提升，运行时可直接引用（不需要复制一份 helper）。
  assert.ok(
    pageLib.indexOf('function fieldValue(el, condition) {') < pageLib.indexOf('function textOf(el) {'),
    '预期 fieldValue（52）出现在 textOf（70）之前，验证的正是“先调用后定义”场景',
  );
  const factory = new Function(
    'normalizeText', 'sensitiveField',
    sliceFieldValue(expectPartSource) + '\n' + sliceTextOf(pageLib)
      + '\nreturn { fieldValue };',
  );
  const { fieldValue } = factory(normalizeText, () => false);
  const el = element('div', [
    textNode('Hello '),
    element('script', [textNode('var a=1;')]),
    element('style', [textNode('.x{}')]),
    textNode(' world'),
  ]);
  assert.equal(fieldValue(el, { field: 'text' }), 'Hello world');
});

test('源码级守护：text 分支走 textOf，其他字段不动', () => {
  for (const source of [partSource, pageLib]) {
    assert.match(source, /'value' in el \? el\.value : textOf\(el\)/);
    assert.match(source, /out\[key\] = textOf\(el\);/);
    assert.match(source, /const TEXT_STRIP_SELECTOR = 'script,style,template,noscript,\[data-bb-overlay\]';/);
  }
});
