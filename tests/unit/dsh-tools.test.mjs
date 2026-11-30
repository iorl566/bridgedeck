import test from 'node:test';
import assert from 'node:assert/strict';
import { buildToolSpecs, createToolboxSpec } from '../../dsh-plugin/lib/tools.mjs';

const tools = buildToolSpecs(async () => ({}));

test('DSH 工具表 37 个且名称唯一', () => {
  assert.equal(tools.length, 37);
  const names = tools.map((tool) => tool.name);
  assert.equal(new Set(names).size, 37);
  for (const tool of tools) {
    assert.match(tool.name, /^browser_[a-z_]+$/, tool.name);
    assert.ok(tool.description, tool.name + ' 缺少描述');
    assert.ok(tool.parameters && typeof tool.parameters === 'object', tool.name + ' 缺少参数');
    assert.equal(typeof tool.execute, 'function', tool.name + ' 缺少 execute');
  }
});

test('DSH 关键工具存在', () => {
  const names = new Set(tools.map((tool) => tool.name));
  for (const name of ['browser_plan', 'browser_ledger', 'browser_recipe', 'browser_observe', 'browser_act', 'browser_session_start']) {
    assert.ok(names.has(name), '缺少工具：' + name);
  }
});

test('createToolboxSpec：lazy 模式 list/describe/call 分发', async () => {
  const specs = [{
    name: 'browser_demo',
    description: 'demo tool',
    parameters: { value: { type: 'string' } },
    async execute(args) { return { echoed: args.value }; },
  }];
  const box = createToolboxSpec(specs);
  assert.equal(box.name, 'browser_toolbox');
  const list = await box.execute({ action: 'list' });
  assert.equal(list.tools.length, 1);
  assert.equal(list.tools[0].name, 'browser_demo');
  const described = await box.execute({ action: 'describe', name: 'browser_demo' });
  assert.equal(described.name, 'browser_demo');
  assert.deepEqual(described.parameters, { value: { type: 'string' } });
  const called = await box.execute({ action: 'call', name: 'browser_demo', args: { value: 'ok' } });
  assert.deepEqual(called, { echoed: 'ok' });
  await assert.rejects(() => box.execute({ action: 'call', name: 'browser_missing' }), /未知工具/);
});
