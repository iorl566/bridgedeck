// tests/unit/mcp-hint.test.mjs —— R9/A24：MCP 报错提示要指向 MCP 工具，而不是 CLI 命令。
//
// 背景（reports/gap/global.json: A24，P2）：daemon 未运行时 mcp/server.mjs 的报错文案是
// “先运行 bridge status”——把 MCP 客户端支使去跑 CLI。R9 决策：改为指向 browser_status /
// 恢复剧本（tools/call 失败时 _meta['browser-bridge/recovery'] 的首步就是 browser_status）。
// 这里起真的 MCP stdio server（临时 BB_HOME，无 daemon.json），走 initialize + tools/call 看文案。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const MCP_SERVER = path.join(ROOT, 'mcp', 'server.mjs');

function startMcpClient(home) {
  const env = { ...process.env, BB_HOME: home };
  delete env.BB_PORT;
  delete env.BB_BIND;
  delete env.BB_TLS;
  const child = spawn(process.execPath, [MCP_SERVER], { cwd: ROOT, env });
  let stderr = '';
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  const pending = new Map();
  let seq = 0;
  const rl = readline.createInterface({ input: child.stdout });
  rl.on('line', (line) => {
    if (!line.trim()) return;
    let message;
    try { message = JSON.parse(line); } catch { return; }
    if (message.id === undefined || message.id === null) return;
    const entry = pending.get(message.id);
    if (!entry) return;
    pending.delete(message.id);
    clearTimeout(entry.timer);
    entry.resolve(message);
  });

  function rpc(method, params = {}, timeoutMs = 15000) {
    const id = ++seq;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error('MCP 响应超时：' + method + '；stderr=' + stderr));
      }, timeoutMs);
      pending.set(id, { resolve, timer });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  }

  return {
    child,
    rpc,
    stderr: () => stderr,
    close: async () => {
      for (const entry of pending.values()) {
        clearTimeout(entry.timer);
        entry.resolve(null);
      }
      pending.clear();
      try { child.stdin.end(); } catch { /* 忽略 */ }
      try { child.kill(); } catch { /* 忽略 */ }
    },
  };
}

test('daemon 未运行：MCP 报错指向 browser_status / 恢复剧本，不再只给 CLI 命令', async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-mcp-hint-'));
  const client = startMcpClient(home);
  t.after(async () => {
    await client.close();
    try { fs.rmSync(home, { recursive: true, force: true }); } catch { /* 忽略 */ }
  });

  const init = await client.rpc('initialize', {
    protocolVersion: '2024-11-05',
    capabilities: {},
    clientInfo: { name: 'mcp-hint-test' },
  });
  assert.ok(init && init.result, 'initialize 应成功；stderr=' + client.stderr());

  const reply = await client.rpc('tools/call', { name: 'browser_status', arguments: {} });
  assert.ok(reply && reply.result, 'tools/call 应返回错误结果而不是 JSON-RPC 错误；stderr=' + client.stderr());
  assert.equal(reply.result.isError, true, '没有 daemon.json 时 browser_status 应报错');

  const text = reply.result.content && reply.result.content[0] && reply.result.content[0].text;
  assert.equal(typeof text, 'string');
  assert.match(text, /browser_status/, '报错要指向 MCP 工具 browser_status：' + text);
  assert.match(text, /recovery|恢复剧本/, '报错要指向恢复剧本：' + text);
  assert.doesNotMatch(text, /bridge status/, '不应再让用户去跑 CLI 的 bridge status：' + text);

  const meta = reply.result._meta || {};
  assert.equal(meta['browser-bridge/errorCode'], 'E_DAEMON');
  const recovery = meta['browser-bridge/recovery'];
  assert.ok(recovery, '应携带结构化恢复剧本');
  assert.equal(recovery.code, 'E_DAEMON');
  assert.ok(recovery.nextStep, '恢复剧本应有下一步');
  assert.equal(recovery.nextStep.tool, 'browser_status', '恢复剧本第一步应指向 browser_status');
});
