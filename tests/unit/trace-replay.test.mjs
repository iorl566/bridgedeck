// tests/unit/trace-replay.test.mjs —— replay CLI 的 Trace v3 → plan steps 转换（纯函数）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { normalizeTraceSteps, summarizeReplayPlan } from '../../cli/lib/trace-replay.mjs';
import { buildTraceV3 } from '../../lib/trace-v3.mjs';

test('trace-replay：只保留 action/observe/wait 并回填 target', () => {
  const trace = {
    version: 3,
    steps: [
      { kind: 'action', method: 'click', params: { selector: '#btn' } },
      { kind: 'observe', method: 'observe', params: {} },
      { kind: 'wait', method: 'wait-ms', params: { ms: 100 } },
      { kind: 'human-gate', method: 'request-help', params: {} },
      { method: 'fill', target: { selector: '#kw' }, params: { value: 'x' } },
    ],
  };
  const { steps, skipped } = normalizeTraceSteps(trace);
  assert.equal(steps.length, 4);
  assert.equal(skipped.length, 1);
  assert.equal(skipped[0].kind, 'human-gate');
  assert.equal(steps[3].params.selector, '#kw');
  assert.equal(steps[3].params.value, 'x');
});

test('trace-replay：接受 steps 数组并拒绝缺 steps 的输入', () => {
  const normalized = normalizeTraceSteps([{ method: 'click', params: {} }]);
  assert.equal(normalized.steps.length, 1);
  assert.throws(() => normalizeTraceSteps({ version: 3 }), /缺少 steps/);
});

test('trace-replay：Trace v3（op 形状）映射 click/fill/press/select，敏感/缺目标/切换标签页跳过', () => {
  const trace = buildTraceV3({
    id: 'r1',
    url: 'https://a.test/',
    title: 'A',
    startedAt: 1700000000000,
    endedAt: 1700000009000,
    events: [
      { kind: 'click', seq: 1, ts: 1700000001000, selector: '#go', tag: 'button', text: 'Go' },
      { kind: 'input', seq: 2, ts: 1700000002000, selector: '#kw', tag: 'input', value: 'hello', commit: 'enter' },
      { kind: 'press', seq: 3, ts: 1700000003000, key: 'Enter', selector: '#kw', tag: 'input', modifiers: ['shift'], expects_navigation: true },
      { kind: 'select', seq: 4, ts: 1700000004000, selector: '#city', tag: 'select', value: 'ny' },
      { kind: 'input', seq: 5, ts: 1700000005000, selector: '#pw', tag: 'input', value: '********', sensitive: true },
      { kind: 'press', seq: 6, ts: 1700000006000, key: 'Enter', tag: 'body' },
      { kind: 'tab-switch', seq: 7, ts: 1700000007000, url: 'https://b.test/' },
    ],
  });
  const { steps, skipped } = normalizeTraceSteps(trace);
  assert.deepEqual(steps.map((s) => s.method), ['click', 'fill', 'press', 'select']);
  assert.equal(steps[0].params.selector, '#go');
  assert.equal(steps[1].params.selector, '#kw');
  assert.equal(steps[1].params.value, 'hello');
  assert.equal(steps[2].params.selector, '#kw');
  assert.equal(steps[2].params.key, 'Enter');
  assert.deepEqual(steps[2].params.modifiers, ['shift']);
  assert.equal(steps[3].params.selector, '#city');
  assert.equal(steps[3].params.value, 'ny');
  assert.equal(skipped.length, 3, '敏感字段 / 缺目标 press / 切换标签页应跳过：' + JSON.stringify(skipped));
  assert.ok(skipped.some((item) => item.kind === 'fill' && /敏感字段/.test(item.reason)));
  assert.ok(skipped.some((item) => item.kind === 'press' && /缺少可回放目标/.test(item.reason)));
  assert.ok(skipped.some((item) => item.kind === 'switch_tab' && /切换标签页/.test(item.reason)));
});

test('trace-replay：Trace v3 仅文本名的 click 用 text 回放；prefer ref 优先于 selector', () => {
  const steps = normalizeTraceSteps({
    version: 3,
    steps: [
      { op: 'click', target: { ref: '@e3', selector: '#a', role: 'button', name: 'Go' } },
      { op: 'click', target: { role: 'button', name: 'Only Text' } },
    ],
  }).steps;
  assert.deepEqual(steps[0], { method: 'click', params: { ref: '@e3' } });
  assert.deepEqual(steps[1], { method: 'click', params: { text: 'Only Text' } });
});

test('trace-replay：dry-run 摘要包含方法序列与 staleRef 提示', () => {
  const { steps } = normalizeTraceSteps({ steps: [{ method: 'click', params: { ref: '@e1' } }] });
  const summary = summarizeReplayPlan({ steps, skipped: [] }, { source: '/tmp/trace.json' });
  assert.equal(summary.totalSteps, 1);
  assert.deepEqual(summary.methods, ['click']);
  assert.equal(summary.staleRefWarning.length, 1);
  assert.match(summary.staleRefWarning[0], /@e1/);
});
