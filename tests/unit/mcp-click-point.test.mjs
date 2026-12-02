// tests/unit/mcp-click-point.test.mjs —— browser_click 的坐标点击路由（BSK 的 capture_id/image_x/image_y）。
//
// 背景：BSK 的 click 支持按截图坐标点击；我方对应能力在 `click-point` 方法里，
// 参数名也不同（capture/imageX/imageY）。这层翻译只做 MCP 侧路由：
//   - 普通 ref/selector 点击 → `click`（行为完全不变）
//   - 出现 capture_id / image_x / image_y → `click-point`（参数改名）
// 这里直接调用工具实现，用假 rpc 断言"方法 + 参数"都对，避免只是 schema 有字段而实际没路由。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createCoreATools } from '../../mcp/tools-core-a.mjs';

function makeTools() {
  const calls = [];
  const rpc = async (method, params) => {
    calls.push({ method, params });
    return { ok: true, method };
  };
  const ensureSession = async () => 's-test';
  const withSession = (sessionId, params) => ({ session: sessionId, ...params });
  const tools = createCoreATools({
    rpc,
    ensureSession,
    withSession,
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: 'D:/tmp',
    state: {},
  });
  const click = tools.find((tool) => tool.name === 'browser_click');
  return { click, calls };
}

test('普通点击走 click，参数不变', async () => {
  const { click, calls } = makeTools();
  await click.run({ ref: '@e1', trusted: true, wait_timeout: 500 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'click');
  assert.deepEqual(calls[0].params, { session: 's-test', ref: '@e1', trusted: true, waitTimeoutMs: 500 });
});

test('坐标点击走 click-point，并完成参数改名', async () => {
  const { click, calls } = makeTools();
  await click.run({ capture_id: 'cap-1', image_x: 100, image_y: 50 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'click-point');
  assert.deepEqual(calls[0].params, {
    session: 's-test',
    capture: 'cap-1',
    imageX: 100,
    imageY: 50,
  });
});

test('只给 image_x/image_y（无 capture_id）也走 click-point', async () => {
  const { click, calls } = makeTools();
  await click.run({ image_x: 10, image_y: 20 });
  assert.equal(calls[0].method, 'click-point');
  assert.deepEqual(calls[0].params, { session: 's-test', imageX: 10, imageY: 20 });
});

test('browser_click 的 inputSchema 暴露这三个参数', async () => {
  const { click } = makeTools();
  const props = Object.keys(click.inputSchema.properties);
  for (const name of ['capture_id', 'image_x', 'image_y']) {
    assert.ok(props.includes(name), 'browser_click 缺少 ' + name);
  }
});
