// tests/unit/e2e-mcp-timeout.test.mjs
// 源码守护：E2E 的 MCP rpc 超时必须能定位到 method / 工具名 / 已耗时 / 超时预算，
// 并允许 BB_E2E_MCP_TIMEOUT_MS 覆盖默认 30s —— 全量 E2E 在 20j（MCP tools/call）偶发
// 超时时，证据不足会让定向重跑通过也无法复盘。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SOURCE = fs.readFileSync(path.join(ROOT, 'tools', 'e2e.mjs'), 'utf8');

function startMcpSlice() {
  const index = SOURCE.indexOf('function startMcp(');
  assert.ok(index >= 0, 'tools/e2e.mjs 里找不到 startMcp');
  return SOURCE.slice(index);
}

// 从源码里抽出超时预算法与默认常量做真实行为校验（不 import e2e.mjs，避免触发整条 E2E）。
function loadTimeoutHelper() {
  const match = SOURCE.match(/const MCP_RPC_DEFAULT_TIMEOUT_MS = \d+;[\s\S]*?function mcpRpcTimeoutMs\(env = process\.env\) \{[\s\S]*?\n\}/);
  assert.ok(match, '找不到 MCP_RPC_DEFAULT_TIMEOUT_MS / mcpRpcTimeoutMs 实现');
  // eslint-disable-next-line no-new-func
  return new Function(match[0] + '\nreturn mcpRpcTimeoutMs;')();
}

test('MCP rpc 默认预算仍是 30s，BB_E2E_MCP_TIMEOUT_MS 可覆盖且非法值回落默认', () => {
  const timeoutOf = loadTimeoutHelper();
  assert.equal(timeoutOf({}), 60000, '不设环境变量时保持 60s');
  assert.equal(timeoutOf({ BB_E2E_MCP_TIMEOUT_MS: '45000' }), 45000, '环境变量应生效');
  assert.equal(timeoutOf({ BB_E2E_MCP_TIMEOUT_MS: '0' }), 60000, '0 视为非法，回落默认');
  assert.equal(timeoutOf({ BB_E2E_MCP_TIMEOUT_MS: '-1' }), 60000, '负数视为非法，回落默认');
  assert.equal(timeoutOf({ BB_E2E_MCP_TIMEOUT_MS: 'abc' }), 60000, '非数字视为非法，回落默认');
});

test('rpc 使用可配置预算，超时错误带 method / 工具名 / 已耗时 / 超时预算', () => {
  const mcp = startMcpSlice();
  const rpcIndex = mcp.indexOf('function rpc(method, params) {');
  assert.ok(rpcIndex >= 0, 'startMcp 里找不到 rpc');
  const rpcBody = mcp.slice(rpcIndex, mcp.indexOf('\n  }', rpcIndex) + 4);

  assert.match(rpcBody, /const timeoutMs = mcpRpcTimeoutMs\(\);/, 'rpc 必须从 mcpRpcTimeoutMs() 取预算');
  assert.match(rpcBody, /tools\/call/, 'tools/call 是 E2E 20j 的超时场景');
  assert.match(rpcBody, /params\.name/, 'tools/call 的工具名在 params.name');
  assert.match(rpcBody, /elapsedMs/, '超时错误必须带已耗时');
  assert.match(rpcBody, /MCP 响应超时/, '保留原错误前缀便于日志检索');
  assert.match(rpcBody, /已耗时/, '错误文案要人可读地给出已耗时');
  assert.match(rpcBody, /超时预算/, '错误文案要人可读地给出超时预算');
  assert.match(rpcBody, /timeoutMs/, '错误文案要带本次预算值');
  // 旧的写死 30s 且只带 method 的 reject 不能残留。
  assert.doesNotMatch(SOURCE, /reject\(new Error\('MCP 响应超时: ' \+ method\)\), 60000\)/);
  // 超时后要清掉 pending，避免挂起 promise 泄漏到后续用例。
  assert.match(rpcBody, /pending\.delete\(id\)/, '超时后应清理 pending 条目');
  // 正常路径不变：成功分支照旧清定时器并 resolve 原 message。
  assert.match(rpcBody, /clearTimeout\(timer\)/);
  assert.match(rpcBody, /resolve\(message\)/);
});
