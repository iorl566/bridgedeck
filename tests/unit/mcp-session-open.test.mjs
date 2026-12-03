// tests/unit/mcp-session-open.test.mjs —— browser_session_start 的"打开即导航"变体。
//
// 目标：MCP 侧不新增工具，只给 browser_session_start 加可选 url / wait_until；
// run 里先 session.start，拿到 sessionId 后再 navigate，wait_until 原样透传。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createCoreATools } from '../../mcp/tools-core-a.mjs';

function makeTools() {
  const calls = [];
  const state = {};
  const rpc = async (method, params) => {
    calls.push({ method, params });
    if (method === 'session.start') return { sessionId: 's-open', tabId: 3 };
    if (method === 'navigate') {
      return { url: params.url, title: 'T', phase: params.waitUntil || 'load', timedOut: false, degraded: false };
    }
    return { ok: true, method };
  };
  const tools = createCoreATools({
    rpc,
    ensureSession: async () => 's-test',
    withSession: (sessionId, params) => ({ session: sessionId, ...params }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: 'D:/tmp',
    state,
  });
  const start = tools.find((tool) => tool.name === 'browser_session_start');
  return { start, calls, state };
}

test('browser_session_start：先 session.start 后 navigate，wait_until=networkidle 透传', async () => {
  const { start, calls, state } = makeTools();
  const result = await start.run({ url: 'https://example.test/', wait_until: 'networkidle' });
  assert.equal(calls.length, 2);
  assert.equal(calls[0].method, 'session.start');
  assert.equal(calls[1].method, 'navigate');
  assert.deepEqual(calls[1].params, {
    session: 's-open',
    url: 'https://example.test/',
    waitUntil: 'networkidle',
  });
  assert.equal(state.sessionId, 's-open');
  assert.ok(result.nav, '返回值应带 nav 结果');
  assert.equal(result.nav.phase, 'networkidle');
});

test('browser_session_start：不给 url 时行为不变（只 start，不 navigate）', async () => {
  const { start, calls } = makeTools();
  const result = await start.run({});
  assert.deepEqual(calls.map((call) => call.method), ['session.start']);
  assert.equal(result.sessionId, 's-open');
  assert.equal(result.nav, undefined);
});

test('browser_session_start：给 url 但省略 wait_until 时不伪造 waitUntil 参数', async () => {
  const { start, calls } = makeTools();
  await start.run({ url: 'https://example.test/a' });
  assert.equal(calls[1].method, 'navigate');
  assert.deepEqual(calls[1].params, { session: 's-open', url: 'https://example.test/a' });
});

test('browser_session_start：inputSchema 暴露 url / wait_until（未新增 MCP 工具）', async () => {
  const { start } = makeTools();
  const props = Object.keys(start.inputSchema.properties);
  for (const name of ['url', 'wait_until']) {
    assert.ok(props.includes(name), 'browser_session_start 缺少 ' + name);
  }
  assert.deepEqual(start.inputSchema.properties.wait_until.enum, ['load', 'domcontentloaded', 'networkidle', 'commit']);
  // 打开即导航是同一工具的入参扩展，不是新工具：这里只确认它仍是 browser_session_start 单个工具
  // （100 工具总数由 tests/unit/mcp-tools.test.mjs 覆盖）。
  assert.equal(start.name, 'browser_session_start');
});
