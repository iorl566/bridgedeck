// tests/unit/output-extract.test.mjs —— 0.7.1 C6：extract 人类摘要 12KiB 上限 / --full；JSON/CSV 保持完整。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createExtractCommand } from '../../cli/commands/extract.mjs';
import { ArgError, intFlag } from '../../cli/lib/args.mjs';
import { renderTable, truncateText } from '../../cli/lib/format.mjs';
import { OUTPUT_LIMITS, utf8Bytes } from '../../cli/lib/output-budget.mjs';

const LIMIT = OUTPUT_LIMITS.extractHumanBytes;

function makeExtractCommand({ handler, jsonMode = false } = {}) {
  const printed = [];
  const jsonOutputs = [];
  const rpcCalls = [];
  let isJsonMode = jsonMode;
  const cmd = createExtractCommand({
    withControl: (flags, base) => ({ session: 's1', ...base }),
    resolveTarget: (flags) => (flags.selector ? { selector: String(flags.selector) } : null),
    callRpc: async (method, params) => {
      rpcCalls.push({ method, params });
      return handler(method, params);
    },
    timeoutOf: () => 5000,
    outputFailure: (body) => { throw new Error((body.error && body.error.code) || 'fail'); },
    outputJsonBody: (body) => { jsonOutputs.push(body); return 0; },
    emitJson: (value) => { jsonOutputs.push(value); return 0; },
    isJson: () => isJsonMode,
    print: (line) => printed.push(line),
    renderTable,
    truncateText,
    intFlag,
    ArgError,
  });
  return { cmd, printed, jsonOutputs, rpcCalls, setJsonMode: (value) => { isJsonMode = value === true; } };
}

function makeTargets(count) {
  return Array.from({ length: count }, (_, index) => ({
    id: index + 1,
    kind: 'table',
    label: 'target-' + index + '-' + 'l'.repeat(50),
    rows: 10 + index,
    columns: 5,
  }));
}

function makeRows(count) {
  return Array.from({ length: count }, (_, index) => ({ a: 'row-' + index + '-' + 'x'.repeat(180) }));
}

test('extract discover 人类摘要默认 12KiB 上限；--full 取消上限', async () => {
  const targets = makeTargets(260);
  const { cmd, printed } = makeExtractCommand({ handler: () => ({ ok: true, result: { targets } }) });
  assert.equal(await cmd({}, ['extract', 'discover']), 0);
  const capped = printed.join('\n');
  assert.match(capped, /extract 摘要已截断/);
  assert.match(capped, /用 --full 取消上限/);
  assert.ok(capped.includes('target-0'), '截断后仍应保留开头候选');
  assert.ok(utf8Bytes(capped) <= LIMIT + 512, '截断后应接近 12KiB：' + utf8Bytes(capped));
  assert.ok(!capped.includes('target-259'), '默认不应包含最后一个候选');

  const full = makeExtractCommand({ handler: () => ({ ok: true, result: { targets } }) });
  assert.equal(await full.cmd({ full: true }, ['extract', 'discover']), 0);
  const fullText = full.printed.join('\n');
  assert.ok(!fullText.includes('已截断'));
  assert.ok(fullText.includes('target-259'));
  assert.ok(utf8Bytes(fullText) > LIMIT);
});

test('extract 默认人类摘要（JSON 子集）套 12KiB 上限；--full 完整；--json 不受限', async () => {
  const result = {
    kind: 'table',
    columns: [{ key: 'a', label: 'A' }],
    rows: makeRows(260),
    rowCount: 260,
    truncated: false,
    coverage: { returned: 260, declared: 260, stopReason: 'done' },
    warnings: [],
  };
  const human = makeExtractCommand({ handler: () => ({ ok: true, result }) });
  assert.equal(await human.cmd({ selector: '#t' }, ['extract']), 0);
  const capped = human.printed.join('\n');
  assert.match(capped, /extract 摘要已截断/);
  assert.ok(utf8Bytes(capped) <= LIMIT + 512, '截断后应接近 12KiB：' + utf8Bytes(capped));
  assert.ok(capped.startsWith('{\n  "kind": "table"'), '人类摘要形状保持不变');

  const full = makeExtractCommand({ handler: () => ({ ok: true, result }) });
  assert.equal(await full.cmd({ selector: '#t', full: true }, ['extract']), 0);
  const fullText = full.printed.join('\n');
  assert.ok(!fullText.includes('已截断'));
  assert.ok(fullText.includes('row-259-'));
  assert.ok(utf8Bytes(fullText) > LIMIT);
  // 默认人类摘要仍省略 row_sources。
  assert.ok(!fullText.includes('row_sources'));

  const json = makeExtractCommand({ handler: () => ({ ok: true, result }), jsonMode: true });
  assert.equal(await json.cmd({ selector: '#t' }, ['extract']), 0);
  assert.equal(json.jsonOutputs.length, 1);
  assert.equal(json.jsonOutputs[0].result.rows.length, 260, '--json 应保留完整 rows');
  assert.equal(json.printed.length, 0);
  assert.ok(!JSON.stringify(json.jsonOutputs[0]).includes('已截断'));
});

test('extract CSV --out 行为不变（--full 不影响落盘与收据）', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-extract-out-'));
  try {
    const result = { columns: [{ key: 'a', label: 'A' }], rows: [{ a: 'x' }], rowCount: 1, truncated: false };
    const out = path.join(dir, 'out.csv');
    const { cmd, printed } = makeExtractCommand({ handler: () => ({ ok: true, result }) });
    assert.equal(await cmd({ selector: '#t', format: 'csv', out, full: true }, ['extract']), 0);
    assert.ok(fs.readFileSync(out, 'utf8').startsWith('\ufeffA'));
    assert.match(printed.join('\n'), /已导出 1 行/);
    assert.ok(!printed.join('\n').includes('已截断'));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('extract --max-bytes 仍透传协议参数（--full 不改变参数）', async () => {
  const result = { columns: [{ key: 'a', label: 'A' }], rows: [{ a: 'x' }], rowCount: 1, truncated: false };
  const { cmd, rpcCalls } = makeExtractCommand({ handler: () => ({ ok: true, result }) });
  assert.equal(await cmd({ selector: '#t', 'max-bytes': '4096', full: true }, ['extract']), 0);
  assert.equal(rpcCalls[0].method, 'extract');
  assert.equal(rpcCalls[0].params.maxBytes, 4096);
});
