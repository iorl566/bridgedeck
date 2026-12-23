// tests/unit/record-autocomplete-runtime.test.mjs —— 录制事件运行时链路（bridge → record-events）。
//
// 验证真实 wire 形状（信封 type=bb.ops.event + inputType + commit + press）经 handleRecordEvent：
// - 生成 fill / press（action）步骤，不因新增 inputType/commit/key 触发 step 问题；
// - 选项 click 作为单独 click 步骤保留，不与 fill 合并/丢弃；
// - 严格重复投递仍按原规则去重；press 按 key 区分且不与 fill/click 合并。
import test from 'node:test';
import assert from 'node:assert/strict';

globalThis.chrome = {
  runtime: {
    onConnect: { addListener() {} },
    onMessage: { addListener() {} },
    sendMessage: async () => ({}),
  },
  storage: {
    local: { get: async () => ({}), set: async () => {} },
    session: { get: async () => ({}), set: async () => {} },
  },
  tabs: { query: async () => [], get: async () => ({ id: 1 }) },
  scripting: { executeScript: async () => [] },
};

const {
  handleRecordEvent,
  normalizeRecordEvent,
  recordStepSnapshot,
  forgetRecordStepState,
} = await import('../../extension/src/record-events.js');

const AT = 1_700_000_000_000;
const sender = (tabId, documentId) => ({ tab: { id: tabId }, frameId: 0, documentId });

/** content/record-capture.js 或 ops.js 注入式 recorder 实际发出的消息形状。 */
function wireEvent(overrides = {}) {
  return {
    type: 'bb.ops.event',
    kind: 'input',
    seq: 1,
    ts: AT,
    url: 'https://a.test/form',
    documentId: 'doc-autocomplete-rt',
    frameUrl: 'https://a.test/form',
    selector: '#city',
    tag: 'input',
    inputType: 'text',
    role: 'textbox',
    name: 'City',
    value: 'New York',
    commit: 'suggestion',
    ...overrides,
  };
}

test('normalizeRecordEvent：input 的信封 type 还原为控件类型，inputType 不落库', () => {
  const { tabId, event } = normalizeRecordEvent(
    wireEvent({ documentId: 'doc-norm', inputType: 'password', value: '********', commit: 'blur' }),
    sender(301, 'doc-norm'),
  );
  assert.equal(tabId, 301);
  assert.equal(event.type, 'password', 'event.type 应还原为 inputType');
  assert.equal(Object.prototype.hasOwnProperty.call(event, 'inputType'), false, 'inputType 不应留在事件里');
  assert.equal(event.boundary.documentId, 'doc-norm');
  assert.equal(event.boundary.frameId, 0);
  assert.equal(event.documentId, 'doc-norm');
  assert.equal(event.frameUrl, 'https://a.test/form');

  const click = normalizeRecordEvent(
    { type: 'bb.ops.event', kind: 'click', seq: 2, selector: '#go', name: 'Search' },
    sender(301, 'doc-norm'),
  );
  assert.equal(click.tabId, 301);
  assert.equal(click.event.kind, 'click');
  assert.equal(click.event.documentId, 'doc-norm');
  assert.equal(click.event.frameId, 0);
  assert.equal(normalizeRecordEvent(wireEvent(), { frameId: 0 }).tabId, null);
});

test('运行时：suggestion fill 生成 fill 步骤，选项 click 作为独立步骤保留', () => {
  const tab = 201;
  const doc = sender(tab, 'doc-autocomplete-rt');
  assert.equal(handleRecordEvent(wireEvent(), doc), true);
  assert.equal(handleRecordEvent(wireEvent({
    kind: 'click',
    seq: 2,
    ts: AT + 10,
    selector: '#menu > li:nth-of-type(1)',
    tag: 'li',
    role: '',
    name: 'New York',
    text: 'New York',
    inputType: undefined,
    value: undefined,
    commit: undefined,
  }), doc), true);
  const snapshot = recordStepSnapshot(tab);
  assert.equal(snapshot.index, 2, '应生成 2 个步骤');
  assert.equal(snapshot.kinds.action, 2);
  assert.equal(snapshot.issues, 0, 'inputType/commit 不应触发 step 校验问题');
  assert.equal(snapshot.duplicates, 0);
  assert.equal(snapshot.merged, 0);
  forgetRecordStepState(tab);
});

test('运行时：chip 场景的 fill → 选项 click → Search click 顺序保持', () => {
  const tab = 202;
  const doc = sender(tab, 'doc-autocomplete-rt');
  handleRecordEvent(wireEvent({ seq: 1, value: 'new', commit: 'suggestion' }), doc);
  handleRecordEvent(wireEvent({
    kind: 'click', seq: 2, ts: AT + 5, selector: '#menu > div:nth-of-type(1)', tag: 'div',
    role: 'option', name: 'New York', text: 'New York', inputType: undefined, value: undefined, commit: undefined,
  }), doc);
  handleRecordEvent(wireEvent({
    kind: 'click', seq: 3, ts: AT + 10, selector: '#go', tag: 'button', role: 'button',
    name: 'Search', text: 'Search', inputType: undefined, value: undefined, commit: undefined,
  }), doc);
  const snapshot = recordStepSnapshot(tab);
  assert.equal(snapshot.index, 3);
  assert.equal(snapshot.kinds.action, 3);
  assert.equal(snapshot.merged, 0, '不同动作不应被多源合并');
  forgetRecordStepState(tab);
});

test('运行时：带 commit 的 fill 进入 branch 采样（recordProgram/graph/exec）不报错', () => {
  const tab = 204;
  const doc = sender(tab, 'doc-autocomplete-rt');
  handleRecordEvent(wireEvent(), doc);
  handleRecordEvent(wireEvent({
    kind: 'navigate', seq: 2, ts: AT + 500, url: 'https://a.test/next',
    selector: undefined, tag: undefined, role: undefined, name: undefined,
    inputType: undefined, value: undefined, commit: undefined,
  }), doc);
  const snapshot = recordStepSnapshot(tab);
  assert.ok(snapshot.program, 'branch 边界应生成程序摘要');
  assert.equal(snapshot.program.steps, 2);
  assert.equal(snapshot.issues, 0);
  assert.ok(snapshot.graph, '应生成 step 图摘要');
  assert.ok(snapshot.exec, '应生成 dry-run 摘要');
  assert.equal(snapshot.duplicates, 0);
  forgetRecordStepState(tab);
});

test('运行时：严格重复的 wire fill（同 document+seq+签名）仍被去重', () => {
  const tab = 203;
  const doc = sender(tab, 'doc-autocomplete-rt');
  handleRecordEvent(wireEvent(), doc);
  handleRecordEvent(wireEvent({ ts: AT + 5, frameUrl: 'https://a.test/form?retransmit=1' }), doc);
  const snapshot = recordStepSnapshot(tab);
  assert.equal(snapshot.index, 1, '重复事件不占用 step 序号');
  assert.equal(snapshot.duplicates, 1);
  forgetRecordStepState(tab);
});

/** press 的 wire 形状：key + modifiers + 目标字段 + Enter 的 expects_navigation。 */
function pressEvent(overrides = {}) {
  return wireEvent({
    kind: 'press',
    seq: 1,
    ts: AT,
    selector: '#city',
    tag: 'input',
    role: 'textbox',
    name: 'City',
    inputType: undefined,
    value: undefined,
    commit: undefined,
    key: 'Enter',
    expects_navigation: true,
    ...overrides,
  });
}

test('normalizeRecordEvent：press 保留 key/modifiers/expects_navigation 与目标', () => {
  const { tabId, event } = normalizeRecordEvent(
    pressEvent({ seq: 7, key: 'Escape', expects_navigation: undefined, modifiers: ['shift', 'ctrl'] }),
    sender(302, 'doc-press-norm'),
  );
  assert.equal(tabId, 302);
  assert.equal(event.kind, 'press');
  assert.equal(event.key, 'Escape');
  assert.deepEqual(event.modifiers, ['shift', 'ctrl']);
  assert.equal(event.expects_navigation, undefined, 'Escape 不带 expects_navigation');
  assert.equal(event.selector, '#city');
  assert.equal(event.documentId, 'doc-autocomplete-rt');
  assert.equal(event.boundary.documentId, 'doc-autocomplete-rt');

  const enter = normalizeRecordEvent(pressEvent({ seq: 8 }), sender(302, 'doc-press-norm')).event;
  assert.equal(enter.key, 'Enter');
  assert.equal(enter.expects_navigation, true);
  assert.equal(enter.inputType, undefined, 'press 不应带 inputType');
});

test('运行时：press 归一化为 action/press 步骤；key 不同不合并，fill/click 不与其合并', () => {
  const tab = 205;
  const doc = sender(tab, 'doc-press-rt');
  assert.equal(handleRecordEvent(pressEvent({ seq: 1 }), doc), true);
  assert.equal(handleRecordEvent(pressEvent({ seq: 2, ts: AT + 5, key: 'Escape', expects_navigation: undefined }), doc), true);
  assert.equal(handleRecordEvent(wireEvent({ seq: 3, ts: AT + 10, inputType: 'text', value: 'hello', commit: 'enter' }), doc), true);
  assert.equal(handleRecordEvent(wireEvent({
    kind: 'click', seq: 4, ts: AT + 15, selector: '#go', tag: 'button', role: 'button',
    name: 'Search', text: 'Search', inputType: undefined, value: undefined, commit: undefined,
  }), doc), true);
  const snapshot = recordStepSnapshot(tab);
  assert.equal(snapshot.index, 4, 'Enter/Escape/fill/click 应各自成步');
  assert.equal(snapshot.kinds.action, 4);
  assert.equal(snapshot.issues, 0, 'press 字段不应触发 step 校验问题');
  assert.equal(snapshot.duplicates, 0);
  assert.equal(snapshot.merged, 0, 'press 不得与 fill/click 或不同 key 合并');
  forgetRecordStepState(tab);
});

test('运行时：严格重复的 wire press（同 document+seq+key）被去重', () => {
  const tab = 206;
  const doc = sender(tab, 'doc-press-dup');
  handleRecordEvent(pressEvent({ seq: 1 }), doc);
  handleRecordEvent(pressEvent({ seq: 1, ts: AT + 5, frameUrl: 'https://a.test/form?retransmit=1' }), doc);
  let snapshot = recordStepSnapshot(tab);
  assert.equal(snapshot.index, 1, '重复 press 不占用 step 序号');
  assert.equal(snapshot.duplicates, 1);
  forgetRecordStepState(tab);

  // 同目标不同 key 不是重复：Enter 与 Escape 各成一步。
  handleRecordEvent(pressEvent({ seq: 1 }), doc);
  handleRecordEvent(pressEvent({ seq: 1, ts: AT, key: 'Escape', expects_navigation: undefined }), doc);
  snapshot = recordStepSnapshot(tab);
  assert.equal(snapshot.index, 2, '不同 key 应各自成步（签名纳入 key）');
  assert.equal(snapshot.duplicates, 0);
  forgetRecordStepState(tab);
});
