// tests/unit/mcp-sync-timeout.test.mjs —— browser_cooperate_sync 的 timeout_ms 传输预算（A5）。
//
// 背景：timeout_ms 以前只作为扩展侧等待预算，`rpc('cooperate.sync', params)` 不带传输超时，
// 传输层按默认 60s 掐断；调用方给 120s 也只能等 60s。
// 修复：每次 rpc 的第三参取 min(60000, 剩余预算 - 1000)，下限 1000ms；
// 首次同步、settle 重试、wait_for/wait_not 轮询三处 rpc 都传；预算耗尽仍返回既有结构。
import test from 'node:test';
import assert from 'node:assert/strict';
import { createDebugBTools } from '../../mcp/tools-debug-b.mjs';

function makeSync(rpc) {
  const tools = createDebugBTools({
    rpc,
    ensureSession: async () => 's-test',
    withSession: (sessionId, params) => ({ session: sessionId, ...params }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: 'D:/tmp',
    state: {},
  });
  return new Map(tools.map((tool) => [tool.name, tool])).get('browser_cooperate_sync');
}

function recordingRpc(handler) {
  const calls = [];
  const rpc = async (method, params, timeoutMs) => {
    calls.push({ method, params, timeoutMs });
    return handler ? handler(calls.length, method, params) : { observation: { text: 'ready' } };
  };
  return { rpc, calls };
}

const timeoutOf = (call) => call.timeoutMs;

test('timeout_ms=5000：首次同步的 rpc 传输超时不超出预算', async () => {
  const { rpc, calls } = recordingRpc();
  const reply = await makeSync(rpc).run({ timeout_ms: 5000 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'cooperate.sync');
  assert.equal(calls[0].params.session, 's-test');
  assert.ok(Number.isInteger(timeoutOf(calls[0])), '第三参必须是整数毫秒');
  assert.ok(timeoutOf(calls[0]) >= 1000, '下限 1000ms，不能传 0/负数');
  assert.ok(timeoutOf(calls[0]) <= 5000, '单次传输超时不能超过调用方预算：' + timeoutOf(calls[0]));
  assert.deepEqual(reply, { observation: { text: 'ready' } }, '返回值结构不变');
});

test('timeout_ms=120000：单次 rpc 不超过 60000ms，但预算够长时用满上限', async () => {
  const { rpc, calls } = recordingRpc();
  await makeSync(rpc).run({ timeout_ms: 120000 });
  assert.equal(calls.length, 1, '无等待条件时只同步一次');
  assert.ok(timeoutOf(calls[0]) <= 60000, '单次传输超时封顶 60s：' + timeoutOf(calls[0]));
  assert.equal(timeoutOf(calls[0]), 60000, '预算远大于 60s 时取上限 60s');
});

test('settle 重试也带剩余预算：两次 rpc 都传 timeoutMs', async () => {
  const { rpc, calls } = recordingRpc((count) => {
    if (count === 1) throw new Error('E_TIMEOUT 模拟扩展侧未就绪');
    return { observation: { text: 'settled' } };
  });
  const reply = await makeSync(rpc).run({ timeout_ms: 5000, settle: true });
  assert.equal(calls.length, 2, '首次失败后 settle 重试一次');
  for (const call of calls) {
    assert.ok(Number.isInteger(timeoutOf(call)));
    assert.ok(timeoutOf(call) >= 1000);
    assert.ok(timeoutOf(call) <= 5000);
  }
  assert.ok(timeoutOf(calls[1]) <= timeoutOf(calls[0]), '重试取更少的剩余预算');
  assert.deepEqual(reply, { observation: { text: 'settled' } });
});

test('wait_for 轮询：剩余预算逐次递减、不传 0/负数；预算耗尽返回既有结构', async () => {
  const realNow = Date.now;
  let offset = 0;
  Date.now = () => realNow() + offset; // 可控时钟：每次 rpc 让时间前进 1200ms，预算 5000 内只轮询几次
  try {
    const { rpc, calls } = recordingRpc(() => {
      offset += 1200;
      return { observation: { text: 'still loading' } };
    });
    const reply = await makeSync(rpc).run({ timeout_ms: 5000, wait_for: 'done', context_lines: 2 });
    assert.ok(calls.length >= 2, '文本不满足 wait_for 时必须继续轮询');
    for (const call of calls) {
      assert.equal(call.method, 'cooperate.sync');
      assert.ok(Number.isInteger(timeoutOf(call)), '第三参必须是整数毫秒：' + timeoutOf(call));
      assert.ok(timeoutOf(call) >= 1000, '下限 1000ms，不能传 0/负数：' + timeoutOf(call));
      assert.ok(timeoutOf(call) <= 5000, '不能超过调用方预算：' + timeoutOf(call));
    }
    assert.equal(timeoutOf(calls[0]), 4000, '首次取预算减去 1000ms 余量');
    for (let index = 1; index < calls.length; index += 1) {
      assert.ok(timeoutOf(calls[index]) <= timeoutOf(calls[index - 1]), '剩余预算应逐次递减');
    }
    assert.ok(timeoutOf(calls.at(-1)) < timeoutOf(calls[0]), '轮询中确实观察到预算递减');
    assert.equal(reply.wait_satisfied, false, '预算耗尽按既有语义返回 wait_satisfied=false');
    assert.equal(reply.observation.text, 'still loading', '预算耗尽返回最后一次结果，不新增错误码');
  } finally {
    Date.now = realNow;
  }
});

test('wait_not 轮询：同样按剩余预算传 timeoutMs，命中后返回既有结构', async () => {
  const realNow = Date.now;
  let offset = 0;
  Date.now = () => realNow() + offset;
  try {
    let polls = 0;
    const { rpc, calls } = recordingRpc(() => {
      offset += 800;
      polls += 1;
      return { observation: { text: polls >= 2 ? 'ready' : 'loading' } };
    });
    const reply = await makeSync(rpc).run({ timeout_ms: 4000, wait_not: 'loading' });
    assert.ok(calls.length >= 2, '文本仍含 wait_not 时继续轮询');
    for (const call of calls) {
      assert.ok(Number.isInteger(timeoutOf(call)));
      assert.ok(timeoutOf(call) >= 1000);
      assert.ok(timeoutOf(call) <= 4000);
    }
    assert.equal(reply.wait_satisfied, true);
    assert.equal(reply.observation.text, 'ready');
  } finally {
    Date.now = realNow;
  }
});
