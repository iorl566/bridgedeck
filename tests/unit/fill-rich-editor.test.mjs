// B#17 Draft.js 富文本 fill 与 B#20 编辑宿主：value-aware 规划、空值删除、选区替换、页面库命令接线。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  classifyFillControl,
  fillPlanFields,
  fillVerifyTargets,
  planFillSteps,
} from '../../extension/src/tools/fill-verify.js';

const read = (rel) => readFileSync(new URL('../../' + rel, import.meta.url), 'utf8');
const fillActions = read('extension/src/tools/fill-actions.js');
const keyFillPart = read('extension/injected/parts/51-key-fill.part');
const closePart = read('extension/injected/parts/99-close.part');
const visualPart = read('extension/injected/parts/50-visual.part');

test('空值 + 本就有值：只清空、不 insertText（富文本 editor-delete / 原生 native-clear）', () => {
  const rich = planFillSteps({ textLike: true, tag: 'div', isContentEditable: true, hadValue: true, value: '' });
  assert.deepEqual(rich.steps, ['focus', 'clear']);
  assert.equal(rich.step_count, 2);
  assert.equal(rich.needs_clear, true);
  assert.equal(rich.clear_via, 'editor-delete');
  assert.equal(rich.insert_text_calls, 0);
  assert.equal(rich.reason, 'contenteditable-clear');
  assert.deepEqual(rich.step_evidence.map((item) => item.via), ['element-focus', 'page-lib:fill-clear-editor']);
  assert.equal(fillPlanFields(rich).fill_clear_via, 'editor-delete');

  const native = planFillSteps({ textLike: true, tag: 'input', inputType: 'text', hadValue: true, value: '' });
  assert.deepEqual(native.steps, ['focus', 'clear']);
  assert.equal(native.clear_via, 'native-clear');
  assert.equal(native.insert_text_calls, 0);
  assert.deepEqual(native.step_evidence.map((item) => item.via), ['element-focus', 'page-lib:fill-clear-native']);
});

test('空值 + 本就为空：不清空、不写入（先判空）；空值 --no-clear 只聚焦', () => {
  for (const facts of [
    { textLike: true, tag: 'div', isContentEditable: true, hadValue: false, value: '' },
    { textLike: true, tag: 'input', inputType: 'text', hadValue: false, value: '' },
  ]) {
    const plan = planFillSteps(facts);
    assert.deepEqual(plan.steps, ['focus'], facts.tag + ' steps');
    assert.equal(plan.needs_clear, false, facts.tag + ' needs_clear');
    assert.equal(plan.insert_text_calls, 0, facts.tag + ' insert_text_calls');
    assert.equal(plan.clear_via, null);
    assert.equal(plan.reason, 'already-empty');
  }
  const appendEmpty = planFillSteps({ textLike: true, tag: 'input', hadValue: true, noClear: true, value: '' });
  assert.deepEqual(appendEmpty.steps, ['focus']);
  assert.equal(appendEmpty.insert_text_calls, 0);
  assert.equal(appendEmpty.needs_clear, false);
});

test('富文本非空覆盖：整段选中（editor-select）+ 一次 insertText，不再 Ctrl+A 清空', () => {
  const plan = planFillSteps({ textLike: true, tag: 'div', isContentEditable: true, hadValue: true, value: 'bye' });
  assert.deepEqual(plan.steps, ['focus', 'clear', 'insert']);
  assert.equal(plan.step_count, 3);
  assert.equal(plan.needs_clear, true);
  assert.equal(plan.clear_via, 'editor-select');
  assert.equal(plan.insert_text_calls, 1);
  assert.equal(plan.reason, 'contenteditable-replace');
  assert.deepEqual(plan.step_evidence.map((item) => item.via), ['element-focus', 'page-lib:fill-select-contents', 'cdp-insertText']);
  assert.equal(fillPlanFields(plan).fill_clear_via, 'editor-select');
});

test('空富文本首次填写：focus→insert，不清空也不选全（先判空）', () => {
  const plan = planFillSteps({ textLike: true, tag: 'div', isContentEditable: true, hadValue: false, value: 'hello' });
  assert.deepEqual(plan.steps, ['focus', 'insert']);
  assert.equal(plan.needs_clear, false);
  assert.equal(plan.clear_via, null);
  assert.equal(plan.insert_text_calls, 1);
  assert.equal(plan.reason, 'editor-empty');
  assert.deepEqual(plan.step_evidence.map((item) => item.via), ['element-focus', 'cdp-insertText']);
});

test('--no-clear 追加与原生输入框规划保持既有语义（value-aware）', () => {
  const append = planFillSteps({ textLike: true, tag: 'input', hadValue: true, noClear: true, value: ' more' });
  assert.deepEqual(append.steps, ['focus', 'insert']);
  assert.equal(append.needs_clear, false);
  assert.equal(append.insert_text_calls, 1);
  assert.equal(append.reason, 'no-clear');

  const emptyNative = planFillSteps({ textLike: true, tag: 'input', hadValue: false, value: 'x' });
  assert.deepEqual(emptyNative.steps, ['insert']);
  assert.equal(emptyNative.step_count, 1);

  const existingNative = planFillSteps({ textLike: true, tag: 'input', hadValue: true, value: 'x' });
  assert.deepEqual(existingNative.steps, ['focus', 'clear', 'insert']);
  assert.equal(existingNative.clear_via, 'page-select', '原生非空替换保留 select + insertText');
  assert.deepEqual(existingNative.step_evidence.map((item) => item.via), ['element-focus', 'page-select', 'cdp-insertText']);
});

test('向后兼容：不传 value 时保持 0.6 旧规划（旧夹具/调用方不变）', () => {
  const rich = planFillSteps({ textLike: true, tag: 'div', isContentEditable: true, hadValue: true });
  assert.deepEqual(rich.steps, ['focus', 'clear', 'insert']);
  assert.equal(rich.clear_via, 'keyboard');
  assert.deepEqual(rich.step_evidence.map((item) => item.via), ['element-focus', 'keyboard:Control+a', 'cdp-insertText']);

  const richEmpty = planFillSteps({ textLike: true, tag: 'div', hadValue: false });
  assert.deepEqual(richEmpty.steps, ['focus', 'clear', 'insert'], '旧调用方仍按 3 步处理富文本');
  assert.equal(richEmpty.clear_via, 'keyboard');

  const empty = planFillSteps({ textLike: true, tag: 'input', hadValue: false });
  assert.deepEqual(empty.step_evidence, [{ step: 'insert', via: 'cdp-insertText' }]);
  // classifyFillControl 对外语义不变。
  assert.equal(classifyFillControl({ tag: 'div', isContentEditable: true, textLike: true }).clearVia, 'keyboard');
});

test('目标构造携带 frameId（iframe 目标不错帧）', () => {
  assert.deepEqual(fillVerifyTargets({ ref: '@e3', frameId: 7 }), { ref: '@e3', frameId: 7 });
  assert.deepEqual(fillVerifyTargets({ selector: '#x' }), { selector: '#x' });
  assert.deepEqual(fillVerifyTargets({ ref: '@e3', frameId: null }), { ref: '@e3' });
});

test('扩展 fill 路径接线：frameId 贯通、页面库命令、值感知规划、降级回退顺序', () => {
  // fill-focus / fill-verify / point / select / node-signature 都带 frameOf(params)
  assert.match(fillActions, /function frameOf\(params\)/, '缺少 frameOf');
  assert.match(fillActions, /readFillFocus\(tabId, focusArgs, frameId\)/);
  assert.match(fillActions, /execPage\(tabId, 'fill-verify', \{ \.\.\.target, expected \}, frameId\)/);
  assert.match(fillActions, /appendBase \+ value/, '--no-clear 追加的期望值应是“写入前文本 + 新值”');
  assert.match(fillActions, /execPage\(tabId, 'point', target, frameId\)/, 'trusted 回退没有按 frame 解析目标');
  assert.doesNotMatch(fillActions, /trustedFocusPoint\(/, '不再吞掉目标解析错误');
  assert.match(fillActions, /fill-select-contents/);
  assert.match(fillActions, /fill-clear-editor/);
  assert.match(fillActions, /fill-clear-native/);
  assert.match(fillActions, /planFillSteps\(\{[\s\S]{0,280}value,/, '快路径规划没有传入 value');
  assert.match(fillActions, /hasFocus === false/, '没有消费 fill-focus 的 hasFocus');
  assert.match(fillActions, /flushBackgroundFocus/, '缺少后台焦点冲刷');
  assert.match(fillActions, /selection-not-covered/, '选区未覆盖全部内容时没有停止输入');
  assert.match(fillActions, /'E_STALE_REF'/, '目标解析错误应原样暴露');
  assert.match(fillActions, /isContentEditable && prep\.hadValue !== true && prep\.caretAccepted === false/, '空富文本 caret 不可接受时应回退（非空替换由选区校验）');
  assert.match(fillActions, /prep\.before/, '--no-clear 追加期望值需要 prep.before');
  assert.match(keyFillPart, /beforeField/, 'fill-focus 没有带回写入前文本（敏感字段除外）');
  assert.match(fillActions, /function trustedFill\(params, fallback, tx\)[\s\S]*?if \(!prep \|\| prep\.textLike !== true\) return fallback\(params\)/, '回退路径没有重读目标事实');

  // 页面库：新命令与 fill-focus 语义
  assert.match(keyFillPart, /function fillSelectContents\(/);
  assert.match(keyFillPart, /function fillClearEditor\(/);
  assert.match(keyFillPart, /function fillClearNative\(/);
  assert.match(keyFillPart, /execCommand\('delete'\)/);
  assert.match(keyFillPart, /const idleBody = el === doc\.body/, 'fill-focus 缺少 idleBody 判定');
  assert.match(keyFillPart, /hasFocus: hasFocus\(\)/, 'fill-focus 没有回报 hasFocus');
  assert.match(keyFillPart, /parentElement\.isContentEditable === true/, 'fill-focus 缺少编辑宿主判定');
  assert.match(keyFillPart, /placeEditorCaretAtEnd\(el\)/, '--no-clear 富文本追加没有把 caret 放到末尾');
  assert.match(keyFillPart, /setSelectionRange\(end, end\)/, '--no-clear 原生追加没有把 caret 放到末尾');
  assert.match(keyFillPart, /fillSelectContents[\s\S]*?coversContents/, 'fill-select-contents 没有校验选区覆盖');
  assert.match(closePart, /case 'fill-select-contents':/);
  assert.match(closePart, /case 'fill-clear-editor':[\s\S]*?await fillClearEditor\(input\)/, 'handle 必须 await 异步清空');
  assert.match(closePart, /case 'fill-clear-native':/);

  // 合成 fill：contenteditable 走选区 + execCommand，不再直接 textContent=（仅极端环境回退）
  assert.match(visualPart, /doc\.execCommand\('insertText'/, '合成 fill 没有走编辑管线');
  assert.match(visualPart, /doc\.execCommand\('delete'\)/, '合成 fill 清空没有走 delete');
  assert.match(visualPart, /target not editable|编辑宿主/, '合成 fill 没有编辑宿主校验');
  assert.match(visualPart, /text-content-fallback/, '缺少 execCommand 不可用时的显式回退证据');
});
