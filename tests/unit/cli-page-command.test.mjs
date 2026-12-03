import test from 'node:test';
import assert from 'node:assert/strict';
import { createPageCommand } from '../../cli/commands/page.mjs';
import { ArgError } from '../../cli/lib/args.mjs';

function makeCommand(handler) {
  const printed = [];
  const cmd = createPageCommand({
    withControl: (flags, base) => ({ session: 's1', ...base }),
    withSession: (flags, base) => ({ session: 's1', ...base }),
    callRpc: async (method, params, timeoutMs) => handler(method, params, timeoutMs),
    timeoutOf: () => 5000,
    renderPageBody: (body, render) => { render(body.result || {}); return 0; },
    resolveTarget: (flags, pos, index) => (flags.selector ? { selector: String(flags.selector) } : null),
    writeDataUrl: () => ({ target: 'out.png', buffer: Buffer.from('x') }),
    writeStreamedCapture: async () => ({ target: 'out.png', buffer: Buffer.from('x') }),
    emitJson: () => 0,
    outputFailure: (body) => { throw new Error(body.error.code); },
    outputJsonBody: () => 0,
    isJson: () => false,
    print: (line) => printed.push(line),
    ACTION_CACHE_PATH: 'action-cache.json',
    applyCachedObservation: async () => null,
    followOpenedTab: async () => null,
    healAction: async () => null,
    readCachedObservation: async () => null,
    saveObservationCache: () => {},
    sessionTabIds: new Map(),
    waitForNavigationAfterClick: async () => null,
    withNavigationProbe: async (fn) => fn(),
    writeFileAtomic: () => {},
  });
  return { cmd, printed };
}

test('navigate 发送 url + waitUntil，CLI 不再补 wait-for-navigation', async () => {
  const calls = [];
  const { cmd, printed } = makeCommand((method, params) => { calls.push({ method, params }); return { ok: true, result: { url: 'https://x', title: 'T' } }; });
  assert.equal(await cmd('navigate', {}, ['navigate', 'https://x']), 0);
  const nav = calls.find((item) => item.method === 'navigate');
  assert.ok(nav, 'navigate 必须发送 navigate RPC');
  assert.equal(nav.params.url, 'https://x');
  // 默认 domcontentloaded 的等待现在由扩展 navigate 真正执行：CLI 只透传 waitUntil，
  // 不再额外补一次 wait-for-navigation（旧特判已删）。
  assert.equal(nav.params.waitUntil, 'domcontentloaded', 'CLI 必须把 waitUntil 透传给扩展');
  assert.ok(!calls.some((item) => item.method === 'wait-for-navigation'), 'domcontentloaded 不再由 CLI 补 wait-for-navigation');
  assert.match(printed.join('\n'), /已导航：https:\/\/x/);
});

test('navigate --wait-until 四值透传并按阶段给超时预算', async () => {
  for (const [waitUntil, expectedBudget] of [['networkidle', 5000], ['commit', 3000], ['load', undefined]]) {
    const calls = [];
    const { cmd } = makeCommand((method, params) => { calls.push({ method, params }); return { ok: true, result: {} }; });
    assert.equal(await cmd('navigate', { 'wait-until': waitUntil }, ['navigate', 'https://x']), 0);
    const nav = calls.find((item) => item.method === 'navigate');
    assert.equal(nav.params.waitUntil, waitUntil, waitUntil + ' 未透传');
    // domcontentloaded/networkidle 用 --timeout（这里 timeoutOf=5000），commit 固定 3000，load 保持扩展默认。
    assert.equal(nav.params.timeoutMs, expectedBudget, waitUntil + ' 的超时预算不符');
    assert.ok(!calls.some((item) => item.method === 'wait-for-navigation'), waitUntil + ' 不应再补 wait-for-navigation');
  }
});

test('未注册命令抛 ArgError', async () => {
  const { cmd } = makeCommand(() => ({ ok: true, result: {} }));
  await assert.rejects(() => cmd('nope', {}, []), ArgError);
});

test('reload 走 navigate 同族方法', async () => {
  let seen = null;
  const { cmd } = makeCommand((method) => { seen = method; return { ok: true, result: {} }; });
  assert.equal(await cmd('reload', {}, []), 0);
  assert.equal(seen, 'reload');
});

test('screenshot 走 writeDataUrl 落盘', async () => {
  const { cmd, printed } = makeCommand(() => ({ ok: true, result: { dataUrl: 'data:image/png;base64,xx', width: 10, height: 20 } }));
  assert.equal(await cmd('screenshot', { out: 'shot.png' }, []), 0);
  assert.match(printed.join('\n'), /已保存：out\.png/);
});
