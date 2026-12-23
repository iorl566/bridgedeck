// R22：select/fill 目标语义错误码不再被 bridgeError 降级成 E_INTERNAL。
// 背景：protocol/errors.json 已登记 E_TARGET_NOT_FILLABLE / E_NOT_SELECT，
// 但 extension/src/errors.js 的 KNOWN_CODES 漏了它们 → page-lib 的 E_TARGET_NOT_FILLABLE
// 经 execPage 变成 E_INTERNAL，fill-actions 的 select 分支（selectProgrammaticFill）不可达。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { bridgeError, toWireError } from '../../extension/src/errors.js';
import { ERROR_CODES, normalizeErrorCode } from '../../lib/error-codes.mjs';

const read = (rel) => readFileSync(new URL('../../' + rel, import.meta.url), 'utf8');
const protocol = JSON.parse(read('protocol/errors.json'));

test('E_TARGET_NOT_FILLABLE / E_NOT_SELECT：协议已登记、bridgeError 不再降级、wire 保真', () => {
  for (const code of ['E_TARGET_NOT_FILLABLE', 'E_NOT_SELECT']) {
    assert.ok(protocol.codes.includes(code), code + ' 应在 protocol/errors.json 的 codes 里');
    assert.ok(code in ERROR_CODES, code + ' 应在 lib/error-codes.mjs 清单里');
    assert.equal(normalizeErrorCode(code), code);
    assert.equal(bridgeError(code, 'x').code, code, code + ' 被 bridgeError 降级了');
    assert.equal(toWireError(bridgeError(code, 'x', { phase: 'precondition' })).code, code);
    assert.deepEqual(toWireError(bridgeError(code, 'x', { phase: 'precondition' })).data, { phase: 'precondition' });
  }
  // 对照：真正未登记的码仍降级 E_INTERNAL（没有放松桥错误映射）。
  assert.equal(bridgeError('E_NOT_A_REAL_CODE', 'x').code, 'E_INTERNAL');
});

test('源码守护：errors.js 收录 select/fill 目标语义码；fill 的 E_TARGET_NOT_FILLABLE 分支与 select 路径仍在', () => {
  const errors = read('extension/src/errors.js');
  assert.match(errors, /'E_TARGET_NOT_FILLABLE'/, 'errors.js 缺少 E_TARGET_NOT_FILLABLE');
  assert.match(errors, /'E_NOT_SELECT'/, 'errors.js 缺少 E_NOT_SELECT');

  const fillActions = read('extension/src/tools/fill-actions.js');
  assert.match(fillActions, /error\.code === 'E_TARGET_NOT_FILLABLE'/, 'fill 快路径缺少 E_TARGET_NOT_FILLABLE 分支');
  assert.match(fillActions, /return selectProgrammaticFill\(params, tx\)/, 'fill 快路径缺少 selectProgrammaticFill 接线');
  assert.match(fillActions, /async function selectProgrammaticFill\(/, '缺少 selectProgrammaticFill 实现');

  // page-lib 侧确实用 pageError 抛这个码（经 execPage → bridgeError 暴露给扩展）。
  for (const part of ['extension/injected/parts/50-visual.part', 'extension/injected/parts/51-key-fill.part']) {
    assert.match(read(part), /E_TARGET_NOT_FILLABLE/, part + ' 不再抛 E_TARGET_NOT_FILLABLE');
  }
  // E_NOT_SELECT 是协议 select 语义码，transaction-ledger 已按“无副作用”处理。
  assert.match(read('extension/src/lib/transaction-ledger.js'), /'E_NOT_SELECT'/);
});
