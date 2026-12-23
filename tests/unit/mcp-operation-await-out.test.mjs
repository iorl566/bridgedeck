// browser_assist_operation_await 的 out 预校验：
// - 坏 out 路径（已存在目录 / 父目录不存在 / 已存在文件未 overwrite）必须在 operation.await
//   RPC（最长 300s）之前拒绝，否则要等结果取回才发现落不了盘，结果白拿；
// - 好路径仍先 await RPC 再落盘，返回 {ok,out,bytes}；
// - 不新增工具、不改 cancel 分支：工具面仍 100。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createExtendedTools } from '../../mcp/tools-extended.mjs';
import { createBrowserTools } from '../../mcp/tools.mjs';

const RESULT = Object.freeze({ ok: true, operation: 'op-1', value: 7 });

function fakeCtx() {
  const calls = [];
  const ctx = {
    rpc: async (method, params, timeoutMs) => {
      calls.push({ method, params, timeoutMs });
      return { ...RESULT };
    },
    ensureSession: async () => 's-await',
    withSession: (sessionId, params) => ({ ...params, session: sessionId }),
    parseDurationMs: () => null,
    runCliJson: async () => ({}),
    HOME: '',
    state: {},
  };
  return { calls, ctx };
}

function awaitTool(ctx) {
  const tool = createExtendedTools(ctx).find((candidate) => candidate.name === 'browser_assist_operation_await');
  assert.ok(tool, '缺少 browser_assist_operation_await');
  return tool;
}

function tempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-await-out-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('out 预校验不改工具面：工具数仍 100，await 仍声明 out/overwrite', () => {
  const { ctx } = fakeCtx();
  const tool = awaitTool(ctx);
  assert.equal(tool.inputSchema.properties.out.type, 'string');
  assert.equal(tool.inputSchema.properties.overwrite.type, 'boolean');
  assert.equal(tool.inputSchema.required, undefined, 'out/overwrite 必须是可选参数');
  assert.equal(createBrowserTools(ctx).length, 100, '不新增工具：MCP 工具面必须仍是 100');
});

test('out 指向已存在目录：rpc 一次都不调用，报 E_BAD_ARG', async (t) => {
  const dir = tempDir(t);
  const { calls, ctx } = fakeCtx();
  const tool = awaitTool(ctx);
  await assert.rejects(
    () => tool.run({ operation_id: 'op-1', out: dir }),
    (error) => error.code === 'E_BAD_ARG' && /目录/.test(error.message),
  );
  assert.equal(calls.length, 0, '坏路径不应先发 operation.await（可能等 300s）');
});

test('out 父目录不存在：rpc 一次都不调用，报 E_BAD_ARG', async (t) => {
  const dir = tempDir(t);
  const { calls, ctx } = fakeCtx();
  const tool = awaitTool(ctx);
  const out = path.join(dir, 'missing-parent', 'result.json');
  await assert.rejects(
    () => tool.run({ operation_id: 'op-1', out }),
    (error) => error.code === 'E_BAD_ARG' && /父目录/.test(error.message),
  );
  assert.equal(calls.length, 0, '父目录不可用时不应发 operation.await');
});

test('out 已存在且未 overwrite：rpc 一次都不调用，报 E_EXISTS 且不动原文件', async (t) => {
  const dir = tempDir(t);
  const out = path.join(dir, 'existing.json');
  fs.writeFileSync(out, 'original', 'utf8');
  const { calls, ctx } = fakeCtx();
  const tool = awaitTool(ctx);
  await assert.rejects(
    () => tool.run({ operation_id: 'op-1', out }),
    (error) => error.code === 'E_EXISTS',
  );
  assert.equal(calls.length, 0, '目标已存在时不应发 operation.await');
  assert.equal(fs.readFileSync(out, 'utf8'), 'original', '预检失败不能碰已有文件');
});

test('out 合法：先 await RPC，再把结果落盘并返回 out/bytes', async (t) => {
  const dir = tempDir(t);
  const out = path.join(dir, 'ok.json');
  const { calls, ctx } = fakeCtx();
  const tool = awaitTool(ctx);

  const saved = await tool.run({ operation_id: 'op-1', timeout_ms: 5000, out });
  assert.equal(calls.length, 1, '好路径只发一次 operation.await');
  assert.equal(calls[0].method, 'operation.await');
  assert.deepEqual(calls[0].params, { id: 'op-1', timeoutMs: 5000, session: 's-await' });
  assert.equal(calls[0].timeoutMs, 15_000, '等待预算 = timeout_ms + 10s');
  assert.equal(saved.ok, true);
  assert.equal(saved.out, path.resolve(process.cwd(), out));
  assert.equal(saved.bytes, Buffer.byteLength(JSON.stringify(RESULT)));
  assert.deepEqual(JSON.parse(fs.readFileSync(out, 'utf8')), RESULT);
});

test('out 已存在但 overwrite:true：照常 await 并覆盖写盘', async (t) => {
  const dir = tempDir(t);
  const out = path.join(dir, 'existing.json');
  fs.writeFileSync(out, 'stale', 'utf8');
  const { calls, ctx } = fakeCtx();
  const tool = awaitTool(ctx);

  const saved = await tool.run({ operation_id: 'op-2', out, overwrite: true });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'operation.await');
  assert.deepEqual(calls[0].params, { id: 'op-2', timeoutMs: 10_000, session: 's-await' });
  assert.equal(saved.bytes, Buffer.byteLength(JSON.stringify(RESULT)));
  assert.deepEqual(JSON.parse(fs.readFileSync(out, 'utf8')), RESULT);
});

test('无 out 时行为不变：只发 RPC，不落盘', async (t) => {
  const dir = tempDir(t);
  const { calls, ctx } = fakeCtx();
  const tool = awaitTool(ctx);

  const result = await tool.run({ operation_id: 'op-3' });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'operation.await');
  assert.deepEqual(result, RESULT);
  assert.deepEqual(fs.readdirSync(dir), [], '无 out 不应产生文件');
});
