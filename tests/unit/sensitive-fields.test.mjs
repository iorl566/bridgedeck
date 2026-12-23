// F17（BSK 0.7.1 Fixed #17）：显示密码后的文本输入仍按密码脱敏。
// 覆盖三层同口径实现：扩展侧 ESM helper、page-lib 的 10-state-util 分块、record-capture 内容脚本；
// 以及 DOMSnapshot facts 的 value 遮蔽。纯 Node，不启动浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  isSensitiveValueField,
  revealedPasswordInput,
  sensitiveAutocomplete,
  sensitiveFieldName,
} from '../../extension/src/lib/sensitive-autocomplete.js';
import { decodeSnapshotFacts } from '../../extension/src/dom-snapshot.js';
import { isPasswordFieldName } from '../../extension/src/redact.js';

const partPath = new URL('../../extension/injected/parts/10-state-util.part', import.meta.url);
const recordPath = new URL('../../extension/content/record-capture.js', import.meta.url);
const extractPath = new URL('../../extension/injected/parts/70-extract.part', import.meta.url);
const opsPath = new URL('../../extension/src/ops.js', import.meta.url);
const partSource = readFileSync(partPath, 'utf8');
const recordSource = readFileSync(recordPath, 'utf8');
const extractSource = readFileSync(extractPath, 'utf8');
const opsSource = readFileSync(opsPath, 'utf8');

function sliceBetween(source, startMarker, endMarker) {
  const start = source.indexOf(startMarker);
  const end = source.indexOf(endMarker, start + startMarker.length);
  assert.ok(start >= 0, '缺少起始标记: ' + startMarker);
  assert.ok(end > start, '缺少结束标记: ' + endMarker);
  return source.slice(start, end);
}

class FakeElement {
  constructor(tag, attrs = {}) {
    this.nodeType = 1;
    this.tagName = String(tag).toUpperCase();
    this._attrs = { ...attrs };
    this.isContentEditable = false;
    this.innerText = '';
    this.textContent = '';
    this.value = undefined;
  }
  get type() {
    if (Object.prototype.hasOwnProperty.call(this._attrs, 'type')) return this._attrs.type;
    return this.tagName === 'INPUT' ? 'text' : '';
  }
  get id() { return this._attrs.id || ''; }
  getAttribute(name) { return Object.prototype.hasOwnProperty.call(this._attrs, name) ? this._attrs[name] : null; }
  hasAttribute(name) { return Object.prototype.hasOwnProperty.call(this._attrs, name); }
  setAttribute(name, value) { this._attrs[name] = String(value); }
}

/** 从 page-lib 分块切出 F17 helper + sensitiveField，注入 MutationObserver/Element/document 桩。 */
function loadPageLibSensitiveField() {
  const slice = sliceBetween(partSource, 'const formerPasswordFields = new WeakSet();', '// 稳定 ref');
  let observerCallback = null;
  class FakeMutationObserver {
    constructor(callback) { this.callback = callback; observerCallback = callback; }
    observe() {}
    disconnect() {}
  }
  const factory = new Function(
    'MutationObserver', 'Element', 'document',
    slice + '\nreturn { sensitiveField, sensitiveFieldName, sensitiveAutocomplete };',
  );
  const lib = factory(FakeMutationObserver, FakeElement, {});
  return { ...lib, notify: (records) => observerCallback && observerCallback(records) };
}

/** 从 record-capture 内容脚本切出图标清洗 + 敏感判定，不加载 chrome。 */
function loadRecordCaptureHelpers() {
  const displayBlock = sliceBetween(recordSource, 'const PUA_GLYPH_RE', 'const roleOf');
  const nameBlock = sliceBetween(recordSource, 'const nameOf = (el) => {', 'const SENSITIVE_AUTOCOMPLETE_FIELDS');
  const sensitiveBlock = sliceBetween(recordSource, 'const SENSITIVE_AUTOCOMPLETE_FIELDS', 'const overlayEvent');
  const factory = new Function(
    displayBlock + '\n' + nameBlock + '\n' + sensitiveBlock
      + '\nreturn { cleanDisplayText, textOf, nameOf, isSensitiveField, rememberFormerPasswords };',
  );
  return factory();
}

/** 从 ops.js 的注入式 recorder 切出敏感判定与展示名 helper（不执行 recorderFunc 主体）。 */
function loadOpsRecorderHelpers() {
  const sensitiveBlock = sliceBetween(opsSource, '// <sensitive-field>', '// </sensitive-field>');
  const displayBlock = sliceBetween(opsSource, '// <display-text>', '// </display-text>');
  const textBlock = sliceBetween(opsSource, 'const textOf = (el) => cleanDisplayText', 'const roleOf = (el) => {');
  const nameBlock = sliceBetween(opsSource, 'const nameOf = (el) => {', 'const popupTriggerOf = (el) => {');
  const factory = new Function(
    displayBlock + '\n' + textBlock + '\n' + nameBlock + '\n' + sensitiveBlock
      + '\nreturn { cleanDisplayText, textOf, nameOf, isSensitiveField, rememberFormerPasswords };',
  );
  return factory();
}

const pageLib = loadPageLibSensitiveField();
const recorder = loadRecordCaptureHelpers();
const ops = loadOpsRecorderHelpers();

// ---------- 扩展侧纯函数（DOMSnapshot / 其它扩展路径复用） ----------

test('sensitiveFieldName：password/passwd/passcode/pwd 与复合词命中，passport/bypass 不命中', () => {
  for (const name of [
    'password',
    'user_password',
    'new_password2',
    'password_confirmation',
    'current_pass',
    'userPass',
    'db-pass',
    'pass1',
    'pass2',
    'pass',
    'passwd',
    'passcode1',
    'login-pwd',
    'user[password]',
    'pass_confirmation',
    'pass_word',
    'pass_word1',
    'pass_phrase',
    'passphrase',
    'passwordless',
    'mypassword',
    'user[0][newPassword]',
    'DBPass',
  ]) {
    assert.equal(sensitiveFieldName(name, ''), true, 'name=' + name);
  }
  for (const name of [
    '',
    'passport',
    'passport_number',
    'passportNo',
    'bypass',
    'byPass',
    'by-pass',
    'by_pass',
    'pass_through',
    'pass_word_x',
    'pass_port',
    'passes',
    'passive',
    'username',
    'email',
    'search',
    'compass',
    'password_reset_email',
  ]) {
    if (name === 'password_reset_email') {
      // name 含 password：字段名启发式命中；但 type=email 时 revealedPasswordInput 不套用（见下）。
      assert.equal(sensitiveFieldName(name, ''), true);
      continue;
    }
    assert.equal(sensitiveFieldName(name, ''), false, 'name=' + name);
  }
  // id 单独出现同样生效；name 的 current_pass 不会被 id 的普通词冲掉。
  assert.equal(sensitiveFieldName('', 'current_pass'), true);
  assert.equal(sensitiveFieldName('current_pass', 'field-1'), true);
  assert.equal(sensitiveFieldName('', 'passport'), false);
  assert.equal(sensitiveFieldName('', 'byPass'), false);
});

test('与 F19 evidence 的 isPasswordFieldName 在共享字段名上一致（password 子串是 F17 的有意超集）', () => {
  const shared = [
    'password',
    'passwd',
    'passcode',
    'passphrase',
    'pwd',
    'new_password2',
    'password_confirmation',
    'current_pass',
    'userPass',
    'db-pass',
    'pass1',
    'pass',
    'pass_confirmation',
    'pass_word',
    'pass_phrase',
    'passport',
    'passport_number',
    'bypass',
    'byPass',
    'by-pass',
    'by_pass',
    'pass_through',
    'pass_word_x',
    'pass_port',
    'passes',
    'passive',
    'compass',
    'username',
    'email',
  ];
  for (const name of shared) {
    assert.equal(sensitiveFieldName(name, ''), isPasswordFieldName(name), 'name=' + name);
  }
  // F17 按 BSK #17 的“name/id 含 password 子串”：passwordless / mypassword 也当密码字段。
  assert.equal(sensitiveFieldName('passwordless', ''), true);
  assert.equal(sensitiveFieldName('mypassword', ''), true);
});

test('revealedPasswordInput：仅文本输入（type 缺失/空/text）套 name/id 启发式；email/search 不误伤', () => {
  assert.equal(revealedPasswordInput('input', { name: 'password', type: 'text' }), true);
  assert.equal(revealedPasswordInput('input', { name: 'password' }), true);
  assert.equal(revealedPasswordInput('input', { name: 'current_pass', type: 'text' }), true);
  assert.equal(revealedPasswordInput('input', { name: 'userPass', type: 'text' }), true);
  assert.equal(revealedPasswordInput('input', { name: 'new_password2', type: 'text' }), true);
  assert.equal(revealedPasswordInput('input', { name: 'pass_confirmation', type: 'text' }), true);
  assert.equal(revealedPasswordInput('input', { id: 'login-pwd', type: '' }), true);
  assert.equal(revealedPasswordInput('textarea', { name: 'password' }), true);
  // 非文本类型保持原样：password_reset_email 在 email 字段里不脱敏。
  assert.equal(revealedPasswordInput('input', { name: 'password_reset_email', type: 'email' }), false);
  assert.equal(revealedPasswordInput('input', { name: 'password', type: 'search' }), false);
  assert.equal(revealedPasswordInput('input', { name: 'password', type: 'password' }), false);
  // 非 input/textarea（含 contenteditable 宿主）不套用。
  assert.equal(revealedPasswordInput('div', { name: 'password', contenteditable: 'true' }), false);
  // 误伤守卫。
  assert.equal(revealedPasswordInput('input', { name: 'passport', type: 'text' }), false);
  assert.equal(revealedPasswordInput('input', { name: 'bypass', type: 'text' }), false);
  assert.equal(revealedPasswordInput('input', { name: 'byPass', type: 'text' }), false);
  assert.equal(revealedPasswordInput('input', { name: 'pass_through', type: 'text' }), false);
});

test('sensitiveAutocomplete：token 列表含 password/token/secret/cc-* 与既有敏感词', () => {
  for (const value of [
    'current-password',
    'new-password',
    'one-time-code',
    'section-login current-password',
    'billing cc-number',
    'cc-exp',
    'password',
    'otp',
    'csc',
    'cvc',
    'cvv',
    'api-token',
    'client-secret',
  ]) {
    assert.equal(sensitiveAutocomplete(value), true, 'autocomplete=' + value);
  }
  for (const value of ['', null, undefined, 'username', 'email', 'name', 'section-blue language']) {
    assert.equal(sensitiveAutocomplete(value), false, 'autocomplete=' + String(value));
  }
});

test('isSensitiveValueField：统一 password 类型 / autocomplete / 记录标记 / name-id 启发式', () => {
  assert.equal(isSensitiveValueField('input', { type: 'password' }), true);
  assert.equal(isSensitiveValueField('input', { type: 'text', name: 'password' }), true);
  assert.equal(isSensitiveValueField('input', { type: 'text', name: 'userPass' }), true);
  assert.equal(isSensitiveValueField('input', { type: 'text', name: 'current_pass' }), true);
  assert.equal(isSensitiveValueField('input', { type: 'text', autocomplete: 'current-password', name: 'acct' }), true);
  assert.equal(isSensitiveValueField('input', { type: 'text', 'data-bb-record-password': '' }), true);
  assert.equal(isSensitiveValueField('textarea', { name: 'password' }), true);
  assert.equal(isSensitiveValueField('input', { type: 'email', name: 'password' }), false);
  assert.equal(isSensitiveValueField('input', { type: 'text', name: 'passport' }), false);
  assert.equal(isSensitiveValueField('input', { type: 'text', name: 'bypass' }), false);
  assert.equal(isSensitiveValueField('div', { name: 'password' }), false);
});

// ---------- page-lib 页面侧同一口径 ----------

test('page-lib sensitiveField：显示密码切换后仍脱敏（含旧 type 观察与 name/id 启发式）', () => {
  const toggle = new FakeElement('input', { type: 'password', name: 'pw', id: 'pw' });
  assert.equal(pageLib.sensitiveField(toggle), true);
  // 点“显示密码”：type 改成 text；WeakSet 记住曾为 password。
  toggle.setAttribute('type', 'text');
  assert.equal(pageLib.sensitiveField(toggle), true);
  // 采集开始前就已显示为 text 的字段：靠 name/id 启发式命中。
  for (const [name, id] of [
    ['password', ''],
    ['', 'login-pwd'],
    ['current_pass', ''],
    ['userPass', ''],
    ['new_password2', ''],
    ['passwd', ''],
    ['passcode', ''],
    ['pwd', ''],
    ['pass_confirmation', ''],
    ['pass_word', ''],
  ]) {
    const el = new FakeElement('input', { type: 'text', name, id });
    assert.equal(pageLib.sensitiveField(el), true, 'name=' + name + ' id=' + id);
  }
  // 自动完成 token / 记录标记 / textarea。
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', autocomplete: 'section-login current-password' })), true);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', 'data-bb-record-password': '' })), true);
  assert.equal(pageLib.sensitiveField(new FakeElement('textarea', { name: 'password' })), true);
  // 不误伤：普通字段、passport/bypass、非文本类型、contenteditable。
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', name: 'nickname' })), false);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', name: 'passport' })), false);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', name: 'bypass' })), false);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', name: 'byPass' })), false);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'text', name: 'pass_through' })), false);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'email', name: 'password_reset_email' })), false);
  assert.equal(pageLib.sensitiveField(new FakeElement('input', { type: 'search', name: 'password' })), false);
  const ce = new FakeElement('div', { name: 'password', contenteditable: 'true' });
  ce.isContentEditable = true;
  assert.equal(pageLib.sensitiveField(ce), false);
});

test('page-lib 的 type 变更观察器：未曾调用过 sensitiveField 的字段也能记住旧 password 类型', () => {
  const swapped = new FakeElement('input', { type: 'text', name: 'confirm', id: 'confirm' });
  pageLib.notify([{ oldValue: 'password', target: swapped }]);
  assert.equal(pageLib.sensitiveField(swapped), true);
});

// ---------- record-capture 录制侧同一口径 ----------

test('record-capture isSensitiveField：显示密码 / name-id 启发式 / autocomplete / file，不误伤普通字段', () => {
  const toggle = new FakeElement('input', { type: 'password', name: 'password' });
  assert.equal(recorder.isSensitiveField(toggle), true);
  toggle.setAttribute('type', 'text');
  assert.equal(recorder.isSensitiveField(toggle), true);
  for (const [name, id] of [
    ['password', ''],
    ['current_pass', ''],
    ['userPass', ''],
    ['new_password2', ''],
    ['passwd', ''],
    ['passcode', ''],
    ['pwd', ''],
    ['pass_confirmation', ''],
    ['pass_word', ''],
    ['', 'userPass'],
  ]) {
    const el = new FakeElement('input', { type: 'text', name, id });
    assert.equal(recorder.isSensitiveField(el), true, 'name=' + name + ' id=' + id);
  }
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'file' })), true);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'text', autocomplete: 'new-password' })), true);
  assert.equal(recorder.isSensitiveField(new FakeElement('textarea', { name: 'password' })), true);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'text', name: 'nickname' })), false);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'text', name: 'passport' })), false);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'text', name: 'bypass' })), false);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'text', name: 'byPass' })), false);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'email', name: 'password_reset_email' })), false);
  assert.equal(recorder.isSensitiveField(new FakeElement('input', { type: 'search', name: 'password' })), false);
});

test('record-capture 的 type 变更观察器：录制期间切到 text 的无名密码字段仍脱敏', () => {
  const nameless = new FakeElement('input', { type: 'text' });
  assert.equal(recorder.isSensitiveField(nameless), false);
  recorder.rememberFormerPasswords([{ oldValue: 'password', target: nameless }]);
  assert.equal(recorder.isSensitiveField(nameless), true);
});

test('record-capture nameOf/textOf：图标字形剥离，图标-only 控件回落 title/alt', () => {
  const byTitle = new FakeElement('button', { title: 'Search' });
  byTitle.innerText = '\uE615';
  assert.equal(recorder.nameOf(byTitle), 'Search');
  assert.equal(recorder.textOf(byTitle), '');
  const byAlt = new FakeElement('img', { alt: 'Delete' });
  assert.equal(recorder.nameOf(byAlt), 'Delete');
  const byText = new FakeElement('button', {});
  byText.innerText = '\uE615 Save';
  assert.equal(recorder.nameOf(byText), 'Save');
  assert.equal(recorder.textOf(byText), 'Save');
  const glyphOnly = new FakeElement('button', {});
  glyphOnly.innerText = '\uE608';
  assert.equal(recorder.nameOf(glyphOnly), '');
  // 表单值仍按原数据取（只在敏感字段被调用方遮蔽）。
  const input = new FakeElement('input', { name: 'nickname' });
  input.value = 'Alice';
  assert.equal(recorder.nameOf(input), 'Alice');
  assert.equal(recorder.textOf(input), 'Alice');
});

// ---------- extract 表格 cellText（F17：单元格内 input/textarea 与 read 同口径） ----------

function loadExtractCellText() {
  const block = sliceBetween(extractSource, 'function applyTextTransform(el, text) {', 'function rowIsHeader(row) {');
  const factory = new Function(
    'normalizeText', 'getComputedStyle', 'sensitiveField',
    block + '\nreturn { cellText };',
  );
  return factory(
    (value) => String(value == null ? '' : value).replace(/\s+/g, ' ').trim(),
    (el) => ({ textTransform: (el && el.textTransform) || 'none' }),
    (el) => !!(el && el.sensitive === true),
  ).cellText;
}

test('extract 表格 cellText：敏感 input/textarea 输出 ********，普通字段保持原值', () => {
  const cellText = loadExtractCellText();
  const cell = (field, text = '', textTransform = 'none') => ({
    tagName: 'TD',
    textContent: text,
    textTransform,
    querySelector(selector) {
      return selector === 'input,textarea' ? field : null;
    },
  });
  assert.equal(cellText(cell({ tagName: 'INPUT', value: 'S3CRET_TABLE', sensitive: true })), '********');
  assert.equal(cellText(cell({ tagName: 'TEXTAREA', value: 'S3CRET_AREA', sensitive: true })), '********');
  assert.equal(cellText(cell({ tagName: 'INPUT', value: 'S3CRET_TABLE', sensitive: true, textTransform: 'uppercase' })), '********');
  assert.equal(cellText(cell({ tagName: 'INPUT', value: 'plain' })), 'plain');
  assert.equal(cellText(cell({ tagName: 'TEXTAREA', value: '  hello   world  ' })), 'hello world');
  // 敏感字段 value 为空时仍回落到单元格文本（保持旧行为，不伪造 ********）。
  assert.equal(cellText(cell({ tagName: 'INPUT', value: '', sensitive: true }, 'fallback text')), 'fallback text');
  assert.match(extractSource, /const value = sensitiveField\(field\) \? \(raw \? '\*{8}' : ''\) : raw;/);
});

// ---------- ops.js 注入式 recorder（回退路径）同一口径 ----------

test('ops.js 注入式 recorder：isSensitiveField 与统一规则同口径（显示密码/记录标记/观察器）', () => {
  const toggle = new FakeElement('input', { type: 'password', name: 'password' });
  assert.equal(ops.isSensitiveField(toggle), true);
  toggle.setAttribute('type', 'text');
  assert.equal(ops.isSensitiveField(toggle), true);
  for (const [name, id] of [
    ['password', ''],
    ['current_pass', ''],
    ['userPass', ''],
    ['new_password2', ''],
    ['pass_confirmation', ''],
    ['passwd', ''],
    ['passcode', ''],
    ['pwd', ''],
    ['', 'userPass'],
  ]) {
    const el = new FakeElement('input', { type: 'text', name, id });
    assert.equal(ops.isSensitiveField(el), true, 'name=' + name + ' id=' + id);
  }
  assert.equal(ops.isSensitiveField(new FakeElement('input', { type: 'file' })), true);
  assert.equal(ops.isSensitiveField(new FakeElement('input', { type: 'text', autocomplete: 'current-password', name: 'acct' })), true);
  assert.equal(ops.isSensitiveField(new FakeElement('input', { type: 'text', 'data-bb-record-password': '' })), true);
  assert.equal(ops.isSensitiveField(new FakeElement('textarea', { name: 'password' })), true);
  for (const [name, type] of [['nickname', 'text'], ['passport', 'text'], ['bypass', 'text'], ['byPass', 'text'], ['pass_through', 'text'], ['password_reset_email', 'email'], ['password', 'search']]) {
    assert.equal(ops.isSensitiveField(new FakeElement('input', { type, name })), false, name + '/' + type);
  }
  // 没有 name/id 的字段：由 type 变更观察器记住曾经是 password。
  const nameless = new FakeElement('input', { type: 'text' });
  assert.equal(ops.isSensitiveField(nameless), false);
  ops.rememberFormerPasswords([{ oldValue: 'password', target: nameless }]);
  assert.equal(ops.isSensitiveField(nameless), true);
});

test('ops.js 注入式 recorder：nameOf/textOf 图标字形剥离与 title/alt 回落', () => {
  const byTitle = new FakeElement('button', { title: 'Search' });
  byTitle.innerText = '\uE615';
  assert.equal(ops.nameOf(byTitle), 'Search');
  assert.equal(ops.textOf(byTitle), '');
  const byAlt = new FakeElement('img', { alt: 'Delete' });
  assert.equal(ops.nameOf(byAlt), 'Delete');
  const byText = new FakeElement('button', {});
  byText.innerText = '\uE615 Save';
  assert.equal(ops.nameOf(byText), 'Save');
  const input = new FakeElement('input', { name: 'nickname' });
  input.value = 'Alice';
  assert.equal(ops.nameOf(input), 'Alice');
  assert.equal(ops.textOf(input), 'Alice');
  // 源码级守护：注入式 recorder 也带 type 变更观察器并在 stop 时断开。
  assert.match(opsSource, /new MutationObserver\(rememberFormerPasswords\)/);
  assert.match(opsSource, /if \(sensitiveObserver\) sensitiveObserver\.disconnect\(\);/);
});

// ---------- DOMSnapshot facts（AX/read 兜底的事实层） ----------

function snapshotOf(nodes) {
  const strings = [];
  const index = new Map();
  const intern = (value) => {
    if (!index.has(value)) {
      index.set(value, strings.length);
      strings.push(value);
    }
    return index.get(value);
  };
  const backendNodeId = [];
  const nodeName = [];
  const attributes = [];
  const valueIndex = [];
  const valueValues = [];
  nodes.forEach((node, nodeIndex) => {
    backendNodeId.push(node.backendId);
    nodeName.push(intern(node.tag));
    const raw = [];
    for (const [key, value] of Object.entries(node.attrs || {})) raw.push(intern(key), intern(value));
    attributes.push(raw);
    if (node.value !== undefined) {
      valueIndex.push(nodeIndex);
      valueValues.push(intern(node.value));
    }
  });
  return {
    strings,
    documents: [{
      nodes: {
        backendNodeId,
        nodeName,
        attributes,
        ...(valueIndex.length ? { inputValue: { index: valueIndex, value: valueValues } } : {}),
      },
      layout: {
        nodeIndex: nodes.map((_, i) => i),
        bounds: nodes.map(() => [0, 0, 10, 10]),
        styles: nodes.map(() => []),
      },
    }],
  };
}

test('DOMSnapshot facts：显示密码字段与 name/id 启发式字段遮蔽，passport/bypass/email 保持原值', () => {
  const nodes = [
    { backendId: 1, tag: 'input', attrs: { type: 'text', name: 'password' }, value: 'S1' },
    { backendId: 2, tag: 'input', attrs: { type: 'text', name: 'current_pass' }, value: 'S2' },
    { backendId: 3, tag: 'input', attrs: { type: 'text', name: 'userPass' }, value: 'S3' },
    { backendId: 4, tag: 'input', attrs: { type: 'text', name: 'new_password2' }, value: 'S4' },
    { backendId: 5, tag: 'input', attrs: { type: 'text', name: 'passwd' }, value: 'S5' },
    { backendId: 6, tag: 'input', attrs: { type: 'text', name: 'passcode' }, value: 'S6' },
    { backendId: 7, tag: 'input', attrs: { type: 'text', name: 'pwd' }, value: 'S7' },
    { backendId: 8, tag: 'input', attrs: { type: 'text', name: 'passport' }, value: 'P8' },
    { backendId: 9, tag: 'input', attrs: { type: 'text', name: 'bypass' }, value: 'B9' },
    { backendId: 10, tag: 'input', attrs: { type: 'text', name: 'pass_through' }, value: 'PT10' },
    { backendId: 11, tag: 'input', attrs: { type: 'email', name: 'password_reset_email' }, value: 'E11' },
    { backendId: 12, tag: 'input', attrs: { type: 'search', name: 'password' }, value: 'Q12' },
    { backendId: 13, tag: 'input', attrs: { type: 'text', autocomplete: 'section-login current-password', name: 'acct' }, value: 'A13' },
    { backendId: 14, tag: 'textarea', attrs: { name: 'password' }, value: 'T14' },
    { backendId: 15, tag: 'input', attrs: { type: 'text', name: 'confirm', 'data-bb-record-password': '' }, value: 'R15' },
    { backendId: 16, tag: 'input', attrs: { type: 'text', name: 'current_pass', id: 'field-16' }, value: 'S16' },
    { backendId: 17, tag: 'input', attrs: { type: 'password', name: 'legacy' }, value: 'S17' },
    { backendId: 18, tag: 'input', attrs: { type: 'text', name: 'nickname' }, value: 'N18' },
  ];
  const facts = decodeSnapshotFacts(snapshotOf(nodes));
  for (const id of [1, 2, 3, 4, 5, 6, 7, 13, 14, 15, 16, 17]) {
    assert.equal(facts.get(id).value, '********', 'backendNodeId=' + id);
    assert.equal(facts.get(id).sensitive, true, 'sensitive backendNodeId=' + id);
  }
  for (const [id, value] of [[8, 'P8'], [9, 'B9'], [10, 'PT10'], [11, 'E11'], [12, 'Q12'], [18, 'N18']]) {
    assert.equal(facts.get(id).value, value, 'backendNodeId=' + id);
    assert.equal(facts.get(id).sensitive, undefined, 'not sensitive backendNodeId=' + id);
  }
});

test('源码级守护：observe 节点 value 走 sensitiveField，read/extract 仍走 sensitiveField', () => {
  const graphFormat = readFileSync(new URL('../../extension/injected/parts/31-graph-format.part', import.meta.url), 'utf8');
  const extract = readFileSync(new URL('../../extension/injected/parts/70-extract.part', import.meta.url), 'utf8');
  assert.match(graphFormat, /const sensitive = sensitiveField\(el\);/);
  assert.match(graphFormat, /value: sensitive \? \(rawValue \? '\*{8}' : ''\) : truncate\(rawValue, TEXT_MAX\)/);
  assert.match(extract, /info\.value = sensitiveField\(el\) \? '\*{8}' : String\(el\.value/);
});
