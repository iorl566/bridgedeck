// tests/unit/read-max-bytes.test.mjs —— read --max-bytes 由 daemon 在返回前真实执行。
// 语义：先按 maxNodes 截节点，再按 fields 序列化后的 UTF-8 字节预算从尾部丢字段；
// 省略数累加到 omittedNodes，并置 truncated 与 limits.maxNodes/limits.maxBytes。
import test from 'node:test';
import assert from 'node:assert/strict';
import { applyResultLimits } from '../../daemon/route-post.js';

const bytesOf = (fields) => Buffer.byteLength(JSON.stringify(fields), 'utf8');
const route = (params) => ({ params });
function makeFields(count) {
  return Array.from({ length: count }, (_, i) => ({
    ref: '@e' + (i + 1),
    tag: 'input',
    type: 'text',
    name: '字段' + (i + 1),
    value: 'v'.repeat(40),
    flags: [],
  }));
}

test('read：未传 max-nodes/max-bytes 时结果逐字段不变', () => {
  const fields = makeFields(3);
  const result = { fields: JSON.parse(JSON.stringify(fields)) };
  const out = applyResultLimits(route({}), 'read', result);
  assert.equal(out, result);
  assert.deepEqual(out.fields, fields);
  assert.equal(out.truncated, undefined);
  assert.equal(out.omittedNodes, undefined);
  assert.equal(out.limits, undefined);
});

test('read --max-bytes：预算装得下时不变；超预算时从尾部丢字段并给证据', () => {
  const fields = makeFields(5);
  const fits = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ maxBytes: bytesOf(fields) }), 'read', fits);
  assert.equal(fits.fields.length, 5, '恰好装下不应裁剪');
  assert.equal(fits.truncated, undefined);

  const budget = bytesOf(fields.slice(0, 3));
  const limited = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ maxBytes: budget }), 'read', limited);
  assert.equal(limited.fields.length, 3, '应只保留能装进预算的前 3 个字段');
  assert.equal(limited.omittedNodes, 2);
  assert.equal(limited.truncated, true);
  assert.deepEqual(limited.limits, { maxBytes: budget });
  assert.ok(bytesOf(limited.fields) <= budget, '裁剪后 fields 字节数应不超过预算');
  assert.deepEqual(limited.fields.map((f) => f.ref), ['@e1', '@e2', '@e3'], '应保留前部字段、丢尾部');
  assert.equal(limited.fields[0].value, fields[0].value, '保留下来的字段内容不应被改写');
});

test('read --max-bytes：单字段也超预算时丢到空 fields，omittedNodes 记全量', () => {
  const fields = makeFields(2);
  const tiny = 10;
  const out = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ maxBytes: tiny }), 'read', out);
  assert.deepEqual(out.fields, []);
  assert.equal(out.omittedNodes, 2);
  assert.equal(out.truncated, true);
  assert.deepEqual(out.limits, { maxBytes: tiny });
});

test('read：max-nodes 先于 max-bytes，省略数量累加，两条上限都进 limits', () => {
  const fields = makeFields(6);
  const budget = bytesOf(fields.slice(0, 2));
  const out = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ maxNodes: 4, maxBytes: budget }), 'read', out);
  assert.equal(out.fields.length, 2);
  assert.equal(out.omittedNodes, 4, 'maxNodes 丢 2 + maxBytes 再丢 2');
  assert.deepEqual(out.limits, { maxNodes: 4, maxBytes: budget });
  assert.equal(out.truncated, true);
});

test('read：maxBytes 非法值忽略；snake_case 别名同样生效', () => {
  const fields = makeFields(4);
  const invalid = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ maxBytes: 0 }), 'read', invalid);
  assert.equal(invalid.fields.length, 4);
  assert.equal(invalid.truncated, undefined);
  const invalid2 = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ maxBytes: 1.5 }), 'read', invalid2);
  assert.equal(invalid2.fields.length, 4);

  const budget = bytesOf(fields.slice(0, 2));
  const snake = { fields: JSON.parse(JSON.stringify(fields)) };
  applyResultLimits(route({ max_bytes: budget }), 'read', snake);
  assert.equal(snake.fields.length, 2);
  assert.equal(snake.omittedNodes, 2);
});

test('其他方法与无 fields 结果不受 read 上限影响', () => {
  const out = { fields: makeFields(3), columns: ['a', 'b'], rows: [[1, 2]] };
  applyResultLimits(route({ maxBytes: 10 }), 'extract', out);
  assert.equal(out.fields.length, 3);
  assert.equal(out.truncated, undefined);
  const noFields = { value: 'x'.repeat(100) };
  applyResultLimits(route({ maxBytes: 10 }), 'read', noFields);
  assert.equal(noFields.value.length, 100);
  assert.equal(noFields.truncated, undefined);
});
