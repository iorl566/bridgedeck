// tests/unit/sync-filters.test.mjs —— A6：cooperate.sync 的观察过滤语义对齐外部协议。
//
// 三个面各测一处，都用真实模块 + 注入的 I/O 桩：
//   1. 扩展 `extension/src/control.js` 的 foldObservation（经 cooperateSync 真实入口）：
//      match_text 多串逐个匹配、context_lines 缺省 12 / 显式 0 仍是 0、行序与去重不变；
//   2. CLI 参数：`--match-text` 可重复 → 数组，单串仍是 string，`--context-lines` → 数字；
//   3. MCP `browser_cooperate_sync`：inputSchema 接受 string / array，run() 原样转发。
// 只读真实实现，不复制业务逻辑。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import http from 'node:http';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { validateMethodParams } from '../../lib/schemas.mjs';
import { createDebugBTools } from '../../mcp/tools-debug-b.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '..', '..');
const BRIDGE = path.join(REPO, 'cli', 'bridge.mjs');

// ---------------------------------------------------------------------------
// 扩展侧：真实 control.js（chrome 桩只提供它读的接口）
// ---------------------------------------------------------------------------

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
const pageResults = {};
const storage = {};
globalThis.chrome = {
  runtime: { getManifest: () => ({ version: '0.4.5' }), onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(), sendMessage: async () => ({}), getURL: (p) => 'chrome-extension://stub/' + p, lastError: null },
  storage: {
    local: { get: async (key) => (key && typeof key === 'object' ? {} : key ? { [key]: storage[key] } : {}), set: async (payload) => Object.assign(storage, payload), remove: async () => {} },
    session: { get: async (key) => (typeof key === 'string' && storage[key] !== undefined ? { [key]: storage[key] } : {}), set: async (payload) => Object.assign(storage, payload), remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  tabs: {
    onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
    query: async () => [],
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/sync', title: 'sync', index: 0, active: true }),
    create: async () => ({ id: 1 }),
    remove: async () => {},
    update: async () => ({}),
    captureVisibleTab: async () => 'data:image/png;base64,',
    async sendMessage() { return { ok: true }; },
  },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1, type: 'normal' }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
  debugger: { onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {}, sendCommand: async () => ({}) },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: {
    async executeScript(options) {
      const args = options && Array.isArray(options.args) ? options.args : null;
      if (args) {
        const name = String(args[0] || '');
        const result = Object.prototype.hasOwnProperty.call(pageResults, name) ? pageResults[name] : {};
        return [{ frameId: 0, result: { ok: true, result } }];
      }
      return [{ frameId: 0, result: pageResults.__cooperation || null }];
    },
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const { cooperateSync } = await import('../../extension/src/control.js');

let nextTabId = 700;

function stubPage(text) {
  pageResults.observe = { observation: text, revision: 1, url: 'https://example.test/sync', title: 'sync', refs: 1 };
  pageResults['media-progress'] = { playing: 0 };
  pageResults['ref-signatures'] = { signatures: [] };
  pageResults['frame-meta'] = { hidden: false };
  pageResults.__cooperation = null;
}

async function foldPage(text, params = {}) {
  stubPage(text);
  nextTabId += 1;
  const reply = await cooperateSync({ tabId: nextTabId, policy: 'target', ...params });
  return reply.observation.text;
}

function numberedText(count, hitIndex, hitLabel = 'HIT') {
  return Array.from({ length: count }, (_, index) => (index === hitIndex ? 'L' + index + ' ' + hitLabel : 'L' + index)).join('\n');
}

test('foldObservation：match_text 数组逐个匹配，命中任一的行都保留', async () => {
  const lines = Array.from({ length: 30 }, (_, index) => 'L' + index);
  lines[3] = 'L3 ALPHA';
  lines[25] = 'L25 BETA';
  const output = await foldPage(lines.join('\n'), { matchText: ['ALPHA', 'BETA'], contextLines: 0 });
  assert.ok(output.includes('L3 ALPHA'), '第一个 needle 的命中行必须保留');
  assert.ok(output.includes('L25 BETA'), '第二个 needle 的命中行必须保留');
  assert.ok(!output.includes('L4\n'), 'context=0 不应保留命中行之外的行');
  assert.ok(!output.includes('L24'), 'context=0 不应保留命中行之外的行');
  assert.match(output, /…\s*\(21 lines omitted\)/, '命中行之间应折叠为 omitted 标记');
  assert.match(output, /…\s*\(4 lines omitted\)/, '末尾未命中的行同样折叠');
});

test('foldObservation：context_lines 缺省 12（外部协议对齐）', async () => {
  const output = await foldPage(numberedText(40, 20), { matchText: 'HIT' });
  assert.ok(output.includes('L8'), '命中行上方第 12 行必须保留');
  assert.ok(!output.includes('\nL7\n') && !output.startsWith('L7\n'), '命中行上方第 13 行必须省略');
  assert.ok(output.includes('L32'), '命中行下方第 12 行必须保留');
  assert.ok(!output.includes('L33'), '命中行下方第 13 行必须省略');
  assert.match(output, /…\s*\(8 lines omitted\)/, '顶部 8 行（L0..L7）被折叠');
  assert.match(output, /…\s*\(7 lines omitted\)/, '底部 7 行（L33..L39）被折叠');
});

test('foldObservation：显式 context_lines=0 仍只保留命中行', async () => {
  const output = await foldPage(numberedText(40, 20), { matchText: 'HIT', contextLines: 0 });
  assert.equal(output.split('\n').filter((line) => line.startsWith('L20 ')).length, 1);
  assert.ok(!output.includes('L19'), '显式 0 不能被缺省值覆盖');
  assert.ok(!output.includes('L21'), '显式 0 不能被缺省值覆盖');
});

test('foldObservation：多串窗口重叠时按原行序去重，不重复输出', async () => {
  const text = ['L0 ALPHA', 'L1 a', 'L2 BETA', 'L3 b', 'L4 c', 'L5 d'].join('\n');
  const output = await foldPage(text, { matchText: ['ALPHA', 'BETA'], contextLines: 2 });
  const lines = output.split('\n');
  const kept = lines.filter((line) => line.startsWith('L'));
  assert.deepEqual(kept, ['L0 ALPHA', 'L1 a', 'L2 BETA', 'L3 b', 'L4 c'], '窗口重叠只保留一次且保持原序');
  assert.equal(lines.filter((line) => line === 'L2 BETA').length, 1, '重叠窗口不得重复输出');
  assert.match(output, /…\s*\(1 lines omitted\)/, 'L5 在窗口外被折叠');
});

test('foldObservation：重复 needle 不改变结果，context_lines 上限收敛到 20', async () => {
  const text = numberedText(40, 20);
  const deduped = await foldPage(text, { matchText: ['HIT', 'HIT'], contextLines: 1 });
  const single = await foldPage(text, { matchText: 'HIT', contextLines: 1 });
  assert.equal(deduped, single, '重复 needle 不应造成重复行');
  const capped = await foldPage(text, { matchText: 'HIT', contextLines: 999 });
  assert.equal(capped, text, 'context_lines 上限 20：40 行页面全部保留时原文不变');
});

test('foldObservation：没有命中时返回原文（既有语义不变）', async () => {
  const text = 'alpha\nbeta\ngamma';
  assert.equal(await foldPage(text, { matchText: ['NOPE'], contextLines: 0 }), text);
  assert.equal(await foldPage(text, { matchText: [], contextLines: 0 }), text);
});

// ---------------------------------------------------------------------------
// 协议 schema：string | string[]（最多 20 项）+ contentLines 0..20
// ---------------------------------------------------------------------------

test('cooperate.sync schema：matchText 接受 string / string[]，contextLines 0..20', () => {
  assert.deepEqual(validateMethodParams('cooperate.sync', { matchText: 'ALPHA' }), []);
  assert.deepEqual(validateMethodParams('cooperate.sync', { matchText: ['ALPHA', 'BETA'] }), []);
  assert.ok(validateMethodParams('cooperate.sync', { matchText: ['ALPHA', 7] }).length > 0);
  assert.ok(validateMethodParams('cooperate.sync', { matchText: new Array(21).fill('x') }).length > 0, '最多 20 串');
  assert.deepEqual(validateMethodParams('cooperate.sync', { contextLines: 0 }), []);
  assert.deepEqual(validateMethodParams('cooperate.sync', { contextLines: 20 }), []);
  assert.ok(validateMethodParams('cooperate.sync', { contextLines: 21 }).length > 0);
  assert.ok(validateMethodParams('cooperate.sync', { contextLines: -1 }).length > 0);
});

// ---------------------------------------------------------------------------
// MCP：inputSchema 允许两种形态，run() 原样转发
// ---------------------------------------------------------------------------

function makeSyncTool() {
  const calls = [];
  const tools = createDebugBTools({
    rpc: async (method, params) => {
      calls.push({ method, params });
      return { ok: true, method };
    },
    ensureSession: async () => 's-test',
    withSession: (sessionId, params) => ({ session: sessionId, ...params }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: 'D:/tmp',
    state: {},
  });
  return { tool: new Map(tools.map((entry) => [entry.name, entry])).get('browser_cooperate_sync'), calls };
}

test('MCP browser_cooperate_sync：match_text 声明 string 与 array 两种类型', () => {
  const { tool } = makeSyncTool();
  const schema = tool.inputSchema.properties.match_text;
  assert.deepEqual(schema.type, ['string', 'array']);
  assert.deepEqual(schema.items, { type: 'string' });
  assert.equal(schema.maxItems, 20);
  assert.equal(tool.inputSchema.additionalProperties, false);
  assert.equal(tool.inputSchema.properties.context_lines.maximum, 20);
});

test('MCP browser_cooperate_sync：string 形态原样转发，context_lines 转数字', async () => {
  const { tool, calls } = makeSyncTool();
  await tool.run({ match_text: 'ALPHA', context_lines: 12 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'cooperate.sync');
  assert.equal(calls[0].params.matchText, 'ALPHA');
  assert.equal(calls[0].params.contextLines, 12);
});

test('MCP browser_cooperate_sync：array 形态原样转发（不 String 化）', async () => {
  const { tool, calls } = makeSyncTool();
  await tool.run({ match_text: ['ALPHA', 'BETA'] });
  assert.deepEqual(calls[0].params.matchText, ['ALPHA', 'BETA']);
});

// ---------------------------------------------------------------------------
// CLI：--match-text 可重复 → 数组；单串仍是 string；--context-lines → 数字
// ---------------------------------------------------------------------------

function startFakeDaemon() {
  const requests = [];
  const sockets = new Set();
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (chunk) => { chunks.push(chunk); });
    req.on('end', () => {
      let body = {};
      try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch { /* 保持空 */ }
      requests.push(body);
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({
        ok: true,
        result: {
          control_policy: 'target',
          context_id: 'ctx-test',
          observation_id: 'obs-test',
          url: 'https://example.test/sync',
          title: 'sync',
          observation: { text: 'ok' },
        },
      }));
    });
    req.on('error', () => { /* 客户端可能已断开 */ });
  });
  server.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => resolve({
      port: server.address().port,
      requests,
      close: () => new Promise((done) => {
        for (const socket of sockets) socket.destroy();
        server.close(() => done());
      }),
    }));
  });
}

function makeHome(port) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-sync-filters-'));
  fs.writeFileSync(path.join(home, 'daemon.json'), JSON.stringify({ pid: process.pid, port, token: 'sync-filter-token' }));
  return home;
}

function runBridge(home, args) {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, [BRIDGE, ...args], {
      cwd: REPO,
      env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_AUTO_START: '0' },
    });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('close', (code) => resolve({ code, stdout, stderr }));
  });
}

async function cliSyncParams(argv) {
  const daemon = await startFakeDaemon();
  const home = makeHome(daemon.port);
  try {
    const result = await runBridge(home, ['cooperate', 'sync', ...argv, '--json']);
    assert.equal(result.code, 0, 'CLI 失败：' + result.stderr + result.stdout);
    const call = daemon.requests.find((request) => request && request.method === 'cooperate.sync');
    assert.ok(call, '未收到 cooperate.sync RPC：' + JSON.stringify(daemon.requests));
    return call.params;
  } finally {
    await daemon.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
}

test('CLI：--match-text 出现两次 → 数组透传', async () => {
  const params = await cliSyncParams(['--match-text', 'ALPHA', '--match-text', 'BETA']);
  assert.deepEqual(params.matchText, ['ALPHA', 'BETA']);
});

test('CLI：单个 --match-text 仍是 string（保持旧扩展兼容）', async () => {
  const params = await cliSyncParams(['--match-text', 'ALPHA']);
  assert.equal(params.matchText, 'ALPHA');
});

test('CLI：--context-lines 透传为数字，匹配外部协议缺省 12', async () => {
  const params = await cliSyncParams(['--match-text', 'ALPHA', '--context-lines', '12']);
  assert.equal(params.contextLines, 12);
  assert.equal(typeof params.contextLines, 'number');
});
