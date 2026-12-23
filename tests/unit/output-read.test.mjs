// tests/unit/output-read.test.mjs —— 0.7.1 C6：read 人类输出 8KiB 上限 / --full / --out / --json。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createReadDragCommands } from '../../cli/commands/read-drag.mjs';
import { ArgError, intFlag } from '../../cli/lib/args.mjs';
import { renderTable, truncateText } from '../../cli/lib/format.mjs';
import { OUTPUT_LIMITS, utf8Bytes } from '../../cli/lib/output-budget.mjs';

const BIG_LIMIT = OUTPUT_LIMITS.readHumanBytes;

function makeFields(count) {
  return Array.from({ length: count }, (_, index) => ({
    ref: '@e' + (index + 1),
    tag: 'input',
    type: 'text',
    name: 'field-' + index + '-' + 'n'.repeat(12),
    value: 'value-' + index + '-' + 'v'.repeat(60),
  }));
}

function makeReadCommand({ result = { fields: [] }, jsonMode = false, handler } = {}) {
  const printed = [];
  const jsonOutputs = [];
  const rpcCalls = [];
  let isJsonMode = jsonMode;
  const commands = createReadDragCommands({
    callRpc: async (method, params) => {
      rpcCalls.push({ method, params });
      if (handler) return handler(method, params);
      return { ok: true, result };
    },
    withControl: (flags, base) => ({ session: 's1', ...base }),
    timeoutOf: () => 5000,
    outputFailure: (body) => {
      const error = new Error((body.error && body.error.message) || 'rpc failed');
      error.code = body.error && body.error.code;
      throw error;
    },
    outputJsonBody: (body) => { jsonOutputs.push(body); return 0; },
    print: (line) => printed.push(line),
    isJson: () => isJsonMode,
    renderPageBody: (body, render) => {
      if (!body.ok) throw new Error('not ok');
      if (isJsonMode) { jsonOutputs.push(body); return 0; }
      render(body.result || {});
      return 0;
    },
    renderTable,
    truncateText,
    resolveTarget: (flags) => (flags.selector ? { selector: String(flags.selector) } : null),
    requirePos: (pos, index, label) => {
      if (!pos[index]) throw new ArgError('缺少参数 ' + label);
      return pos[index];
    },
    targetOf: (value) => ({ ref: value }),
    parseModifiers: () => [],
    parseDurationMs: (value, fallback) => fallback,
    intFlag,
    defaultInputMode: (params) => params,
    ArgError,
  });
  return {
    cmd: commands.cmdRead,
    printed,
    jsonOutputs,
    rpcCalls,
    setJsonMode: (value) => { isJsonMode = value === true; },
  };
}

function fullTable(fields) {
  return renderTable(
    ['ref', 'tag', 'type', 'name', 'value', 'flags'],
    fields.map((field) => [
      field.ref || '',
      field.tag || '',
      field.type || '',
      truncateText(field.name || '', 20),
      truncateText(String(field.value == null ? '' : field.value), 60),
      '',
    ]),
  );
}

test('read 人类表格默认 8KiB 上限并给截断提示；--full 取消上限', async () => {
  const fields = makeFields(180);
  const { cmd, printed } = makeReadCommand({ result: { fields } });
  assert.equal(await cmd({ all: true }, ['read']), 0);
  const capped = printed.join('\n');
  assert.match(capped, /read 输出已截断/);
  assert.match(capped, /用 --full 取消上限/);
  assert.ok(capped.includes('@e1'), '截断后仍应保留开头行');
  assert.ok(utf8Bytes(capped) <= BIG_LIMIT + 512, '截断后应接近 8KiB 上限：' + utf8Bytes(capped));
  assert.ok(!capped.includes('@e180'), '默认输出不应包含最后一行');

  const full = makeReadCommand({ result: { fields } });
  assert.equal(await full.cmd({ all: true, full: true }, ['read']), 0);
  const fullText = full.printed.join('\n');
  assert.ok(!fullText.includes('已截断'), '--full 不应出现截断提示');
  assert.ok(fullText.includes('@e180'), '--full 应包含最后一行');
  assert.ok(utf8Bytes(fullText) > BIG_LIMIT, '--full 输出应超过 8KiB');
});

test('read --out 写完整人类文本（未截断），stdout 只打印保存路径/摘要', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-read-out-'));
  try {
    const fields = makeFields(180);
    const out = path.join(dir, 'read.txt');
    const { cmd, printed, rpcCalls } = makeReadCommand({ result: { fields } });
    assert.equal(await cmd({ all: true, out }, ['read']), 0);
    const content = fs.readFileSync(out, 'utf8');
    assert.equal(content, fullTable(fields) + '\n');
    assert.ok(!content.includes('已截断'), '--out 文件不应被 8KiB 上限截断');
    assert.ok(content.includes('@e180'));
    const text = printed.join('\n');
    assert.match(text, /完整读取结果已保存：/);
    assert.ok(text.includes(out));
    assert.match(text, /180 行/);
    assert.ok(!text.includes('@e180'), 'stdout 只应给路径/摘要，不重复整张表');
    assert.equal(rpcCalls.length, 1);

    // 默认不覆盖已有文件；--overwrite 才允许覆盖。
    await assert.rejects(() => cmd({ all: true, out }, ['read']), (error) => error instanceof ArgError && /已存在/.test(error.message));
    assert.equal(rpcCalls.length, 2, '已存在应在写盘阶段拒绝（RPC 已发）');
    assert.equal(await cmd({ all: true, out, overwrite: true }, ['read']), 0);
    assert.equal(fs.readFileSync(out, 'utf8'), fullTable(fields) + '\n');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('read --json 保持完整结果（不套 8KiB 上限），--json --out 给 JSON 收据', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-read-json-'));
  try {
    const fields = makeFields(180);
    const { cmd, jsonOutputs, printed } = makeReadCommand({ result: { fields }, jsonMode: true });
    assert.equal(await cmd({ all: true }, ['read']), 0);
    assert.equal(jsonOutputs.length, 1);
    assert.equal(jsonOutputs[0].result.fields.length, 180, '--json 应保留完整 fields');
    assert.equal(printed.length, 0);

    const out = path.join(dir, 'read.txt');
    assert.equal(await cmd({ all: true, out, json: true }, ['read']), 0);
    const receipt = jsonOutputs[1];
    assert.equal(receipt.ok, true);
    assert.equal(receipt.result.path, out);
    assert.equal(receipt.result.rows, 180);
    assert.equal(receipt.result.truncated, false);
    assert.ok(receipt.result.bytes > BIG_LIMIT, '收据应记录完整文件字节数');
    assert.ok(fs.readFileSync(out, 'utf8').includes('@e180'));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('read --full 仍透传 --max-bytes/--max-nodes，--out 坏路径在 RPC 前拒绝', async () => {
  const fields = makeFields(10);
  const { cmd, rpcCalls } = makeReadCommand({ result: { fields } });
  assert.equal(await cmd({ all: true, full: true, 'max-bytes': '2048', 'max-nodes': '5' }, ['read']), 0);
  assert.equal(rpcCalls[0].method, 'read');
  assert.equal(rpcCalls[0].params.maxBytes, 2048);
  assert.equal(rpcCalls[0].params.maxNodes, 5);

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-read-badout-'));
  try {
    const before = rpcCalls.length;
    await assert.rejects(() => cmd({ all: true, out: dir }, ['read']), ArgError);
    await assert.rejects(() => cmd({ all: true, out: path.join(dir, 'missing', 'x.txt') }, ['read']), ArgError);
    assert.equal(rpcCalls.length, before, '坏 --out 不应触达 daemon');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('read 空字段仍输出提示；--out 落盘提示文本并标记 0 行', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-read-empty-'));
  try {
    const { cmd, printed } = makeReadCommand({ result: { fields: [] } });
    assert.equal(await cmd({ all: true }, ['read']), 0);
    assert.match(printed.join('\n'), /没有可读字段/);

    const out = path.join(dir, 'empty.txt');
    const second = makeReadCommand({ result: { fields: [] } });
    assert.equal(await second.cmd({ all: true, out }, ['read']), 0);
    assert.equal(fs.readFileSync(out, 'utf8'), '(没有可读字段)\n');
    assert.match(second.printed.join('\n'), /0 行/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
