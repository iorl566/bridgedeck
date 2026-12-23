// 占位空编辑器：占位 widget/占位图/单个尾随 br 归一化为空；段落内 caret 接受（site S7 / global A11）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const source = readFileSync(new URL('../../extension/injected/page-lib.js', import.meta.url), 'utf8');

function pickBlock(blockName, returnExpression) {
  const block = source.match(new RegExp('// <' + blockName + '>([\\s\\S]*?)// </' + blockName + '>'));
  assert.ok(block, 'page-lib 缺少 <' + blockName + '> 标记块');
  return new Function(block[1] + '\nreturn ' + returnExpression + ';')();
}

const { editorEmptyFacts } = pickBlock('editor-empty', '{ editorEmptyFacts }');
const { caretAcceptedFacts } = pickBlock('editor-caret', '{ caretAcceptedFacts }');

test('富文本空态：占位 widget/占位图 归一化为空，容忍单个尾随 br', () => {
  const decorated = editorEmptyFacts({ text: '', images: 0, breaks: 1, decorated: true });
  assert.deepEqual(decorated, { empty: true, decorated: true, reason: 'editor-empty-decorated' });
  assert.equal(editorEmptyFacts({ text: '', images: 0, breaks: 1 }).empty, true);
  assert.equal(editorEmptyFacts({ text: '   ', images: 0, breaks: 0 }).empty, true);
  assert.equal(editorEmptyFacts({ text: 'hello' }).empty, false);
  assert.equal(editorEmptyFacts({ text: 'hello' }).reason, 'editor-not-empty');
  assert.equal(editorEmptyFacts(null).empty, true);
});

test('非空文本 / 真实图片 / 多个 br 仍拒绝为空', () => {
  assert.equal(editorEmptyFacts({ text: 'draft', images: 0, breaks: 0 }).reason, 'editor-not-empty');
  assert.equal(editorEmptyFacts({ text: '', images: 1, breaks: 0 }).reason, 'editor-image');
  assert.equal(editorEmptyFacts({ text: '', images: 0, breaks: 2 }).reason, 'editor-multiple-breaks');
  // 空文本 + 一个 br + 占位装饰仍然是可填写的空编辑器。
  assert.equal(editorEmptyFacts({ text: '', images: 0, breaks: 1, decorated: true }).empty, true);
});

test('段落内占位段落归一化 caret 接受', () => {
  const textNode = { nodeType: 3 };
  const paragraph = { nodeType: 1, firstChild: textNode, contains: (node) => node === textNode };
  const editor = { nodeType: 1, firstChild: paragraph, contains: (node) => node === editor || node === paragraph || node === textNode };
  const decoratedEmpty = editorEmptyFacts({ text: '', images: 0, breaks: 0, decorated: true });
  assert.deepEqual(
    caretAcceptedFacts(decoratedEmpty, { isCollapsed: true, anchorNode: textNode }, editor),
    { accepted: true, reason: 'caret-accepted' },
  );
  // 空段落本身作为 anchorNode（collapse 到段落末尾）也可接受。
  assert.equal(caretAcceptedFacts(decoratedEmpty, { isCollapsed: true, anchorNode: paragraph }, editor).accepted, true);
  // caret 落在编辑器根（占位段落之外）不是占位段落能接受的落点。
  assert.equal(caretAcceptedFacts(decoratedEmpty, { isCollapsed: true, anchorNode: editor }, editor).reason, 'caret-outside-paragraph');
  // 非占位段落空编辑器只要求 caret 在编辑器内。
  const plainEmpty = editorEmptyFacts({ text: '', images: 0, breaks: 0, decorated: false });
  assert.equal(caretAcceptedFacts(plainEmpty, { isCollapsed: true, anchorNode: editor }, editor).accepted, true);
});

test('非空 / 图片 / 多 br / caret 非折叠或越界仍拒绝 caret', () => {
  const editor = { contains: () => true, firstChild: null };
  const nonEmpty = editorEmptyFacts({ text: 'draft', images: 0, breaks: 0 });
  assert.equal(caretAcceptedFacts(nonEmpty, { isCollapsed: true, anchorNode: editor }, editor).reason, 'editor-not-empty');
  const image = editorEmptyFacts({ text: '', images: 1, breaks: 0 });
  assert.equal(caretAcceptedFacts(image, { isCollapsed: true, anchorNode: editor }, editor).reason, 'editor-image');
  const breaks = editorEmptyFacts({ text: '', images: 0, breaks: 2 });
  assert.equal(caretAcceptedFacts(breaks, { isCollapsed: true, anchorNode: editor }, editor).reason, 'editor-multiple-breaks');
  const empty = editorEmptyFacts({ text: '', images: 0, breaks: 0, decorated: false });
  assert.equal(caretAcceptedFacts(empty, { isCollapsed: false, anchorNode: editor }, editor).reason, 'caret-not-collapsed');
  assert.equal(caretAcceptedFacts(empty, null, editor).reason, 'no-selection');
  assert.equal(caretAcceptedFacts(empty, { isCollapsed: true, anchorNode: {} }, { contains: () => false }).reason, 'caret-outside-editor');
});

test('fill-focus 的清空决策与 fill-verify 读回共用同一空态归一化', () => {
  assert.match(source, /function fillEmptyStateOf\(/);
  assert.match(source, /function fillCaretStateOf\(/);
  assert.match(source, /function placeEditorCaret\(/);
  const fast = source.slice(source.indexOf('function fillFastTarget'), source.indexOf('function normalizeFillExpected'));
  assert.match(fast, /const emptyState = fillEmptyStateOf\(el\)/);
  assert.match(fast, /hadValue: emptyState\.empty !== true/);
  assert.match(fast, /placeEditorCaret\(el, emptyState\)/);
  assert.match(fast, /caretAccepted: caret\.accepted/);
  const verify = source.slice(source.indexOf('function fillVerify'), source.indexOf('function assertRowAnchor'));
  assert.match(verify, /const emptyState = el \? fillEmptyStateOf\(el\) : null/);
  assert.match(verify, /editorEmpty: emptyState\.empty === true/);
  // 归一化与 30-resolve 的 editableNormalizedText 共用同一套占位判定，不依赖具体编辑器类名。
  assert.match(source, /function editorPlaceholderNode\(/);
  assert.match(source, /querySelectorAll\('\[contenteditable="false"\], img'\)/);
  assert.match(source, /function decoratedEditorParagraphOf\(/);
  assert.doesNotMatch(source, new RegExp(['Prose', 'Mirror'].join('')));
});
