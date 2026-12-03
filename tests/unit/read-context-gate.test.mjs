// tests/unit/read-context-gate.test.mjs —— read.context 的 ContextOnly 语义（R12）：
// - 不提供 context：放行（保留“不协作也能读”）；
// - 提供 context：与动作同一判定，缺失状态/不匹配都回 E_CONTEXT_STALE；
// - 只读动作不消耗 strict 的一次性令牌（不写 strictUsed）；
// - read() 在真正读取之前完成校验。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');

globalThis.chrome = {
  storage: { session: { async get() { return {}; }, async set() {}, async remove() {} } },
  debugger: { onEvent: { addListener() {} }, onDetach: { addListener() {} }, attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  tabs: { async get() { return { id: 1, url: 'about:blank', title: '' }; } },
  windows: {},
  scripting: { async executeScript() { return []; } },
  runtime: { getURL: (p) => p, lastError: null },
};

const { validateProvidedContext, checkReadContext } = await import('../../extension/src/control.js');

test('未提供 context：直接放行（不要求协作）', () => {
  assert.doesNotThrow(() => validateProvidedContext(null, undefined));
  assert.doesNotThrow(() => validateProvidedContext({ contextId: 'ctx-a' }, null));
  assert.doesNotThrow(() => checkReadContext({ tabId: 9001 }));
});

test('提供了 context 但没有上下文状态：E_CONTEXT_STALE（与动作一致）', () => {
  assert.throws(
    () => validateProvidedContext(null, 'ctx-a'),
    (error) => error.code === 'E_CONTEXT_STALE',
  );
  assert.throws(
    () => checkReadContext({ tabId: 9002, context: 'ctx-a' }),
    (error) => error.code === 'E_CONTEXT_STALE',
  );
});

test('匹配放行 / 不匹配报 E_CONTEXT_STALE', () => {
  const state = { contextId: 'ctx-a' };
  assert.doesNotThrow(() => validateProvidedContext(state, 'ctx-a'));
  assert.throws(
    () => validateProvidedContext(state, 'ctx-b'),
    (error) => error.code === 'E_CONTEXT_STALE',
  );
});

test('只读校验不消耗 strict 的一次性令牌', async () => {
  const source = fs.readFileSync(path.join(ROOT, 'extension', 'src', 'control.js'), 'utf8');
  const start = source.indexOf('export function validateProvidedContext');
  const end = source.indexOf('export function checkControl');
  assert.ok(start > 0 && end > start, '找不到 validateProvidedContext 定义');
  const block = source.slice(start, end);
  assert.doesNotMatch(block, /strictUsed/, 'read 的 context 校验不能写 strictUsed');
  // checkReadContext 走的是同一段纯函数；这里再用行为负控制确认 strict 状态未被改。
  const strictState = { contextId: 'ctx-a', policy: 'strict', strictUsed: new Set() };
  assert.doesNotThrow(() => validateProvidedContext(strictState, 'ctx-a'));
  assert.equal(strictState.strictUsed.size, 0, '只读校验后 strictUsed 必须仍为空');
});

test('read() 在触达页面之前完成 context 校验', async () => {
  const source = fs.readFileSync(path.join(ROOT, 'extension', 'src', 'tools', 'read.js'), 'utf8');
  const fnStart = source.indexOf('export async function read(params = {})');
  assert.ok(fnStart > 0, '找不到 read()');
  const checkIndex = source.indexOf('checkReadContext(', fnStart);
  const readIndex = source.indexOf('rawRead(params)', fnStart);
  assert.ok(checkIndex > fnStart && readIndex > checkIndex, 'checkReadContext 必须在 rawRead 之前');
  assert.match(source, /import \{ checkReadContext \} from '\.\.\/control\.js';/, 'read.js 必须引入 checkReadContext');

  const { read } = await import('../../extension/src/tools/read.js');
  await assert.rejects(
    read({ tabId: 9003, ref: '@e1', context: 'stale-context' }),
    (error) => error.code === 'E_CONTEXT_STALE',
  );
});
