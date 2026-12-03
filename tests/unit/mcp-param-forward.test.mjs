// tests/unit/mcp-param-forward.test.mjs —— MCP 参数透传：click / read / extract。
//
// 背景（reports/gap/mcp.json 的 M5 / M4 / MCP-CLICK）：
//   - browser_click 的 text/stable_ref/button/click_count/modifiers 曾只声明不转发；
//   - browser_read 的 fields_json 原样发 fieldsJson，扩展只读 fields；
//   - browser_extract 强制要求 selector，且 max_cells/max_columns/cursor/action/target_id/
//     item_selector/fields/timeout_ms 全丢。
// 这里直接用假 rpc 断言“方法 + 参数”确实到了 RPC，不依赖 daemon/浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createCoreATools } from '../../mcp/tools-core-a.mjs';
import { createCoreBTools } from '../../mcp/tools-core-b.mjs';

function makeATools() {
  const calls = [];
  const rpc = async (method, params) => {
    calls.push({ method, params });
    return { ok: true, method };
  };
  const tools = createCoreATools({
    rpc,
    ensureSession: async () => 's-test',
    withSession: (sessionId, params) => ({ session: sessionId, ...params }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: 'D:/tmp',
    state: {},
  });
  return { byName: new Map(tools.map((tool) => [tool.name, tool])), calls };
}

function makeBTools() {
  const calls = [];
  const rpc = async (method, params) => {
    calls.push({ method, params });
    return { ok: true, method };
  };
  const tools = createCoreBTools({
    rpc,
    ensureSession: async () => 's-test',
    withSession: (sessionId, params) => ({ session: sessionId, ...params }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async (argv) => {
      calls.push({ method: 'cli', argv });
      return { ok: true };
    },
    HOME: 'D:/tmp',
  });
  return { byName: new Map(tools.map((tool) => [tool.name, tool])), calls };
}

test('browser_click 转发 text/stable_ref/button/click_count/modifiers', async () => {
  const { byName, calls } = makeATools();
  const click = byName.get('browser_click');
  await click.run({
    ref: '@e1',
    text: '提交',
    stable_ref: 'sr-1',
    button: 'middle',
    click_count: 2,
    modifiers: ['ctrl', 'shift'],
  });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'click');
  assert.deepEqual(calls[0].params, {
    session: 's-test',
    ref: '@e1',
    text: '提交',
    stableRef: 'sr-1',
    button: 'middle',
    clickCount: 2,
    modifiers: ['ctrl', 'shift'],
  });
});

test('browser_read 把 fields_json 解析成 fields 数组转发', async () => {
  const { byName, calls } = makeATools();
  const read = byName.get('browser_read');
  const fields = [{ name: 'title', selector: 'h1' }];
  await read.run({ selector: '#main', fields_json: JSON.stringify(fields) });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'read');
  assert.deepEqual(calls[0].params, { session: 's-test', selector: '#main', fields });
  assert.equal(Object.hasOwn(calls[0].params, 'fieldsJson'), false);
});

test('browser_read 的 fields_json 非法时抛 E_BAD_ARG 且不触达 rpc', async () => {
  const { byName, calls } = makeATools();
  const read = byName.get('browser_read');
  await assert.rejects(read.run({ selector: '#main', fields_json: '{bad json' }), (error) => {
    assert.equal(error.code, 'E_BAD_ARG');
    assert.match(String(error.hint), /fields_json|数组/);
    return true;
  });
  assert.equal(calls.length, 0);
});

test('browser_extract 转发 max_columns/action/target_id/item_selector/fields/timeout_ms', async () => {
  const { byName, calls } = makeBTools();
  const extract = byName.get('browser_extract');
  const fields = [{ name: 'name', selector: '.name' }];
  await extract.run({
    selector: '#table',
    max_rows: 10,
    max_bytes: 4096,
    max_cells: 1000,
    max_columns: 4,
    cursor: 'c-1',
    action: 'list',
    target_id: 't-1',
    item_selector: 'li',
    fields,
    timeout_ms: 5000,
  });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'extract');
  assert.deepEqual(calls[0].params, {
    session: 's-test',
    selector: '#table',
    maxRows: 10,
    maxBytes: 4096,
    maxCells: 1000,
    maxColumns: 4,
    cursor: 'c-1',
    action: 'list',
    targetId: 't-1',
    itemSelector: 'li',
    fields,
    timeoutMs: 5000,
  });
});

test('browser_extract 无 ref/selector/target_id 且非 discover 时抛 E_BAD_ARG', async () => {
  const { byName, calls } = makeBTools();
  const extract = byName.get('browser_extract');
  await assert.rejects(extract.run({ max_rows: 10 }), (error) => {
    assert.equal(error.code, 'E_BAD_ARG');
    assert.match(String(error.hint), /ref|selector|target_id/);
    return true;
  });
  assert.equal(calls.length, 0);
  assert.equal(extract.inputSchema.required, undefined, 'selector 不再强制必填');
});

test('browser_extract 的 action=discover 不需要目标参数', async () => {
  const { byName, calls } = makeBTools();
  const extract = byName.get('browser_extract');
  await extract.run({ action: 'discover' });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'extract');
  assert.deepEqual(calls[0].params, { session: 's-test', action: 'discover' });
});
