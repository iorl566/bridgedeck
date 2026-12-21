// B#21 press Shift+a / Shift+1 / Shift+;：输出 Shift 后字符且保持同一物理键；
// 组合键解析、修饰键合并、回包 key/code/modifiers 与合成 press 同口径（BSK 0.7）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  SHIFTED_CHARACTER,
  parseKeySpec,
  resolveKeyDescriptor,
  resolvePressKey,
} from '../../extension/src/tools/keyboard.js';

const read = (rel) => readFileSync(new URL('../../' + rel, import.meta.url), 'utf8');

function assertKey(spec, expected, detail) {
  const actual = resolvePressKey(spec);
  assert.equal(actual.key, expected.key, detail + ' key');
  assert.equal(actual.code, expected.code, detail + ' code');
  assert.equal(actual.vk, expected.vk, detail + ' vk');
  assert.equal(actual.text, expected.text, detail + ' text');
  assert.deepEqual(actual.modifierNames, expected.modifiers, detail + ' modifiers');
  let bits = 0;
  for (const name of expected.modifiers) bits |= { alt: 1, ctrl: 2, meta: 4, shift: 8 }[name];
  assert.equal(actual.modifiers, bits, detail + ' modifier bitmask');
}

test('Shift 后的字符表：US 布局（字母 toUpperCase、数字/基础标点 SHIFTED_CHARACTER）', () => {
  assert.deepEqual(
    { '1': SHIFTED_CHARACTER['1'], '0': SHIFTED_CHARACTER['0'], ';': SHIFTED_CHARACTER[';'], '/': SHIFTED_CHARACTER['/'], '=': SHIFTED_CHARACTER['='] },
    { '1': '!', '0': ')', ';': ':', '/': '?', '=': '+' },
  );
});

test('Shift+a / Shift+1 / Shift+; / Shift+A 输出 Shift 后字符，物理键位不变', () => {
  assertKey('Shift+a', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: ['shift'] }, 'Shift+a');
  assertKey('Shift+1', { key: '!', code: 'Digit1', vk: 49, text: '!', modifiers: ['shift'] }, 'Shift+1');
  assertKey('Shift+;', { key: ':', code: 'Semicolon', vk: 186, text: ':', modifiers: ['shift'] }, 'Shift+;');
  assertKey('Shift+A', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: ['shift'] }, 'Shift+A');
  assertKey('Shift+0', { key: ')', code: 'Digit0', vk: 48, text: ')', modifiers: ['shift'] }, 'Shift+0');
  assertKey('Shift+-', { key: '_', code: 'Minus', vk: 189, text: '_', modifiers: ['shift'] }, 'Shift+-');
  assertKey('Shift+=', { key: '+', code: 'Equal', vk: 187, text: '+', modifiers: ['shift'] }, 'Shift+=');
  assertKey('Shift+[', { key: '{', code: 'BracketLeft', vk: 219, text: '{', modifiers: ['shift'] }, 'Shift+[');
  assertKey('Shift+]', { key: '}', code: 'BracketRight', vk: 221, text: '}', modifiers: ['shift'] }, 'Shift+]');
  assertKey('Shift+\\', { key: '|', code: 'Backslash', vk: 220, text: '|', modifiers: ['shift'] }, 'Shift+\\');
  assertKey("Shift+'", { key: '"', code: 'Quote', vk: 222, text: '"', modifiers: ['shift'] }, "Shift+'");
  assertKey('Shift+,', { key: '<', code: 'Comma', vk: 188, text: '<', modifiers: ['shift'] }, 'Shift+,');
  assertKey('Shift+.', { key: '>', code: 'Period', vk: 190, text: '>', modifiers: ['shift'] }, 'Shift+.');
  assertKey('Shift+/', { key: '?', code: 'Slash', vk: 191, text: '?', modifiers: ['shift'] }, 'Shift+/');
  assertKey('Shift+`', { key: '~', code: 'Backquote', vk: 192, text: '~', modifiers: ['shift'] }, 'Shift+`');
});

test('小写字母 / 大写字母 / 本身即 Shift 结果的符号不再自动补 Shift', () => {
  assertKey('a', { key: 'a', code: 'KeyA', vk: 65, text: 'a', modifiers: [] }, 'a');
  assertKey('A', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: [] }, 'A');
  assertKey(':', { key: ':', code: 'Semicolon', vk: 186, text: ':', modifiers: [] }, ':');
  assertKey('Shift+:', { key: ':', code: 'Semicolon', vk: 186, text: ':', modifiers: ['shift'] }, 'Shift+:');
  assertKey('!', { key: '!', code: '', vk: 0, text: '!', modifiers: [] }, '!');
  assertKey('Shift+!', { key: '!', code: '', vk: 0, text: '!', modifiers: ['shift'] }, 'Shift+!');
  assertKey('~', { key: '~', code: 'Backquote', vk: 192, text: '~', modifiers: [] }, '~');
  assertKey('/', { key: '/', code: 'Slash', vk: 191, text: '/', modifiers: [] }, '/');
});

test('末尾 + 作为基础键：Shift++ / Ctrl+Shift++ / 单独 +', () => {
  assertKey('Shift++', { key: '+', code: 'Equal', vk: 187, text: '+', modifiers: ['shift'] }, 'Shift++');
  assertKey('Ctrl+Shift++', { key: '+', code: 'Equal', vk: 187, text: '+', modifiers: ['ctrl', 'shift'] }, 'Ctrl+Shift++');
  assertKey('+', { key: '+', code: 'Equal', vk: 187, text: '+', modifiers: [] }, '+');
  assertKey('Ctrl++', { key: '+', code: 'Equal', vk: 187, text: '+', modifiers: ['ctrl'] }, 'Ctrl++');
});

test('具名键不换算；Shift+Enter / Shift+Space / Shift+Tab / F 键', () => {
  assertKey('Shift+Enter', { key: 'Enter', code: 'Enter', vk: 13, text: '\r', modifiers: ['shift'] }, 'Shift+Enter');
  assertKey('Shift+Space', { key: ' ', code: 'Space', vk: 32, text: ' ', modifiers: ['shift'] }, 'Shift+Space');
  assertKey('Shift+Tab', { key: 'Tab', code: 'Tab', vk: 9, text: undefined, modifiers: ['shift'] }, 'Shift+Tab');
  assertKey('F5', { key: 'F5', code: 'F5', vk: 116, text: undefined, modifiers: [] }, 'F5');
  assertKey('F12', { key: 'F12', code: 'F12', vk: 123, text: undefined, modifiers: [] }, 'F12');
  assertKey('Enter', { key: 'Enter', code: 'Enter', vk: 13, text: '\r', modifiers: [] }, 'Enter');
  assertKey('Esc', { key: 'Escape', code: 'Escape', vk: 27, text: undefined, modifiers: [] }, 'Esc');
});

test('修饰键大小写不敏感、可合并 press.modifiers（数组或位掩码），不重复', () => {
  assertKey('Ctrl+Shift+a', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: ['ctrl', 'shift'] }, 'Ctrl+Shift+a');
  assertKey('control+SHIFT+a', { key: 'A', code: 'KeyA', vk: 65, text: 'A', modifiers: ['ctrl', 'shift'] }, 'control+SHIFT+a');
  assertKey('Ctrl+/', { key: '/', code: 'Slash', vk: 191, text: '/', modifiers: ['ctrl'] }, 'Ctrl+/');
  const explicit = resolvePressKey('a', ['shift']);
  assert.equal(explicit.key, 'A');
  assert.deepEqual(explicit.modifierNames, ['shift']);
  const merged = resolvePressKey('Shift+a', ['shift']);
  assert.deepEqual(merged.modifierNames, ['shift'], '重复的 Shift 只保留一个');
  const bits = resolvePressKey('a', 8);
  assert.equal(bits.key, 'A', '位掩码 8 = shift');
  assert.deepEqual(bits.modifierNames, ['shift']);
  const meta = resolvePressKey('a', ['cmd']);
  assert.deepEqual(meta.modifierNames, ['meta']);
});

test('parseKeySpec：拆修饰键/基础键、去重、末尾 + 与显式修饰符合并', () => {
  assert.deepEqual(parseKeySpec('Ctrl+Shift+P'), { key: 'P', modifiers: ['ctrl', 'shift'] });
  assert.deepEqual(parseKeySpec('shift+a'), { key: 'a', modifiers: ['shift'] });
  assert.deepEqual(parseKeySpec('Shift++'), { key: '+', modifiers: ['shift'] });
  assert.deepEqual(parseKeySpec('Ctrl+Shift++'), { key: '+', modifiers: ['ctrl', 'shift'] });
  assert.deepEqual(parseKeySpec('+'), { key: '+', modifiers: [] });
  assert.deepEqual(parseKeySpec('a'), { key: 'a', modifiers: [] });
  assert.deepEqual(parseKeySpec('a', ['alt', 'shift']), { key: 'a', modifiers: ['alt', 'shift'] });
  assert.deepEqual(parseKeySpec('Ctrl+Shift+a', ['shift', 'meta']), { key: 'a', modifiers: ['ctrl', 'shift', 'meta'] });
  assert.deepEqual(parseKeySpec('Control+Option+Command+Win'), { key: 'Win', modifiers: ['ctrl', 'alt', 'meta'] });
});

test('未知按键 / 空 key 在触碰页面之前报 E_BAD_ARG', () => {
  for (const spec of ['', 'Shift', 'not-a-key', 'F13', 'Shift+not-a-key']) {
    assert.throws(() => resolvePressKey(spec), (error) => error.code === 'E_BAD_ARG' && /按键|press/.test(error.message), spec);
  }
  assert.equal(resolveKeyDescriptor(''), null);
  assert.equal(resolveKeyDescriptor('no-such-key'), null);
  assert.equal(resolveKeyDescriptor('a', true).key, 'A');
});

test('运行时接线：trustedPress 消费 press.modifiers 并把 key/code/modifiers 放进回包', () => {
  const fill = read('extension/src/tools/fill-actions.js');
  assert.match(fill, /trustedKey\(tabId, key, params\.holdMs, \{ modifiers: params\.modifiers \}\)/, 'trustedPress 没有把 modifiers 传给 trustedKey');
  assert.match(fill, /modifiers: pressed && Array\.isArray\(pressed\.modifiers\)/, 'trustedPress 回包缺少 modifiers');
  const keyboard = read('extension/src/tools/keyboard.js');
  assert.match(keyboard, /export function resolveKeyDescriptor/);
  assert.match(keyboard, /SHIFTED_CHARACTER/);
  assert.match(keyboard, /withText = info\.text !== undefined && info\.text\.length > 0 && \(info\.modifiers & \(1 \| 2 \| 4\)\) === 0/, 'ctrl/meta/alt 都应抑制文本（含 alt）');
});

// ---------- 合成 press（页面库 51-key-fill.part）同口径 ----------
const part = read('extension/injected/parts/51-key-fill.part');
const block = part.match(/\/\/ <press-key>([\s\S]*?)\/\/ <\/press-key>/);
assert.ok(block, '51-key-fill.part 缺少 <press-key> 标记块');

function pick(returnExpression) {
  return new Function(block[1] + '\nreturn ' + returnExpression + ';')();
}
const { parseKey } = pick('{ parseKey }');

test('合成 parseKey：Shift+字母/数字/标点换算，物理 code 不变，不自动补 Shift', () => {
  const shiftA = parseKey('Shift+a');
  assert.equal(shiftA.key, 'A');
  assert.equal(shiftA.code, 'KeyA');
  assert.equal(shiftA.modifiers.shiftKey, true);
  assert.deepEqual(shiftA.modifierNames, ['shift']);

  const shift1 = parseKey('Shift+1');
  assert.equal(shift1.key, '!');
  assert.equal(shift1.code, 'Digit1');
  assert.equal(shift1.modifiers.shiftKey, true);

  const shiftSemi = parseKey('Shift+;');
  assert.equal(shiftSemi.key, ':');
  assert.equal(shiftSemi.code, 'Semicolon');
  assert.equal(shiftSemi.modifiers.shiftKey, true);

  for (const [raw, key, code, shift] of [
    ['a', 'a', 'KeyA', false],
    ['A', 'A', 'KeyA', false],
    ['Shift+A', 'A', 'KeyA', true],
    [':', ':', 'Semicolon', false],
    ['!', '!', '', false],
    ['Shift++', '+', 'Equal', true],
    ['Ctrl+Shift++', '+', 'Equal', true],
    ['Shift+Enter', 'Enter', 'Enter', true],
    ['Shift+Space', ' ', 'Space', true],
    ['F5', 'F5', 'F5', false],
    ['Shift+0', ')', 'Digit0', true],
  ]) {
    const parsed = parseKey(raw);
    assert.equal(parsed.key, key, raw + ' key');
    assert.equal(parsed.code, code, raw + ' code');
    assert.equal(parsed.modifiers.shiftKey, shift, raw + ' shiftKey');
  }
  const ctrlShift = parseKey('Ctrl+Shift+a');
  assert.equal(ctrlShift.key, 'A');
  assert.equal(ctrlShift.modifiers.ctrlKey, true);
  assert.equal(ctrlShift.modifiers.shiftKey, true);
  const explicit = parseKey('a', ['shift']);
  assert.equal(explicit.key, 'A', '合成路径也消费 press.modifiers');
  assert.equal(explicit.modifiers.shiftKey, true);
  assert.equal(parseKey('1', ['shift']).key, '!');
});

test('合成 press 回包 key/code/modifiers 与可信路径同口径', () => {
  assert.match(part, /return \{ ok: true, key, code, modifiers: modifierNames \}/, 'actionPress 回包缺 key/code/modifiers');
});
