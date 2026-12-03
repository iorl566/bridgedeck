// browser_read 的参数转发（R9 M1-read）：
// - max_nodes / max_bytes 以前 schema 有、run 不转发（死参数），现在必须透传成协议 maxNodes/maxBytes；
// - context 按决策 B 保持兼容透传（strict 合作上下文令牌，不做文本裁剪），schema 描述要写清。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createBrowserTools } from '../../mcp/tools.mjs';

function fakeCtx() {
  const calls = [];
  return {
    calls,
    ctx: {
      rpc: async (method, params) => {
        calls.push({ method, params });
        return { ok: true };
      },
      ensureSession: async () => 's-read',
      withSession: (sessionId, params) => ({ ...params, session: sessionId }),
      parseDurationMs: () => null,
      runCliJson: async () => ({}),
      HOME: '',
      state: {},
    },
  };
}

function readTool(ctx) {
  const tool = createBrowserTools(ctx).find((candidate) => candidate.name === 'browser_read');
  assert.ok(tool, '缺少 browser_read');
  return tool;
}

test('browser_read schema：max_nodes/max_bytes 与协议同源，context 写明不做文本裁剪', () => {
  const { ctx } = fakeCtx();
  const tool = readTool(ctx);
  const properties = tool.inputSchema.properties;
  assert.equal(properties.max_nodes.type, 'integer');
  assert.equal(properties.max_nodes.minimum, 1);
  assert.equal(properties.max_bytes.type, 'integer');
  assert.equal(properties.max_bytes.minimum, 1);
  assert.equal(properties.context.type, 'string');
  // R12：context 是合作上下文令牌，提供时由扩展校验（ContextOnly），不是文本裁剪开关。
  assert.match(properties.context.description, /合作上下文令牌/);
  assert.match(properties.context.description, /提供时由扩展校验/);
  assert.match(properties.context.description, /E_CONTEXT_STALE/);
});

test('browser_read 转发 max_nodes/max_bytes（数字 > 0 才发）', async () => {
  const { calls, ctx } = fakeCtx();
  const tool = readTool(ctx);

  await tool.run({ ref: '@e1', max_nodes: 120, max_bytes: 4096 });
  assert.deepEqual(calls[0], {
    method: 'read',
    params: { ref: '@e1', session: 's-read', maxNodes: 120, maxBytes: 4096 },
  });

  await tool.run({ selector: '#content', max_bytes: 512 });
  assert.deepEqual(calls[1], {
    method: 'read',
    params: { selector: '#content', session: 's-read', maxBytes: 512 },
  });
  assert.equal(Object.hasOwn(calls[1].params, 'maxNodes'), false, '未传 max_nodes 时不应凭空发送 maxNodes');

  // 0 / 负数属于“未设置”，不发送，避免把 0 变成协议里的非法上限。
  await tool.run({ ref: '@e2', max_nodes: 0, max_bytes: -1 });
  assert.deepEqual(calls[2], { method: 'read', params: { ref: '@e2', session: 's-read' } });
});

test('browser_read context 仍是透传参数（不因裁剪决策被丢弃）', async () => {
  const { calls, ctx } = fakeCtx();
  const tool = readTool(ctx);
  await tool.run({ ref: '@e3', context: 'ctx-42', max_nodes: 10 });
  assert.deepEqual(calls[0], {
    method: 'read',
    params: { ref: '@e3', session: 's-read', context: 'ctx-42', maxNodes: 10 },
  });
});
