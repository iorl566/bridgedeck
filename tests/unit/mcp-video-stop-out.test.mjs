// browser_video_stop 的落盘入口（R9 M-video）：
// - 新增本地 out/overwrite，复用 CLI video save 语义（不新增协议方法、不新增工具，工具数仍 100）；
// - 有 out 但没 recording/recording_id 时明确报 E_BAD_ARG，且不产生“停了却落不了盘”的副作用。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createBrowserTools } from '../../mcp/tools.mjs';
import { TOOLS as SERVER_TOOLS } from '../../mcp/server.mjs';

function fakeCtx() {
  const calls = [];
  const cliCalls = [];
  return {
    calls,
    cliCalls,
    ctx: {
      rpc: async (method, params) => {
        calls.push({ method, params });
        return { ok: true, stopped: true, recording: params && params.recording };
      },
      ensureSession: async () => 's-video',
      withSession: (sessionId, params) => ({ ...params, session: sessionId }),
      parseDurationMs: () => null,
      runCliJson: async (argv) => {
        cliCalls.push(argv);
        return { ok: true, result: { path: '/tmp/out.webm', bytes: 3 } };
      },
      HOME: '',
      state: {},
    },
  };
}

function stopTool(ctx) {
  const tool = createBrowserTools(ctx).find((candidate) => candidate.name === 'browser_video_stop');
  assert.ok(tool, '缺少 browser_video_stop');
  return tool;
}

test('browser_video_stop schema：out/overwrite 为可选本地参数，不新增工具（仍 100）', () => {
  const { ctx } = fakeCtx();
  const tool = stopTool(ctx);
  assert.equal(tool.inputSchema.properties.out.type, 'string');
  assert.equal(tool.inputSchema.properties.overwrite.type, 'boolean');
  assert.equal(tool.inputSchema.properties.recording_id.type, 'string');
  assert.equal(tool.inputSchema.required, undefined, 'out/overwrite 必须是可选参数');
  assert.equal(SERVER_TOOLS.length, 100, 'M-video 不新增工具：MCP 工具面必须仍是 100');
});

test('browser_video_stop 带 out：先 stop 再走 CLI video save（含 overwrite）', async () => {
  const { calls, cliCalls, ctx } = fakeCtx();
  const tool = stopTool(ctx);

  const saved = await tool.run({ recording_id: 'rec-1', out: 'demo.webm' });
  assert.deepEqual(calls[0], { method: 'video.stop', params: { recording: 'rec-1' } });
  assert.deepEqual(cliCalls[0], ['video', 'save', 'rec-1', '--out', 'demo.webm']);
  assert.equal(saved.stopped, true, '既有 stop 结果字段保留');
  assert.equal(saved.saved.result.path, '/tmp/out.webm', 'save 结果挂在 saved 下');

  await tool.run({ recording: 'rec-2', out: 'demo2.webm', overwrite: true });
  assert.deepEqual(calls[1], { method: 'video.stop', params: { recording: 'rec-2' } });
  assert.deepEqual(cliCalls[1], ['video', 'save', 'rec-2', '--out', 'demo2.webm', '--overwrite']);
});

test('browser_video_stop 无 out 时行为不变（只发 video.stop）', async () => {
  const { calls, cliCalls, ctx } = fakeCtx();
  const tool = stopTool(ctx);
  const reply = await tool.run({ recording_id: 'rec-3' });
  assert.deepEqual(calls, [{ method: 'video.stop', params: { recording: 'rec-3' } }]);
  assert.equal(cliCalls.length, 0);
  assert.equal(reply.stopped, true);

  await tool.run({});
  assert.deepEqual(calls[1], { method: 'video.stop', params: {} });
});

test('browser_assist_operation_cancel：out/overwrite 死参数已移除，await 保留落盘参数', () => {
  const byName = new Map(SERVER_TOOLS.map((tool) => [tool.name, tool]));
  const cancel = byName.get('browser_assist_operation_cancel').inputSchema.properties;
  assert.equal(Object.hasOwn(cancel, 'out'), false, 'cancel 不应再声明死参数 out');
  assert.equal(Object.hasOwn(cancel, 'overwrite'), false, 'cancel 不应再声明死参数 overwrite');
  assert.equal(cancel.operation_id.type, 'string');
  const awaited = byName.get('browser_assist_operation_await').inputSchema.properties;
  assert.equal(awaited.out.type, 'string');
  assert.equal(awaited.overwrite.type, 'boolean');
});

test('browser_video_stop 带 out 但没 id：E_BAD_ARG，且不 stop、不跑 CLI', async () => {
  const { calls, cliCalls, ctx } = fakeCtx();
  const tool = stopTool(ctx);
  await assert.rejects(
    () => tool.run({ out: 'demo.webm' }),
    (error) => error.code === 'E_BAD_ARG' && /recording/.test(error.message),
  );
  assert.equal(calls.length, 0, '缺 id 时不应先 stop（避免停了却落不了盘）');
  assert.equal(cliCalls.length, 0);
});
