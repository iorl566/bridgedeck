// tests/browser/record-autocomplete.js —— 真实 Chromium DOM 夹具。
//
// 真实加载 extension/content/record-capture.js，用真实 DOM 事件（focusin/click/mousedown/
// keydown/change/focusout）重放 autocomplete/combobox 场景；录制事件再交给
// lib/trace-v3.mjs（record export 的消费方）验证 fill/press/click 步骤顺序与值。
import {
  RECORD_AUTOCOMPLETE_SCENARIOS,
  fixtureContext,
  recordedSteps,
  traceStepsFromExpected,
  describeSteps,
} from './record-autocomplete.fixtures.js';
import { buildTraceV3 } from '/lib/trace-v3.mjs';

const fail = (message) => { throw new Error(message); };
const assert = (value, message) => { if (!value) fail(message); };
const fixture = document.getElementById('fixture');
const messages = window.__recordMessages;
const controller = window.__bb_record_capture;
assert(controller && typeof controller.start === 'function' && typeof controller.stop === 'function', 'content recorder 未挂载');
// stop() 会把 window.__bb_record_capture 换掉；保留原始 start/stop 引用供多场景复用。
const startRecorder = controller.start;
const stopRecorder = controller.stop;

const same = (actual, expected) => JSON.stringify(actual) === JSON.stringify(expected);

async function runAction(ctx, action) {
  const { field, go, options } = ctx;
  switch (action.type) {
    case 'clickField': {
      field.focus();
      field.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      break;
    }
    case 'type': {
      for (const char of String(action.text || '')) {
        field.value = String(field.value || '') + char;
        field.dispatchEvent(new Event('input', { bubbles: true }));
      }
      break;
    }
    case 'mousedownOption': {
      const event = new MouseEvent('mousedown', { bubbles: true, cancelable: true, button: 0 });
      options[action.index].dispatchEvent(event);
      // 合成 mousedown 不会触发浏览器默认的焦点切换；未被 preventDefault 时手动模拟失焦。
      if (!event.defaultPrevented) {
        if (document.activeElement === field) field.blur();
        else field.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
      }
      break;
    }
    case 'clickOption': {
      options[action.index].dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      break;
    }
    case 'key': {
      const mods = new Set(action.modifiers || []);
      field.dispatchEvent(new KeyboardEvent('keydown', {
        key: action.key,
        bubbles: true,
        cancelable: true,
        altKey: mods.has('alt'),
        ctrlKey: mods.has('ctrl'),
        metaKey: mods.has('meta'),
        shiftKey: mods.has('shift'),
      }));
      break;
    }
    case 'tab': {
      field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true, cancelable: true }));
      if (action.changed) field.dispatchEvent(new Event('change', { bubbles: true }));
      field.dispatchEvent(new FocusEvent('focusout', { bubbles: true }));
      if (document.activeElement === field) field.blur();
      break;
    }
    case 'clickGo': {
      go.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      break;
    }
    default:
      fail('未知动作：' + action.type);
  }
  // 让 0ms 延迟提交/微任务有机会执行。
  await new Promise((resolve) => setTimeout(resolve, 0));
}

async function run() {
  let assertions = 0;
  for (const scenario of RECORD_AUTOCOMPLETE_SCENARIOS) {
    fixture.innerHTML = scenario.markup;
    const ctx = fixtureContext(fixture);
    assert(ctx.field && ctx.go, scenario.name + '：夹具缺少 #field/#go');
    scenario.setup(ctx);
    messages.length = 0;
    const started = startRecorder({ documentId: 'doc-autocomplete-browser' });
    assert(started && started.ok === true, scenario.name + '：录制未启动 ' + JSON.stringify(started));
    try {
      for (const action of scenario.actions) await runAction(ctx, action);
    } finally {
      stopRecorder();
    }
    const events = messages
      .filter((message) => message && message.type === 'bb.ops.event')
      .map(({ type, ...event }) => event);
    assert(messages.every((message) => message && message.type === 'bb.ops.event'), scenario.name + '：信封 type 被覆盖');
    assert(events.every((event) => event.documentId === 'doc-autocomplete-browser'), scenario.name + '：事件缺 documentId');

    const actual = recordedSteps(events);
    assert(same(actual, scenario.expected), scenario.name + '：步骤不一致 ' + describeSteps(actual, scenario.expected));
    assertions += 1;
    for (const event of events.filter((item) => item.kind === 'input')) {
      assert(typeof event.value === 'string', scenario.name + '：fill 缺 value');
      assert(['blur', 'enter', 'suggestion'].includes(event.commit), scenario.name + '：fill 缺 commit');
    }
    for (let index = 1; index < events.length; index += 1) {
      assert(events[index].seq > events[index - 1].seq, scenario.name + '：seq 未严格递增 ' + JSON.stringify(events.map((item) => item.seq)));
    }

    const trace = buildTraceV3({
      url: 'https://a.test/form',
      startedAt: 1700000000000,
      endedAt: 1700000001000,
      events,
    });
    const traceSteps = trace.steps.map((step) => (
      step.op === 'fill'
        ? ['fill', step.value]
        : (step.op === 'press' ? ['press', step.key] : [step.op, step.target && step.target.name])
    ));
    const expectedTrace = traceStepsFromExpected(scenario.expected);
    assert(same(traceSteps, expectedTrace), scenario.name + '：trace-v3 步骤不一致 ' + describeSteps(traceSteps, expectedTrace));
    assertions += 1;
    fixture.innerHTML = '';
  }
  return assertions;
}

run().then((assertions) => {
  document.title = 'RECORD_AUTOCOMPLETE_OK:' + assertions;
}).catch((error) => {
  const text = String((error && error.message) || error).replace(/[\r\n]+/g, ' ').slice(0, 240);
  document.title = 'RECORD_AUTOCOMPLETE_FAIL:' + text;
  const detail = document.createElement('pre');
  detail.id = 'record-autocomplete-error';
  detail.textContent = String((error && error.stack) || error);
  document.body.appendChild(detail);
});
