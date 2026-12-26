import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { addShortAliases, applyIncrementalVomDiff, computeVomDiff } from '../../cli/lib/vom-diff.mjs';

function makeResult(text, extra = {}) {
  return {
    control_policy: 'target',
    url: 'https://example.test/page',
    title: 'Example',
    observation_id: 'o1',
    observation: { text },
    ...extra,
  };
}

test('computeVomDiff emits @vom-diff 1 with context and only changed lines', () => {
  const before = '@vom 1\nroot\n  alpha\n  beta\n  gamma\n  delta\n';
  const after = '@vom 1\nroot\n  alpha\n  BETA\n  gamma\n  delta\n';
  const diff = computeVomDiff(before, after, { baselineId: 'o1', currentId: 'o2' });
  assert.match(diff.text, /^@vom-diff 1\nstrategy=incremental_diff/);
  assert.match(diff.text, /baseline=o1\ncurrent=o2/);
  assert.match(diff.text, /-  beta\n\+  BETA/);
  assert.equal(diff.stats.added, 1);
  assert.equal(diff.stats.removed, 1);
  assert.ok(diff.stats.diffBytes > 0 && diff.stats.fullBytes > 0);
});

test('computeVomDiff folds long deletions', () => {
  const before = ['root', ...Array.from({ length: 30 }, (_, i) => `  row${i}`), 'tail'].join('\n');
  const after = 'root\ntail';
  const diff = computeVomDiff(before, after);
  assert.match(diff.text, /省略 \d+ 行删除/);
  assert.equal(diff.stats.removed, 30);
});

test('applyIncrementalVomDiff: first full, second diff, URL change full again', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bd-vom-'));
  try {
    const first = makeResult('@vom 1\nroot\n  alpha\n  beta\n');
    assert.equal(applyIncrementalVomDiff({ homeDir: home, sessionId: 's1', result: first, flags: {} }).applied, false);
    assert.equal(first.observation.strategy, undefined);

    const second = makeResult('@vom 1\nroot\n  alpha\n  BETA\n', { observation_id: 'o2' });
    const applied = applyIncrementalVomDiff({ homeDir: home, sessionId: 's1', result: second, flags: {} });
    assert.equal(applied.applied, true);
    assert.equal(second.observation.strategy, 'incremental_diff');
    assert.match(second.observation.text, /^@vom-diff 1/);
    assert.match(second.observation.text, /\+  BETA/);
    assert.equal(second.vom_diff.removed, 1);

    const navigated = makeResult('@vom 1\nroot\n  other\n', { url: 'https://example.test/next', observation_id: 'o3' });
    assert.equal(applyIncrementalVomDiff({ homeDir: home, sessionId: 's1', result: navigated, flags: {} }).applied, false);
    assert.match(navigated.observation.text, /^@vom 1/);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('applyIncrementalVomDiff respects strict policy and --full', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bd-vom-'));
  try {
    applyIncrementalVomDiff({ homeDir: home, sessionId: 's2', result: makeResult('@vom 1\na\n'), flags: {} });
    const strict = makeResult('@vom 1\nb\n', { control_policy: 'strict' });
    assert.equal(applyIncrementalVomDiff({ homeDir: home, sessionId: 's2', result: strict, flags: {} }).applied, false);
    const full = makeResult('@vom 1\nc\n');
    assert.equal(applyIncrementalVomDiff({ homeDir: home, sessionId: 's2', result: full, flags: { full: true } }).applied, false);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('applyIncrementalVomDiff supports step/plan results without title (assumeSameDoc)', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bd-vom-'));
  try {
    applyIncrementalVomDiff({ homeDir: home, sessionId: 's3', result: makeResult('@vom 1\nroot\n  one\n'), flags: {} });
    const step = {
      control_policy: 'target',
      url: 'https://example.test/page',
      observation: { text: '@vom 1\nroot\n  two\n' },
    };
    const applied = applyIncrementalVomDiff({ homeDir: home, sessionId: 's3', result: step, flags: {}, assumeSameDoc: true });
    assert.equal(applied.applied, true);
    assert.equal(step.observation.strategy, 'incremental_diff');
    assert.match(step.observation.text, /\+  two/);
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('addShortAliases exposes obs/ctx when IDs exist', () => {
  const result = { observation_id: 'o9', context_id: 'c7' };
  addShortAliases(result);
  assert.equal(result.obs, 'o9');
  assert.equal(result.ctx, 'c7');
});
