// tests/unit/trace-v3-fill-commit.test.mjs —— F21 后继：trace 导出保留 autocomplete 的 commit=suggestion。
import test from 'node:test';
import assert from 'node:assert/strict';
import { buildTraceV3 } from '../../lib/trace-v3.mjs';

function traceFor(commit) {
  return buildTraceV3({
    id: 'r1',
    url: 'https://example.com/',
    title: 'Example',
    startedAt: 1700000000000,
    endedAt: 1700000005000,
    events: [
      { kind: 'input', seq: 1, ts: 1700000001000, selector: '#city', tag: 'input', value: 'New York', commit, observation: '' },
    ],
  });
}

test('fill commit：suggestion 不再被归一成 blur；enter/blur 保持', () => {
  assert.equal(traceFor('suggestion').steps[0].commit, 'suggestion');
  assert.equal(traceFor('enter').steps[0].commit, 'enter');
  assert.equal(traceFor('blur').steps[0].commit, 'blur');
  assert.equal(traceFor(undefined).steps[0].commit, 'blur');
});
