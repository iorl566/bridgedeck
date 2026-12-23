// tests/unit/extension-error-codes.test.mjs —— 扩展 bridgeError 错误码与协议表/KNOWN_CODES 对齐守护。
// 背景：KNOWN_CODES 漏登记会让 page-lib/扩展里的合法错误码被降级成 E_INTERNAL（E_TARGET_NOT_FILLABLE、
// E_NOT_SELECT、E_BROWSER 都曾中招）。这里对「经 bridgeError 抛出的码」做全量守护。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { bridgeError, toWireError } from '../../extension/src/errors.js';
import { ERROR_CODES } from '../../lib/error-codes.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SKIP_DIRS = new Set(['vendor', 'generated', 'node_modules']);

function walk(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) walk(path.join(dir, entry.name), out);
    } else if (/\.(js|mjs)$/.test(entry.name)) {
      out.push(path.join(dir, entry.name));
    }
  }
  return out;
}

function bridgeErrorCodes() {
  const codes = new Map();
  for (const file of walk(path.join(ROOT, 'extension', 'src'))) {
    const rel = path.relative(ROOT, file).replaceAll('\\', '/');
    if (rel === 'extension/src/errors.js') continue;
    const source = readFileSync(file, 'utf8');
    for (const match of source.matchAll(/bridgeError\(\s*'([A-Z][A-Z0-9_]+)'/g)) {
      if (!codes.has(match[1])) codes.set(match[1], []);
      codes.get(match[1]).push(rel);
    }
  }
  return codes;
}

test('bridgeError 抛出的每个错误码都在协议错误码表与 KNOWN_CODES 中（不再降级 E_INTERNAL）', () => {
  const codes = bridgeErrorCodes();
  assert.ok(codes.size >= 30, '扫描到的 bridgeError 码过少：' + codes.size);
  const problems = [];
  for (const [code, files] of codes) {
    if (!(code in ERROR_CODES)) problems.push(code + ' 不在 lib/error-codes.mjs（' + [...new Set(files)].join(',') + '）');
    if (bridgeError(code, 'probe').code !== code) problems.push(code + ' 被 bridgeError 降级（' + [...new Set(files)].join(',') + '）');
  }
  assert.deepEqual(problems, [], 'bridgeError 错误码未登记：\n' + problems.join('\n'));
});

test('E_BROWSER / E_TARGET_NOT_FILLABLE / E_NOT_SELECT 不再降级，wire 保真', () => {
  for (const code of ['E_BROWSER', 'E_TARGET_NOT_FILLABLE', 'E_NOT_SELECT']) {
    assert.ok(code in ERROR_CODES, code + ' 应在协议错误码表');
    const error = bridgeError(code, 'probe', { phase: 'precondition' });
    assert.equal(error.code, code);
    const wire = toWireError(error);
    assert.equal(wire.code, code);
    assert.deepEqual(wire.data, { phase: 'precondition' });
  }
  assert.equal(bridgeError('E_NOT_A_REAL_CODE', 'x').code, 'E_INTERNAL', '未登记码仍应降级');
});
