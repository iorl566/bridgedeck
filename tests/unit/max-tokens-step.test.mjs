// tests/unit/max-tokens-step.test.mjs
// A25：`--max-tokens` 必须进入 plan/step 的“动作后同步观察”预算（不能是死参数）。
//
// 现状链路：CLI 的 plan/step 把任务交给扩展的 plan/step RPC；动作后的同步 observe
// 由扩展执行。因此 CLI 侧要做的、也是本测试锁住的是：
// * `bridge plan --max-tokens N` → RPC params.maxTokens = N；
// * `bridge step --max-tokens N` → RPC params.maxTokens = N；
// * 未给时不凭空补字段；非法预算在发 RPC 前就报 ArgError。
// 用 stub ctx 直接跑真实的 cli/commands/plan.mjs，不触达 daemon、不起浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createPlanCommands } from '../../cli/commands/plan.mjs';
import { ArgError, intFlag } from '../../cli/lib/args.mjs';
import { COMMAND_SPECS, validateInvocation } from '../../cli/lib/command-specs.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), 'utf8');

function makeCommands(handler) {
  const calls = [];
  const printed = [];
  const commands = createPlanCommands({
    callRpc: async (method, params, timeoutMs) => {
      calls.push({ method, params: JSON.parse(JSON.stringify(params)) });
      return handler(method, params, timeoutMs);
    },
    withSession: (flags, base) => ({ ...base }),
    withControl: (flags, base) => ({ ...base }),
    timeoutOf: () => 5000,
    outputFailure: (body) => { throw new Error(body && body.error ? body.error.code : 'failure'); },
    outputJsonBody: () => 0,
    print: (line) => printed.push(line),
    emitJson: () => 0,
    isJson: () => false,
    renderTable: () => '',
    writeFileAtomic: () => {},
    resolveTarget: (flags) => (flags.selector ? { selector: String(flags.selector) } : null),
    BridgeError: class BridgeError extends Error {},
    ArgError,
    intFlag,
    formatTime: () => '',
    spec: null,
  });
  return { commands, calls, printed };
}

const okStep = () => ({ ok: true, result: { action: { ok: true }, observation: null } });
const okPlan = () => ({ ok: true, result: { steps: [], completed: 0, failedAt: null } });

test('bridge step --max-tokens：透传到 step RPC 的 params.maxTokens', async () => {
  const { commands, calls } = makeCommands(okStep);
  const code = await commands.cmdStep({ 'max-tokens': 800, selector: '#a' }, ['step', 'click', '#a']);
  assert.equal(code, 0);
  const step = calls.find((item) => item.method === 'step');
  assert.ok(step, '必须发出 step RPC');
  assert.equal(step.params.maxTokens, 800, '--max-tokens 必须进 step 的 RPC 参数');
  assert.equal(step.params.action.method, 'click');
});

test('bridge plan --max-tokens：透传到 plan RPC 的 params.maxTokens', async () => {
  const { commands, calls } = makeCommands(okPlan);
  const steps = JSON.stringify([{ method: 'click', params: { selector: '#a' } }]);
  const code = await commands.cmdPlan({ 'max-tokens': 1200, steps }, ['plan']);
  assert.equal(code, 0);
  const plan = calls.find((item) => item.method === 'plan');
  assert.ok(plan, '必须发出 plan RPC');
  assert.equal(plan.params.maxTokens, 1200, '--max-tokens 必须进 plan 的 RPC 参数');
  assert.equal(Array.isArray(plan.params.steps), true);
});

test('未给 --max-tokens 时 plan/step 请求不凭空补 maxTokens', async () => {
  const { commands, calls } = makeCommands((method) => (method === 'plan' ? okPlan() : okStep()));
  await commands.cmdPlan({ steps: JSON.stringify([{ method: 'focus', params: { selector: '#a' } }]) }, ['plan']);
  await commands.cmdStep({ selector: '#a' }, ['step', 'click', '#a']);
  for (const call of calls) {
    assert.equal('maxTokens' in call.params, false, call.method + ' 不应凭空带 maxTokens');
  }
});

test('非法 --max-tokens 在发 RPC 前报 ArgError', async () => {
  const { commands, calls } = makeCommands(okStep);
  await assert.rejects(
    () => commands.cmdStep({ 'max-tokens': 0, selector: '#a' }, ['step', 'click', '#a']),
    ArgError,
  );
  await assert.rejects(
    () => commands.cmdPlan({ 'max-tokens': 'abc', steps: '[]' }, ['plan']),
    ArgError,
  );
  assert.equal(calls.length, 0, '非法预算不应触达 daemon');
});

test('plan.mjs 源码：plan 与 step 的动作后同步都走 withObserveBudget', () => {
  const source = read('cli/commands/plan.mjs');
  assert.match(source, /function withObserveBudget\(flags, params\)/);
  assert.match(source, /const params = withObserveBudget\(flags, withControl\(flags, \{ steps \}\)\);/);
  assert.match(source, /rpcStep\('step', withObserveBudget\(flags, withControl\(flags, \{ action \}\)\)/);
  // 预算只从一种来源解析，避免两处口径漂移。
  const parsed = source.match(/intFlag\(flags, 'max-tokens'/g) || [];
  assert.equal(parsed.length, 1, 'max-tokens 只应在 withObserveBudget 里解析一次');
});

test('CLI 参数白名单允许 plan/step --max-tokens（否则透传是死代码）', () => {
  const steps = JSON.stringify([{ method: 'focus', params: { selector: '#a' } }]);
  assert.doesNotThrow(() => validateInvocation('plan', { 'max-tokens': '500', steps }, ['plan']));
  assert.doesNotThrow(() => validateInvocation('step', { 'max-tokens': '500', selector: '#a' }, ['step', 'click', '#a']));
  // 上限与 observe.maxTokens 同口径（1..20000）。
  assert.throws(() => validateInvocation('plan', { 'max-tokens': '20001', steps }, ['plan']), (error) => error && error.code === 'E_ARG_RANGE');
  assert.throws(() => validateInvocation('step', { 'max-tokens': '0', selector: '#a' }, ['step', 'click', '#a']), (error) => error && error.code === 'E_ARG_RANGE');
  // 声明同时进 help 的 flag 列表：help 直接读 spec.flags。
  assert.ok('max-tokens' in COMMAND_SPECS.plan.subs.default.flags, 'plan help 缺 --max-tokens');
  assert.ok('max-tokens' in COMMAND_SPECS.step.subs.default.flags, 'step help 缺 --max-tokens');
});

test('dispatch.js：动作后同步 observe 透传 maxTokens', () => {
  const source = read('extension/src/dispatch.js');
  assert.match(source, /async function observeAfterAction\(tabId, maxTokens\)/);
  assert.match(source, /observeParams\.maxTokens = Math\.min\(20000, Math\.max\(1, Math\.round\(budget\)\)\)/);
  assert.match(source, /execPage\(tabId, 'observe', observeParams\)/);
  assert.match(source, /await observeAfterAction\(Number\.isInteger\(params\.tabId\) \? params\.tabId : null, params\.maxTokens\)/);
  assert.match(source, /await observeAfterAction\(tabId, params\.maxTokens\)/);
});
