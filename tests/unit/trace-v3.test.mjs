import test from 'node:test';
import assert from 'node:assert/strict';
import { buildTraceV3 } from '../../lib/trace-v3.mjs';

test('buildTraceV3 emits v3 envelope and before/after states', () => {
  const trace = buildTraceV3({
    id: 'r1',
    url: 'https://example.com/',
    title: 'Example',
    startedAt: 1700000000000,
    endedAt: 1700000005000,
    events: [
      { kind: 'click', seq: 1, ts: 1700000001000, selector: '#a', tag: 'button', text: 'Go', observation: 'button "Go" [@e1]' },
      { kind: 'input', seq: 2, ts: 1700000002000, selector: '#kw', tag: 'input', value: 'hello', observation: 'textbox "kw" [@e2]' },
    ],
    finalObservation: { text: 'button "Done" [@e3]', url: 'https://example.com/done', at: 1700000004000 },
  });
  assert.equal(trace.version, 3);
  assert.equal(trace.entry.start_url, 'https://example.com/');
  assert.equal(trace.steps.length, 2);
  assert.equal(trace.steps[0].op, 'click');
  assert.equal(trace.steps[0].at, new Date(1700000001000).toISOString());
  assert.equal(trace.states[0].at, new Date(1700000000000).toISOString());
  assert.equal(trace.steps[0].target.ref, undefined);
  assert.equal(trace.steps[0].target.role, 'button');
  assert.equal(trace.steps[0].target.name, 'Go');
  assert.equal(trace.steps[1].op, 'fill');
  assert.equal(trace.steps[1].commit, 'blur');
  assert.equal(trace.steps[0].state, 's1');
  assert.equal(trace.steps[0].result.state, 's2');
  assert.equal(trace.steps[1].state, 's2');
  assert.ok(trace.states.length >= 3);
  assert.equal(trace.steps[1].result.state, trace.states[trace.states.length - 1].id);
});

test('buildTraceV3 maps tab/window switch to switch_tab', () => {
  const trace = buildTraceV3({
    url: 'https://example.com/',
    events: [
      { kind: 'tab-switch', ts: 1, url: 'about:blank' },
      { kind: 'window-switch', ts: 2, url: 'about:blank' },
    ],
  });
  assert.deepEqual(trace.steps.map((step) => step.op), ['switch_tab', 'switch_tab']);
});

test('buildTraceV3 preserves per-step screenshot', () => {
  const trace = buildTraceV3({
    url: 'https://example.com/',
    events: [{ kind: 'click', seq: 1, ts: 1700000001000, selector: '#a', tag: 'button', screenshot: 'data:image/jpeg;base64,AAA' }],
  });
  assert.equal(trace.steps[0].screenshot, 'data:image/jpeg;base64,AAA');
});

test('buildTraceV3 marks redacted fill', () => {
  const trace = buildTraceV3({
    url: 'https://example.com/',
    events: [{ kind: 'input', seq: 1, ts: 1, tag: 'input', value: '***', sensitive: true }],
  });
  assert.equal(trace.steps[0].redacted, true);
  assert.equal(trace.steps[0].value, '***');
});

test('buildTraceV3：press 按事件顺序映射为 fill → press → click，保留 key/target/modifiers/expects_navigation', () => {
  const trace = buildTraceV3({
    url: 'https://example.com/',
    events: [
      { kind: 'input', seq: 1, ts: 1700000001000, selector: '#city', name: 'City', tag: 'input', value: 'New York', commit: 'enter' },
      { kind: 'press', seq: 2, ts: 1700000001100, key: 'Enter', selector: '#city', tag: 'input', name: 'City', expects_navigation: true },
      { kind: 'click', seq: 3, ts: 1700000001200, selector: '#go', tag: 'button', text: 'Search' },
      { kind: 'press', seq: 4, ts: 1700000001300, key: 'Escape', selector: '#city', tag: 'input', name: 'City', modifiers: ['shift', 'ctrl', 'bogus'] },
    ],
  });
  assert.deepEqual(trace.steps.map((step) => step.op), ['fill', 'press', 'click', 'press']);
  const enter = trace.steps[1];
  assert.equal(enter.key, 'Enter');
  assert.deepEqual(enter.target, { role: 'input', name: 'City', selector: '#city' });
  assert.equal(enter.expects_navigation, true);
  assert.equal(Object.prototype.hasOwnProperty.call(enter, 'modifiers'), false, 'modifiers 为空时不出现');
  assert.equal(enter.commit, undefined, 'press 不应带 fill 的 commit');
  const escape = trace.steps[3];
  assert.equal(escape.key, 'Escape');
  assert.deepEqual(escape.modifiers, ['ctrl', 'shift'], 'modifiers 只保留合法键并按固定顺序输出');
  assert.equal(Object.prototype.hasOwnProperty.call(escape, 'expects_navigation'), false, 'Escape 不标记导航');
});
