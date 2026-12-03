// select disabled 夹具：disabled <select> / disabled <option> / disabled <optgroup> 三条拒绝路径。
// page-lib 的 actionSelect 是注入页面执行的函数（依赖 resolveElement/pageError 等），
// 这里按源码切片取出函数体，用假 SELECT/OPTION/OPTGROUP 纯数据对象 + 桩直接调用，
// 不启动浏览器；同时守护分块源文件与生成产物 page-lib.js 同口径。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const partSource = readFileSync(new URL('../../extension/injected/parts/52-select-facts.part', import.meta.url), 'utf8');
const pageLib = readFileSync(new URL('../../extension/injected/page-lib.js', import.meta.url), 'utf8');

/** 从 page-lib 分块/产物中取出 actionSelect 并用桩注入其依赖，返回可调用函数。 */
function buildActionSelect(source) {
  const start = source.indexOf('async function actionSelect(args) {');
  const end = source.indexOf('function actionFocus(args) {');
  assert.ok(start >= 0 && end > start, '缺少 actionSelect 实现（page-lib 分块可能改名/移动）');
  const slice = source.slice(start, end);
  const factory = new Function(
    'resolveElement', 'pageError', 'normalizeText', 'scrollIntoView', 'ensureActionable',
    slice + '\nreturn actionSelect;',
  );
  return async (element, args = {}) => {
    const actionSelect = factory(
      () => element,
      (code, message, data) => {
        const error = new Error(message);
        error.code = code;
        if (data && typeof data === 'object') error.data = data;
        throw error;
      },
      (value) => String(value == null ? '' : value).replace(/\s+/g, ' ').trim(),
      () => {},
      async () => ({ ok: true }),
    );
    return actionSelect({ ref: '@e1', ...args });
  };
}

function option(value, text, extra = {}) {
  return {
    value,
    textContent: text,
    disabled: extra.disabled === true,
    parentElement: extra.group || null,
    label: extra.label,
    getAttribute(name) {
      if (name === 'label') return this.label == null ? null : String(this.label);
      return null;
    },
  };
}

function optgroup(disabled) {
  return { tagName: 'OPTGROUP', disabled: disabled === true };
}

function makeSelect(options, extra = {}) {
  return {
    tagName: 'SELECT',
    disabled: extra.disabled === true,
    options,
    value: '',
    selectedOptions: [],
    events: [],
    dispatchEvent(event) {
      this.events.push(event.type);
      return true;
    },
  };
}

/** 跑一次 actionSelect：成功返回 { ok:true, value }，拒绝返回 { ok:false, error }。 */
async function settle(runSelect, element, value) {
  try {
    return { ok: true, value: await runSelect(element, { value }) };
  } catch (error) {
    return { ok: false, error };
  }
}

for (const [origin, source] of [['分块 52-select-facts.part', partSource], ['生成产物 page-lib.js', pageLib]]) {
  const runSelect = buildActionSelect(source);

  test(origin + '：disabled <select> 拒绝，页面零改动', async () => {
    const select = makeSelect([option('a', 'A')], { disabled: true });
    const outcome = await settle(runSelect, select, 'a');
    assert.equal(outcome.ok, false);
    assert.equal(outcome.error.code, 'E_BAD_ARG');
    assert.match(outcome.error.message, /控件已禁用/);
    assert.deepEqual(outcome.error.data, { phase: 'precondition', dispatched: false, available: [] });
    assert.equal(select.value, '', '拒绝时不得写 value');
    assert.deepEqual(select.events, [], '拒绝时不得派发 input/change');
  });

  test(origin + '：disabled <option> 按 value 拒绝（reason=option_disabled）', async () => {
    const select = makeSelect([option('a', 'A'), option('b', 'B', { disabled: true })]);
    const outcome = await settle(runSelect, select, 'b');
    assert.equal(outcome.ok, false);
    assert.equal(outcome.error.code, 'E_BAD_ARG');
    assert.match(outcome.error.message, /选项 b 已被禁用/);
    assert.equal(outcome.error.data.reason, 'option_disabled');
    assert.equal(outcome.error.data.dispatched, false);
    assert.deepEqual(outcome.error.data.available, ['A'], '可选列表必须排除 disabled option');
    assert.equal(select.value, '');
    assert.deepEqual(select.events, []);
  });

  test(origin + '：disabled <optgroup> 内的 option 同样拒绝', async () => {
    const select = makeSelect([
      option('a', 'A'),
      option('c', 'C', { group: optgroup(true) }),
      option('d', 'D', { group: optgroup(false) }),
    ]);
    const outcome = await settle(runSelect, select, 'c');
    assert.equal(outcome.ok, false);
    assert.equal(outcome.error.code, 'E_BAD_ARG');
    assert.match(outcome.error.message, /选项 c 已被禁用/);
    assert.equal(outcome.error.data.reason, 'option_disabled');
    assert.equal(outcome.error.data.dispatched, false);
    assert.deepEqual(outcome.error.data.available, ['A', 'D'], 'enabled optgroup 的选项仍可选');
    assert.equal(select.value, '');
    assert.deepEqual(select.events, []);
  });

  test(origin + '：enabled option / enabled optgroup 正常选择（正例对照）', async () => {
    const grouped = makeSelect([option('d', 'D', { group: optgroup(false) })]);
    const groupedOutcome = await settle(runSelect, grouped, 'd');
    assert.equal(groupedOutcome.ok, true, 'enabled optgroup 的选项必须可选');
    assert.equal(groupedOutcome.value.value, 'd');
    assert.equal(grouped.value, 'd');
    assert.deepEqual(grouped.events, ['input', 'change']);

    const plain = makeSelect([option('a', 'A')]);
    const plainOutcome = await settle(runSelect, plain, 'a');
    assert.equal(plainOutcome.ok, true);
    assert.equal(plain.value, 'a');
  });
}

test('源码级守护：三条 disabled 拒绝路径都在，且发生在 ensureActionable/写值之前', () => {
  assert.match(partSource, /async function actionSelect\(args\) \{/);
  assert.match(partSource, /if \(el\.disabled === true\) \{\s*pageError\('E_BAD_ARG', '控件已禁用，无法选择'/);
  assert.match(partSource, /const isSelectable = \(item\) => !item\.disabled && !\(item\.parentElement && item\.parentElement\.tagName === 'OPTGROUP' && item\.parentElement\.disabled\);/);
  assert.match(partSource, /if \(!chosen && options\.some\(\(item\) => item\.value === wanted && !isSelectable\(item\)\)\)/);
  assert.match(partSource, /reason: 'option_disabled'/);

  const selectDisabledAt = partSource.indexOf('if (el.disabled === true)');
  const isSelectableAt = partSource.indexOf('const isSelectable');
  const optionDisabledAt = partSource.indexOf("reason: 'option_disabled'");
  const ensureAt = partSource.indexOf("await ensureActionable(el, args, 'select')");
  const assignAt = partSource.indexOf('el.value = chosen.value;');
  assert.ok(selectDisabledAt > 0 && selectDisabledAt < isSelectableAt, 'disabled select 必须在扫描选项前拒绝');
  assert.ok(optionDisabledAt > isSelectableAt && optionDisabledAt < ensureAt, 'disabled option/optgroup 必须在滚动/聚焦/写值前拒绝');
  assert.ok(ensureAt > 0 && ensureAt < assignAt, '写值必须在可操作性检查之后');

  // 生成产物与源分块同口径：防止 page-lib.js 过期导致注入的是旧逻辑。
  assert.match(pageLib, /const isSelectable = \(item\) => !item\.disabled && !\(item\.parentElement && item\.parentElement\.tagName === 'OPTGROUP' && item\.parentElement\.disabled\);/);
  assert.match(pageLib, /reason: 'option_disabled'/);
  assert.match(pageLib, /pageError\('E_BAD_ARG', '控件已禁用，无法选择'/);
});
