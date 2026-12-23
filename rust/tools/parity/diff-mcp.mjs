#!/usr/bin/env node
// rust/tools/parity/diff-mcp.mjs
//
// MCP parity probe: Node MCP server vs Rust MCP server over stdio JSON-RPC.
//
// Both servers are spawned with an isolated BB_HOME, a dead port,
// BB_AUTO_START=0 and BB_NO_PROBE=1. After the initialize handshake the script
// compares:
//   1. initialize: protocolVersion, serverInfo, capabilities (and instructions
//      by hash/length only), with a capability delta summary
//   2. tools/list: count, order, names, descriptions and inputSchema hashes,
//      plus per-tool differences. Contract hashes from protocol/mcp-tools.json
//      are used as a baseline for both sides.
//   3. tools/call with an unknown tool: full JSON-RPC response shape
//   4. unknown JSON-RPC method: full error shape
//   5. surface: a fixed sequence of resources/*, prompts/* and completion/complete
//      requests replayed against both servers; responses are compared after
//      volatile timestamps/ages are normalised
//
// The Rust binary is the multicall binary and is invoked as `<bin> mcp` by
// default. Use RUST_BRIDGE_BIN / --rust-bin and --rust-args to point at another
// build or role spelling. The Node side is `node mcp/server.mjs`.
//
// Safety:
//   - inherited BB_* variables are removed; BB_HOME is a fresh temp directory
//   - the daemon port is a free port that is closed before the probe
//   - mcp-install is not involved; no client configuration is touched
//   - child processes are killed on timeout and in the final cleanup
//   - tokens and absolute home/repo paths are redacted from the report
//
// Usage:
//   node rust/tools/parity/diff-mcp.mjs
//   node rust/tools/parity/diff-mcp.mjs --json
//   node rust/tools/parity/diff-mcp.mjs --only=tools-list
//   node rust/tools/parity/diff-mcp.mjs --only=initialize,unknown-method
//   RUST_BRIDGE_BIN=rust/app/target/release/bridge.exe node rust/tools/parity/diff-mcp.mjs
//
// Exit codes:
//   0  every selected case matches
//   1  at least one difference or case/handshake error
//   2  setup problem: missing binary/entry, bad flags, no case selected

import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..', '..');
const NODE = process.execPath;
const SCHEMA = 'bridge.parity.mcp/1';
const MAX_CAPTURE = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS = 20000;
const INIT_PARAMS = {
  protocolVersion: '2024-11-05',
  capabilities: {},
  clientInfo: { name: 'parity-diff', version: '0.0.0' },
};
const UNKNOWN_TOOL = 'no_such_tool_parity';
const UNKNOWN_METHOD = 'no/such/method';
const CASE_IDS = ['initialize', 'tools-list', 'tools-call-unknown-tool', 'unknown-method', 'surface'];
// Surface sequence: every request is replayed against both servers in the same
// session; responses are compared after volatile timestamps/ages are normalised.
const SURFACE_SEQUENCE = [
  ['resources/list', {}],
  ['resources/list', { limit: 3 }],
  ['resources/list', { cursor: 'bb1.resources.3', limit: 3 }],
  ['resources/list', { kind: 'skill-main' }],
  ['resources/list', { query: 'protocol' }],
  ['resources/list', { mimeType: 'text/markdown' }],
  ['resources/list', { sort: 'priority', limit: 4 }],
  ['resources/list', { limit: 0 }],
  ['resources/list', { cursor: 'garbage' }],
  ['resources/templates/list', {}],
  ['resources/templates/list', { limit: 2 }],
  ['resources/templates/list', { cursor: 'bb1.templates.2', limit: 2 }],
  ['resources/templates/list', { cursor: 'garbage' }],
  ['resources/read', { uri: 'bridge://skill/SKILL.md' }],
  ['resources/read', { uri: 'bridge://skill/references/environment.md' }],
  ['resources/read', { uri: 'bridge://protocol/summary' }],
  ['resources/read', { uri: 'bridge://update/state' }],
  ['resources/read', { uri: 'bridge://observation/latest' }],
  ['resources/read', { uri: 'bridge://debug/evidence/latest' }],
  ['resources/read', { uri: 'bridge://debug/journal/latest' }],
  ['resources/read', { uri: 'bridge://protocol/summary?limit=100' }],
  ['resources/read', { uri: 'bridge://protocol/summary?limit=100&cursor=100' }],
  ['resources/read', { uri: 'bridge://protocol/summary?nope=1' }],
  ['resources/read', { uri: 'bridge://skill/references/not-a-real.md' }],
  ['resources/read', { uri: 'bridge://skill/references/..%2F..%2Fpackage.json' }],
  ['resources/read', { uri: 'bridge://nope' }],
  ['resources/read', { uri: 42 }],
  ['prompts/list', {}],
  ['prompts/list', { limit: 3 }],
  ['prompts/list', { cursor: 'bb1.prompts.3', limit: 3 }],
  ['prompts/list', { cursor: 'bb1.resources.0' }],
  ['prompts/get', { name: 'browser_task_brief', arguments: { task: '登录并查看订单', url: 'https://example.test/' } }],
  ['prompts/get', { name: 'browser_task_brief', arguments: { task: '检查页面' } }],
  ['prompts/get', { name: 'debug_investigation', arguments: { symptom: '点击后无响应', target: '#submit' } }],
  ['prompts/get', { name: 'cooperation_handoff', arguments: { reason: '需要人工完成验证码', session: 's1' } }],
  ['prompts/get', { name: 'recipe_from_session', arguments: { goal: '登录后导出订单', session: 's1' } }],
  ['prompts/get', { name: 'page_action_plan', arguments: { goal: '打开订单详情', constraints: '不要提交表单' } }],
  ['prompts/get', { name: 'har_analysis', arguments: { source: 'latest', focus: 'errors' } }],
  ['prompts/get', { name: 'har_analysis', arguments: { source: 'run-1.har' } }],
  ['prompts/get', { name: 'network_diagnosis', arguments: { symptom: 'WebSocket 断开', url: 'https://example.test/ws', layer: 'websocket' } }],
  ['prompts/get', { name: 'longshot_recovery', arguments: { failure: 'gap', url: 'https://example.test/long' } }],
  ['prompts/get', { name: 'longshot_recovery', arguments: { failure: 'crash' } }],
  ['prompts/get', { name: 'video_verify', arguments: { recording: 'rec-1', checks: 'sidx' } }],
  ['prompts/get', { name: 'video_verify', arguments: { recording: 'rec-1' } }],
  ['prompts/get', { name: 'har_analysis', arguments: { source: 'latest' }, version: '1.0.0' }],
  ['prompts/get', { name: 'har_analysis', arguments: { source: 'latest' }, version: '9.9.9' }],
  ['prompts/get', { name: 'har_analysis', arguments: { source: 'latest' }, version: 'abc' }],
  ['prompts/get', { name: 'nope_prompt', arguments: {} }],
  ['prompts/get', { name: 'debug_investigation', arguments: {} }],
  ['prompts/get', { name: 'longshot_recovery', arguments: { failure: 'nope' } }],
  ['prompts/get', { name: 'browser_task_brief', arguments: { task: 'x', extra: 'y' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: '' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: 'err' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: 'zzz' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'browser_task_brief' }, argument: { name: 'task', value: 'x' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'cooperation_handoff' }, argument: { name: 'session', value: '' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'source', value: 'lat' } }],
  ['completion/complete', { ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' }, argument: { name: 'name', value: '' } }],
  ['completion/complete', { ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' }, argument: { name: 'name', value: '' }, limit: 2 }],
  ['completion/complete', { ref: { type: 'ref/resource', uri: 'bridge://observation/{session}' }, argument: { name: 'session', value: '' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'nope_prompt' }, argument: { name: 'x', value: '' } }],
  ['completion/complete', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'nope', value: '' } }],
  ['completion/complete', { ref: { type: 'ref/resource', uri: 'bridge://observation/{session}' }, argument: { name: 'wrong', value: '' } }],
  ['resources/subscribe', { uri: 'bridge://protocol/summary' }],
  ['resources/subscribe', { uri: 'bridge://protocol/summary' }],
  ['resources/subscribe', { uri: 'bridge://observation/s-fake' }],
  ['resources/subscribe', { uri: 'bridge://nope' }],
  ['resources/subscribe', {}],
  ['resources/list', {}],
  ['resources/unsubscribe', { uri: 'bridge://protocol/summary' }],
  ['resources/unsubscribe', { uri: 'bridge://observation/never' }],
  ['resources/list', {}],
];

const argv = process.argv.slice(2);

const USAGE = `Node vs Rust MCP parity diff

Usage:
  node rust/tools/parity/diff-mcp.mjs [options]

Options:
  --json                    print the JSON report (it is also written to --out)
  --only=a,b                select cases: initialize, tools-list,
                            tools-call-unknown-tool, unknown-method, surface
  --timeout=MS              per-request timeout in ms (default ${DEFAULT_TIMEOUT_MS})
  --contract=PATH           tool contract (default protocol/mcp-tools.json)
  --rust-bin=PATH           Rust multicall binary (default RUST_BRIDGE_BIN or
                            rust/target/release/bridge[.exe])
  --rust-args=ARGS          arguments used to start the Rust MCP role; comma
                            separated or a JSON array (default: mcp)
  --node-mcp=PATH           Node MCP server entry (default mcp/server.mjs)
  --out=PATH                JSON report path (default .tmp/parity/diff-mcp.json)
  --no-out                  do not write a report file
  --help, -h                show this help

Notes:
  The handshake (initialize + notifications/initialized) always runs before the
  selected cases. The server is started as "<rust-bin> <rust-args...>" and as
  "node <node-mcp>". mcp-install is not used and no client configuration is
  written.
`;

function argValue(name) {
  const eq = argv.find((a) => a.startsWith(name + '='));
  if (eq) return eq.slice(name.length + 1);
  const index = argv.indexOf(name);
  if (index >= 0) {
    const next = argv[index + 1];
    if (next !== undefined && !next.startsWith('--')) return next;
  }
  return null;
}

function listArg(name) {
  const raw = argValue(name);
  if (raw === null) return [];
  return raw.split(',').map((item) => item.trim()).filter(Boolean);
}

function intArg(name, fallback) {
  const raw = argValue(name);
  if (raw === null) return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1) return NaN;
  return value;
}

function parseArgsValue(raw) {
  const text = String(raw || '').trim();
  if (text.startsWith('[')) {
    try {
      const parsed = JSON.parse(text);
      if (Array.isArray(parsed)) return parsed.map((item) => String(item));
    } catch {
      /* fall through to comma split */
    }
  }
  return text.split(',').map((item) => item.trim()).filter(Boolean);
}

function resolveFromRoot(value) {
  return path.isAbsolute(value) ? path.normalize(value) : path.resolve(ROOT, value);
}

function rel(target) {
  const relative = path.relative(ROOT, target);
  return relative && !relative.startsWith('..') ? relative.split(path.sep).join('/') : target;
}

function round(value, digits = 1) {
  return Number(Number(value).toFixed(digits));
}

function sha256(text) {
  return crypto.createHash('sha256').update(String(text)).digest('hex');
}

function stable(value) {
  return JSON.stringify(value, (key, item) => {
    if (item && typeof item === 'object' && !Array.isArray(item)) {
      return Object.fromEntries(Object.keys(item).sort().map((k) => [k, item[k]]));
    }
    return item;
  });
}

function redactText(text) {
  let out = String(text === null || text === undefined ? '' : text);
  out = out.replace(/\b(Bearer)\s+[A-Za-z0-9._~+/=-]+/gi, '$1 <redacted>');
  out = out.replace(/((?:token|secret|password|authorization|api[_-]?key)\s*[=:]\s*["']?)([^\s"',;}\]]+)/gi, '$1<redacted>');
  out = out.replace(/([?&](?:token|key|secret)=)[^&\s]+/gi, '$1<redacted>');
  out = out.replace(/\b[a-f0-9]{40,}\b/gi, '<redacted-hex>');
  return out;
}

function makeNormalizer(home) {
  const placeholders = [
    [home, '<BB_HOME>'],
    [os.homedir(), '<home>'],
    [ROOT, '<repo>'],
  ].filter(([needle]) => needle && needle.length > 1);
  const variants = [];
  for (const [needle, label] of placeholders) {
    const seen = new Set();
    for (const value of [needle, needle.replace(/\\/g, '/'), needle.replace(/\\/g, '\\\\')]) {
      if (value && !seen.has(value)) {
        seen.add(value);
        variants.push([value, label]);
      }
    }
  }
  variants.sort((a, b) => b[0].length - a[0].length);
  return function normalize(text, max = 240) {
    let out = redactText(text);
    for (const [needle, label] of variants) out = out.split(needle).join(label);
    out = out.replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?/g, '<timestamp>');
    out = out.replace(/127\.0\.0\.1:\d+/g, '127.0.0.1:<port>');
    if (max && out.length > max) out = out.slice(0, max - 3) + '...';
    return out;
  };
}

function preview(value, normalize, max = 160) {
  let text;
  if (typeof value === 'string') text = value;
  else {
    try {
      text = JSON.stringify(value);
    } catch {
      text = String(value);
    }
  }
  if (text === undefined) text = String(value);
  return normalize(text, max);
}

function fileMeta(target) {
  try {
    const stat = fs.statSync(target);
    return {
      path: rel(target),
      exists: true,
      size: stat.size,
      sha256: sha256(fs.readFileSync(target)),
    };
  } catch (error) {
    return { path: rel(target), exists: false, error: String((error && error.message) || error) };
  }
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = address && typeof address === 'object' ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

function isolatedEnv(home, port) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (/^BB_/i.test(key)) continue;
    env[key] = value;
  }
  env.BB_HOME = home;
  env.BB_PORT = String(port);
  env.BB_AUTO_START = '0';
  env.BB_NO_PROBE = '1';
  env.DSH_HOME = path.join(home, 'dsh-home');
  return env;
}

// ---------------------------------------------------------------------------
// Normalisation and diffing
// ---------------------------------------------------------------------------

const VOLATILE_KEY =
  /^(?:pid|port|uptimeMs|startedAt|startedAtMs|startTime|createdAt|updatedAt|connectedAt|servedAt|completedAt|lastSeenAt|timestamp|at|ts|now|elapsedMs|durationMs|tookMs|waitedMs|latencyMs|pollIntervalMs|heartbeatMs|subscribedAt|lastNotifiedAt|ageMs|longestIdleMs)$/i;
const SECRET_KEY = /^(?:token|secret|password|authorization|api[_-]?key|credential|credentials)$/i;

function normalizeValue(value, keyHint, normalize) {
  if (value === null || value === undefined) return value;
  if (typeof value === 'string') {
    if (SECRET_KEY.test(keyHint)) return '<redacted>';
    if (VOLATILE_KEY.test(keyHint)) return `<${keyHint}>`;
    return normalize(value, 0);
  }
  if (typeof value === 'number' || typeof value === 'boolean') {
    if (SECRET_KEY.test(keyHint)) return '<redacted>';
    if (VOLATILE_KEY.test(keyHint)) return `<${keyHint}>`;
    return value;
  }
  if (Array.isArray(value)) return value.map((item) => normalizeValue(item, keyHint, normalize));
  if (typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = normalizeValue(value[key], key, normalize);
    return out;
  }
  return value;
}

function kindOf(value) {
  return value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value;
}

function diffValues(a, b, normalize, pointer = '', out = []) {
  const ta = kindOf(a);
  const tb = kindOf(b);
  if (ta !== tb) {
    out.push({
      pointer: pointer || '/',
      kind: 'type',
      node: preview(a, normalize),
      rust: preview(b, normalize),
    });
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) {
      out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    }
    const allScalar = (list) => list.every((item) => item === null || typeof item !== 'object');
    if (allScalar(a) && allScalar(b)) {
      const onlyNode = a.filter((item) => !b.includes(item));
      const onlyRust = b.filter((item) => !a.includes(item));
      if (onlyNode.length || onlyRust.length) {
        out.push({
          pointer: pointer || '/',
          kind: 'array-items',
          onlyNode: onlyNode.map((item) => preview(item, normalize, 80)),
          onlyRust: onlyRust.map((item) => preview(item, normalize, 80)),
        });
      }
      const aCommon = a.filter((item) => b.includes(item));
      const bCommon = b.filter((item) => a.includes(item));
      if (JSON.stringify(aCommon) !== JSON.stringify(bCommon)) {
        out.push({
          pointer: pointer || '/',
          kind: 'array-order',
          node: preview(aCommon, normalize, 120),
          rust: preview(bCommon, normalize, 120),
        });
      }
    } else {
      for (let i = 0; i < Math.min(a.length, b.length); i += 1) {
        diffValues(a[i], b[i], normalize, `${pointer}/${i}`, out);
      }
    }
    return out;
  }
  if (ta === 'object') {
    const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
    for (const key of keys) {
      if (!(key in a)) {
        out.push({
          pointer: `${pointer}/${key}`,
          kind: 'extra-in-rust',
          rust: preview(b[key], normalize),
        });
      } else if (!(key in b)) {
        out.push({
          pointer: `${pointer}/${key}`,
          kind: 'missing-in-rust',
          node: preview(a[key], normalize),
        });
      } else {
        diffValues(a[key], b[key], normalize, `${pointer}/${key}`, out);
      }
    }
    return out;
  }
  if (a !== b) {
    out.push({
      pointer: pointer || '/',
      kind: 'value',
      node: preview(a, normalize),
      rust: preview(b, normalize),
    });
  }
  return out;
}

// ---------------------------------------------------------------------------
// Child process management
// ---------------------------------------------------------------------------

const activeChildren = new Set();

function killTree(child) {
  if (!child || !child.pid) return;
  if (process.platform === 'win32') {
    try {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
        stdio: 'ignore',
        timeout: 5000,
        windowsHide: true,
      });
    } catch {
      /* fall through to child.kill */
    }
  }
  try {
    child.kill('SIGKILL');
  } catch {
    /* already gone */
  }
}

function cleanupChildren() {
  for (const child of activeChildren) killTree(child);
  activeChildren.clear();
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

// ---------------------------------------------------------------------------
// Minimal newline-delimited JSON-RPC client over stdio
// ---------------------------------------------------------------------------

class McpClient {
  constructor(label, exe, args, env) {
    this.label = label;
    this.exe = exe;
    this.args = args;
    this.nextId = 1;
    this.pending = new Map();
    this.messages = [];
    this.notifications = [];
    this.orphans = [];
    this.badLines = [];
    this.stderr = '';
    this.stdinError = null;
    this.spawnError = null;
    this.exited = undefined;

    this.child = spawn(exe, args, {
      cwd: ROOT,
      env,
      stdio: ['pipe', 'pipe', 'pipe'],
      windowsHide: true,
    });
    activeChildren.add(this.child);

    this.child.on('error', (error) => {
      this.spawnError = String((error && error.message) || error);
      this.failPending(new Error(`${label} spawn error: ${this.spawnError}`));
      if (this.child.pid === undefined) this.exited = null;
    });
    this.child.stdin.on('error', (error) => {
      this.stdinError = String((error && error.message) || error);
    });
    this.child.stderr.on('data', (chunk) => {
      if (this.stderr.length < MAX_CAPTURE) this.stderr += chunk;
    });

    const reader = readline.createInterface({ input: this.child.stdout });
    reader.on('line', (line) => {
      const trimmed = line.trim();
      if (!trimmed) return;
      let message;
      try {
        message = JSON.parse(trimmed);
      } catch {
        this.badLines.push(redactText(trimmed.slice(0, 200)));
        return;
      }
      this.messages.push(message);
      if (message && message.id !== undefined && this.pending.has(message.id)) {
        const waiter = this.pending.get(message.id);
        this.pending.delete(message.id);
        waiter.resolve(message);
      } else if (message && message.method !== undefined) {
        this.notifications.push(message);
      } else if (message && message.id !== undefined) {
        this.orphans.push(message);
      }
    });
    this.child.on('close', (code) => {
      this.exited = code === undefined ? null : code;
      activeChildren.delete(this.child);
      this.failPending(new Error(`${label} exited (code=${this.exited})`));
    });
  }

  failPending(error) {
    for (const [id, waiter] of this.pending) {
      this.pending.delete(id);
      waiter.reject(error);
    }
  }

  send(message) {
    if (this.spawnError) throw new Error(`${this.label} spawn error: ${this.spawnError}`);
    if (this.exited !== undefined) throw new Error(`${this.label} already exited (code=${this.exited})`);
    try {
      this.child.stdin.write(JSON.stringify(message) + '\n');
    } catch (error) {
      throw new Error(`${this.label} write failed: ${String((error && error.message) || error)}`);
    }
  }

  notify(method, params) {
    this.send({ jsonrpc: '2.0', method, ...(params !== undefined ? { params } : {}) });
  }

  request(method, params, timeoutMs) {
    return new Promise((resolve, reject) => {
      if (this.spawnError) {
        reject(new Error(`${this.label} spawn error: ${this.spawnError}`));
        return;
      }
      if (this.exited !== undefined) {
        reject(new Error(`${this.label} already exited (code=${this.exited})`));
        return;
      }
      const id = this.nextId++;
      let timer = null;
      const waiter = {
        resolve: (message) => {
          if (timer) clearTimeout(timer);
          resolve(message);
        },
        reject: (error) => {
          if (timer) clearTimeout(timer);
          reject(error);
        },
      };
      timer = setTimeout(() => {
        this.pending.delete(id);
        killTree(this.child);
        reject(new Error(`${this.label} timeout after ${timeoutMs}ms waiting for ${method}`));
      }, timeoutMs);
      this.pending.set(id, waiter);
      try {
        this.send({ jsonrpc: '2.0', id, method, ...(params !== undefined ? { params } : {}) });
      } catch (error) {
        this.pending.delete(id);
        clearTimeout(timer);
        reject(error);
      }
    });
  }

  async initialize(params, timeoutMs) {
    try {
      const response = await this.request('initialize', params, timeoutMs);
      if (!response || !response.result) {
        const detail =
          response && response.error ? JSON.stringify(response.error).slice(0, 240) : 'response has no result';
        return { response, error: `${this.label} initialize failed: ${detail}` };
      }
      return { response, error: null };
    } catch (error) {
      return { response: null, error: String((error && error.message) || error) };
    }
  }

  async close() {
    if (this.exited !== undefined || this.spawnError) {
      activeChildren.delete(this.child);
      return;
    }
    try {
      this.child.stdin.end();
    } catch {
      /* ignore */
    }
    const deadline = Date.now() + 2500;
    while (this.exited === undefined && Date.now() < deadline) await sleep(50);
    if (this.exited === undefined) {
      killTree(this.child);
      const second = Date.now() + 1500;
      while (this.exited === undefined && Date.now() < second) await sleep(50);
    }
    activeChildren.delete(this.child);
  }
}

// ---------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------

function pickResponse(response) {
  const out = {};
  if (response && response.jsonrpc !== undefined) out.jsonrpc = response.jsonrpc;
  if (response && response.result !== undefined) out.result = response.result;
  if (response && response.error !== undefined) out.error = response.error;
  return out;
}

function initCore(result) {
  return {
    protocolVersion: result.protocolVersion,
    serverInfo: result.serverInfo,
    capabilities: result.capabilities,
  };
}

function capabilitySummary(nodeCapabilities, rustCapabilities) {
  const nodeCaps = nodeCapabilities && typeof nodeCapabilities === 'object' ? nodeCapabilities : {};
  const rustCaps = rustCapabilities && typeof rustCapabilities === 'object' ? rustCapabilities : {};
  const nodeKeys = Object.keys(nodeCaps).sort();
  const rustKeys = Object.keys(rustCaps).sort();
  const nodeExp =
    nodeCaps.experimental && typeof nodeCaps.experimental === 'object' ? nodeCaps.experimental : {};
  const rustExp =
    rustCaps.experimental && typeof rustCaps.experimental === 'object' ? rustCaps.experimental : {};
  const nodeExpKeys = Object.keys(nodeExp).sort();
  const rustExpKeys = Object.keys(rustExp).sort();
  const nodeWire = nodeExp['browser-bridge/wire'] || {};
  const rustWire = rustExp['browser-bridge/wire'] || {};
  const nodeMethods = Array.isArray(nodeWire.methods) ? nodeWire.methods : [];
  const rustMethods = Array.isArray(rustWire.methods) ? rustWire.methods : [];
  return {
    nodeKeys,
    rustKeys,
    onlyNode: nodeKeys.filter((key) => !rustKeys.includes(key)),
    onlyRust: rustKeys.filter((key) => !nodeKeys.includes(key)),
    experimental: {
      nodeKeys: nodeExpKeys,
      rustKeys: rustExpKeys,
      onlyNode: nodeExpKeys.filter((key) => !rustExpKeys.includes(key)),
      onlyRust: rustExpKeys.filter((key) => !nodeExpKeys.includes(key)),
    },
    wire: {
      nodeMethods,
      rustMethods,
      onlyNode: nodeMethods.filter((method) => !rustMethods.includes(method)),
      onlyRust: rustMethods.filter((method) => !nodeMethods.includes(method)),
    },
  };
}

function compareInitialize(context, normalize) {
  const { nodeInit, rustInit } = context;
  const base = {
    id: 'initialize',
    nodeError: nodeInit.error,
    rustError: rustInit.error,
  };
  if (nodeInit.error || rustInit.error) {
    const diffs = [];
    if (nodeInit.error) diffs.push({ pointer: '/', kind: 'initialize-failed', node: nodeInit.error, rust: 'ok' });
    if (rustInit.error) diffs.push({ pointer: '/', kind: 'initialize-failed', node: 'ok', rust: rustInit.error });
    return { ...base, verdict: 'diff', diffs };
  }

  const nodeResult = nodeInit.response.result;
  const rustResult = rustInit.response.result;
  const nodeNormCore = normalizeValue(initCore(nodeResult), '', normalize);
  const rustNormCore = normalizeValue(initCore(rustResult), '', normalize);
  const coreDiffs = diffValues(nodeNormCore, rustNormCore, normalize);

  const nodeInstructions = typeof nodeResult.instructions === 'string' ? nodeResult.instructions : '';
  const rustInstructions = typeof rustResult.instructions === 'string' ? rustResult.instructions : '';
  const instructions = {
    equal: nodeInstructions === rustInstructions,
    nodeSha256: sha256(nodeInstructions),
    rustSha256: sha256(rustInstructions),
    nodeChars: nodeInstructions.length,
    rustChars: rustInstructions.length,
    informational: 'text is not printed; only hashes and lengths are compared',
  };
  const diffs = [...coreDiffs];
  if (!instructions.equal) {
    diffs.push({
      pointer: '/instructions',
      kind: 'value',
      node: `sha256:${instructions.nodeSha256.slice(0, 12)}... (${instructions.nodeChars} chars)`,
      rust: `sha256:${instructions.rustSha256.slice(0, 12)}... (${instructions.rustChars} chars)`,
    });
  }

  const nodeServer = normalizeValue(nodeResult.serverInfo, '', normalize);
  const rustServer = normalizeValue(rustResult.serverInfo, '', normalize);
  const serverInfoDiffs = diffValues(nodeServer, rustServer, normalize);
  const nodeProtocol = nodeResult.protocolVersion;
  const rustProtocol = rustResult.protocolVersion;

  return {
    ...base,
    verdict: diffs.length ? 'diff' : 'match',
    diffs,
    protocolVersion: {
      node: nodeProtocol,
      rust: rustProtocol,
      match: nodeProtocol === rustProtocol,
    },
    serverInfo: {
      node: nodeServer,
      rust: rustServer,
      match: serverInfoDiffs.length === 0,
      diffs: serverInfoDiffs,
    },
    capabilities: {
      ...capabilitySummary(nodeResult.capabilities, rustResult.capabilities),
      diffCount: coreDiffs.filter((item) => item.pointer.startsWith('/capabilities')).length,
    },
    instructions,
    instructionDiff: instructions.equal ? null : { pointer: '/instructions', equal: false },
  };
}

function toolEntries(tools) {
  return tools.map((tool) => ({
    name: tool.name,
    title: tool.title,
    description: tool.description,
    inputSchema: tool.inputSchema,
    annotations: tool.annotations,
    _meta: tool._meta,
  }));
}

function requiredToolEntries(tools) {
  return tools.map((tool) => ({
    name: tool.name,
    description: tool.description,
    inputSchema: tool.inputSchema,
  }));
}

function compareToolsList(context, normalize, contractInfo) {
  const { nodeObs, rustObs, nodeError, rustError } = context;
  const base = { id: 'tools-list', nodeError, rustError };
  if (nodeError || rustError || !nodeObs || !rustObs) {
    const diffs = [];
    if (nodeError) diffs.push({ pointer: '/', kind: 'case-failed', node: nodeError, rust: 'ok' });
    if (rustError) diffs.push({ pointer: '/', kind: 'case-failed', node: 'ok', rust: rustError });
    return { ...base, verdict: 'diff', diffs };
  }

  const nodeTools = Array.isArray(nodeObs.tools) ? nodeObs.tools : [];
  const rustTools = Array.isArray(rustObs.tools) ? rustObs.tools : [];
  const nodeNames = nodeTools.map((tool) => tool.name);
  const rustNames = rustTools.map((tool) => tool.name);
  const nodeDescriptions = nodeTools.map((tool) => tool.description);
  const rustDescriptions = rustTools.map((tool) => tool.description);
  const nodeSchemas = nodeTools.map((tool) => tool.inputSchema);
  const rustSchemas = rustTools.map((tool) => tool.inputSchema);

  const nodeRequired = requiredToolEntries(nodeTools);
  const rustRequired = requiredToolEntries(rustTools);
  const nodeEntries = toolEntries(nodeTools);
  const rustEntries = toolEntries(rustTools);
  const nodeRequiredHash = sha256(stable(nodeRequired));
  const rustRequiredHash = sha256(stable(rustRequired));
  const nodeEntriesHash = sha256(stable(nodeEntries));
  const rustEntriesHash = sha256(stable(rustEntries));

  const countMatch = nodeTools.length === rustTools.length;
  const orderMatch =
    nodeNames.length === rustNames.length && nodeNames.every((name, index) => name === rustNames[index]);
  const missingNames = nodeNames.filter((name) => !rustNames.includes(name));
  const extraNames = rustNames.filter((name) => !nodeNames.includes(name));
  const descEqual =
    nodeDescriptions.length === rustDescriptions.length &&
    nodeDescriptions.every((text, index) => text === rustDescriptions[index]);
  const schemaEqual =
    nodeSchemas.length === rustSchemas.length &&
    nodeSchemas.every((schema, index) => stable(schema) === stable(rustSchemas[index]));

  const nameMismatches = [];
  const descMismatches = [];
  const schemaMismatches = [];
  const schemaKeyOrderOnly = [];
  let titleMismatch = 0;
  let annotationsMismatch = 0;
  let metaMismatch = 0;
  const max = Math.max(nodeTools.length, rustTools.length);
  for (let i = 0; i < max; i += 1) {
    const n = nodeTools[i];
    const r = rustTools[i];
    if (!n || !r) continue;
    if (n.name !== r.name) nameMismatches.push({ index: i, node: n.name, rust: r.name });
    if (n.description !== r.description) {
      descMismatches.push({
        index: i,
        name: n.name,
        node: preview(n.description, normalize, 120),
        rust: preview(r.description, normalize, 120),
      });
    }
    if (stable(n.inputSchema) !== stable(r.inputSchema)) {
      const schemaDiffs = diffValues(
        normalizeValue(n.inputSchema, '', normalize),
        normalizeValue(r.inputSchema, '', normalize),
        normalize,
      ).slice(0, 8);
      schemaMismatches.push({ index: i, name: n.name, diffs: schemaDiffs });
    } else if (JSON.stringify(n.inputSchema) !== JSON.stringify(r.inputSchema)) {
      schemaKeyOrderOnly.push(n.name);
    }
    if (n.title !== r.title) titleMismatch += 1;
    if (stable(n.annotations) !== stable(r.annotations)) annotationsMismatch += 1;
    if (stable(n._meta) !== stable(r._meta)) metaMismatch += 1;
  }

  const diffs = [];
  if (!countMatch) diffs.push({ pointer: '/tools', kind: 'array-length', node: nodeTools.length, rust: rustTools.length });
  if (!orderMatch) {
    diffs.push({
      pointer: '/tools/order',
      kind: 'value',
      node: preview(nodeNames, normalize, 160),
      rust: preview(rustNames, normalize, 160),
    });
  }
  for (const item of nameMismatches.slice(0, 10)) {
    diffs.push({ pointer: `/tools/${item.index}/name`, kind: 'value', node: item.node, rust: item.rust });
  }
  for (const item of descMismatches.slice(0, 10)) {
    diffs.push({
      pointer: `/tools/${item.index}/description`,
      kind: 'value',
      node: item.node,
      rust: item.rust,
    });
  }
  for (const item of schemaMismatches.slice(0, 10)) {
    for (const schemaDiff of item.diffs.slice(0, 4)) {
      diffs.push({
        pointer: `/tools/${item.index}/inputSchema${schemaDiff.pointer === '/' ? '' : schemaDiff.pointer}`,
        kind: schemaDiff.kind,
        ...(schemaDiff.node !== undefined ? { node: schemaDiff.node } : {}),
        ...(schemaDiff.rust !== undefined ? { rust: schemaDiff.rust } : {}),
      });
    }
  }

  const nodeListMeta = normalizeValue(nodeObs.meta, '', normalize);
  const rustListMeta = normalizeValue(rustObs.meta, '', normalize);
  const metaEqual = stable(nodeListMeta) === stable(rustListMeta);
  const fullEntriesEqual = nodeEntriesHash === rustEntriesHash;
  const requiredMatch =
    countMatch &&
    orderMatch &&
    missingNames.length === 0 &&
    extraNames.length === 0 &&
    descEqual &&
    schemaEqual &&
    nameMismatches.length === 0;

  return {
    ...base,
    verdict: requiredMatch ? 'match' : 'diff',
    diffs,
    counts: { node: nodeTools.length, rust: rustTools.length, contract: contractInfo.count },
    countMatch,
    order: { match: orderMatch, node: nodeNames, rust: rustNames },
    names: {
      match: missingNames.length === 0 && extraNames.length === 0 && nameMismatches.length === 0,
      missingInRust: missingNames,
      extraInRust: extraNames,
      mismatched: nameMismatches.slice(0, 20),
    },
    descriptions: {
      match: descEqual,
      mismatchedCount: descMismatches.length,
      mismatched: descMismatches.slice(0, 20),
    },
    inputSchemas: {
      match: schemaEqual,
      mismatchedCount: schemaMismatches.length,
      mismatched: schemaMismatches.slice(0, 20),
      keyOrderOnlyCount: schemaKeyOrderOnly.length,
      keyOrderOnlyNote: 'JSON object key order is not semantic; only real differences fail the case',
    },
    hashes: {
      names: { node: sha256(stable(nodeNames)), rust: sha256(stable(rustNames)) },
      descriptions: { node: sha256(stable(nodeDescriptions)), rust: sha256(stable(rustDescriptions)) },
      inputSchemas: { node: sha256(stable(nodeSchemas)), rust: sha256(stable(rustSchemas)) },
      required: { node: nodeRequiredHash, rust: rustRequiredHash, contract: contractInfo.schemaHash },
      entries: { node: nodeEntriesHash, rust: rustEntriesHash, contract: contractInfo.listHash },
    },
    fullEntriesEqual,
    extra: {
      titleMismatch,
      annotationsMismatch,
      metaMismatch,
      listMetaEqual: metaEqual,
      informational: 'title/annotations/_meta and the list-level _meta are not part of the required comparison',
    },
    nextCursor: { node: nodeObs.nextCursor ?? null, rust: rustObs.nextCursor ?? null },
    contract: {
      path: contractInfo.path,
      exists: contractInfo.exists,
      toolCount: contractInfo.count,
      schemaHash: contractInfo.schemaHash,
      listHash: contractInfo.listHash,
      nodeRequiredHashMatches: contractInfo.schemaHash ? nodeRequiredHash === contractInfo.schemaHash : null,
      rustRequiredHashMatches: contractInfo.schemaHash ? rustRequiredHash === contractInfo.schemaHash : null,
      nodeEntriesHashMatches: contractInfo.listHash ? nodeEntriesHash === contractInfo.listHash : null,
      rustEntriesHashMatches: contractInfo.listHash ? rustEntriesHash === contractInfo.listHash : null,
    },
  };
}

function compareResponseCase(id, context, normalize) {
  const { nodeObs, rustObs, nodeError, rustError } = context;
  const base = { id, nodeError, rustError };
  if (nodeError || rustError || !nodeObs || !rustObs) {
    const diffs = [];
    if (nodeError) diffs.push({ pointer: '/', kind: 'case-failed', node: nodeError, rust: 'ok' });
    if (rustError) diffs.push({ pointer: '/', kind: 'case-failed', node: 'ok', rust: rustError });
    return { ...base, verdict: 'diff', diffs };
  }
  const nodeResponse = nodeObs.response;
  const rustResponse = rustObs.response;
  const nodePicked = normalizeValue(pickResponse(nodeResponse), '', normalize);
  const rustPicked = normalizeValue(pickResponse(rustResponse), '', normalize);
  const diffs = diffValues(nodePicked, rustPicked, normalize);
  return {
    ...base,
    verdict: diffs.length ? 'diff' : 'match',
    diffs,
    node: nodePicked,
    rust: rustPicked,
    ids: {
      node: nodeResponse.id ?? null,
      rust: rustResponse.id ?? null,
      match: (nodeResponse.id ?? null) === (rustResponse.id ?? null),
    },
    jsonrpc: {
      node: nodeResponse.jsonrpc ?? null,
      rust: rustResponse.jsonrpc ?? null,
      match: (nodeResponse.jsonrpc ?? null) === (rustResponse.jsonrpc ?? null),
    },
  };
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function main() {
  if (argv.includes('--help') || argv.includes('-h')) {
    process.stdout.write(USAGE);
    return;
  }

  const asJson = argv.includes('--json');
  const noOut = argv.includes('--no-out');
  const only = listArg('--only');
  const timeoutMs = intArg('--timeout', DEFAULT_TIMEOUT_MS);
  if (Number.isNaN(timeoutMs)) return skip('--timeout must be a positive integer', 2);

  const unknownCase = only.find((item) => !CASE_IDS.includes(item));
  if (unknownCase) {
    return skip(`unknown case in --only: ${unknownCase} (known: ${CASE_IDS.join(', ')})`, 2);
  }
  const selectedCases = CASE_IDS.filter((id) => !only.length || only.includes(id));
  if (!selectedCases.length) return skip('no case selected', 2);

  const contractPath = resolveFromRoot(argValue('--contract') || 'protocol/mcp-tools.json');
  const nodeMcp = resolveFromRoot(argValue('--node-mcp') || 'mcp/server.mjs');
  const rustBin = resolveFromRoot(
    argValue('--rust-bin') ||
      process.env.RUST_BRIDGE_BIN ||
      path.join('rust', 'target', 'release', process.platform === 'win32' ? 'bridge.exe' : 'bridge'),
  );
  const rustArgs = parseArgsValue(argValue('--rust-args') || 'mcp');
  if (!rustArgs.length) return skip('--rust-args resolved to an empty argument list', 2);
  const outPath = resolveFromRoot(argValue('--out') || '.tmp/parity/diff-mcp.json');

  if (!fs.existsSync(nodeMcp)) return skip(`missing Node MCP entry: ${rel(nodeMcp)}`, 2);
  if (!fs.existsSync(rustBin)) {
    return skip(
      `missing Rust binary: ${rel(rustBin)} (build it or set RUST_BRIDGE_BIN / --rust-bin)`,
      2,
    );
  }

  let contractInfo = {
    path: rel(contractPath),
    exists: false,
    count: null,
    schemaHash: null,
    listHash: null,
  };
  if (fs.existsSync(contractPath)) {
    try {
      const contract = JSON.parse(fs.readFileSync(contractPath, 'utf8'));
      contractInfo = {
        path: rel(contractPath),
        exists: true,
        count: contract.counts && Number.isFinite(contract.counts.tools) ? contract.counts.tools : null,
        schemaHash: contract.schemaHash || null,
        listHash: contract.listHash || null,
      };
    } catch (error) {
      contractInfo.parseError = String((error && error.message) || error);
    }
  }

  fs.mkdirSync(path.join(ROOT, '.tmp'), { recursive: true });
  const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'parity-mcp-'));
  const normalize = makeNormalizer(home);
  const port = await freePort();
  const env = isolatedEnv(home, port);

  const nodeClient = new McpClient('node-mcp', NODE, [nodeMcp], env);
  const rustClient = new McpClient('rust-mcp', rustBin, rustArgs, env);
  const startedAt = new Date().toISOString();
  const cases = [];
  let nodeInit = { response: null, error: 'not run' };
  let rustInit = { response: null, error: 'not run' };
  let handshake = { ok: false, nodeError: null, rustError: null };

  try {
    nodeInit = await nodeClient.initialize(INIT_PARAMS, timeoutMs);
    rustInit = await rustClient.initialize(INIT_PARAMS, timeoutMs);
    handshake = { ok: !nodeInit.error && !rustInit.error, nodeError: nodeInit.error, rustError: rustInit.error };
    if (handshake.ok) {
      try {
        nodeClient.notify('notifications/initialized');
      } catch (error) {
        handshake.nodeError = `notification failed: ${String((error && error.message) || error)}`;
      }
      try {
        rustClient.notify('notifications/initialized');
      } catch (error) {
        handshake.rustError = `notification failed: ${String((error && error.message) || error)}`;
      }
      handshake.ok = !handshake.nodeError && !handshake.rustError;
    }

    for (const id of selectedCases) {
      if (id === 'initialize') {
        cases.push(compareInitialize({ nodeInit, rustInit }, normalize));
        continue;
      }
      const run = async (client) => {
        if (id === 'tools-list') {
          const response = await client.request('tools/list', {}, timeoutMs);
          if (!response || response.error || !response.result) {
            throw new Error(
              `tools/list failed: ${response && response.error ? JSON.stringify(response.error).slice(0, 200) : 'no result'}`,
            );
          }
          return {
            response,
            tools: Array.isArray(response.result.tools) ? response.result.tools : [],
            meta: response.result._meta,
            nextCursor: response.result.nextCursor,
          };
        }
        if (id === 'tools-call-unknown-tool') {
          const response = await client.request(
            'tools/call',
            { name: UNKNOWN_TOOL, arguments: {} },
            timeoutMs,
          );
          return { response };
        }
        if (id === 'unknown-method') {
          const response = await client.request(UNKNOWN_METHOD, {}, timeoutMs);
          return { response };
        }
        if (id === 'surface') {
          const sequence = [];
          for (const [method, params] of SURFACE_SEQUENCE) {
            const response = await client.request(method, params, timeoutMs);
            sequence.push({ method, params, response: pickResponse(response) });
          }
          return { response: { sequence } };
        }
        throw new Error(`unknown case ${id}`);
      };
      let nodeObs = null;
      let rustObs = null;
      let nodeError = null;
      let rustError = null;
      if (!handshake.ok) {
        nodeError = handshake.nodeError || 'handshake failed';
        rustError = handshake.rustError || 'handshake failed';
      } else {
        try {
          nodeObs = await run(nodeClient);
        } catch (error) {
          nodeError = String((error && error.message) || error);
        }
        try {
          rustObs = await run(rustClient);
        } catch (error) {
          rustError = String((error && error.message) || error);
        }
      }
      const context = { nodeObs, rustObs, nodeError, rustError };
      if (id === 'tools-list') cases.push(compareToolsList(context, normalize, contractInfo));
      else cases.push(compareResponseCase(id, context, normalize));
    }
  } finally {
    await nodeClient.close();
    await rustClient.close();
    cleanupChildren();
    try {
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    } catch {
      /* temp directory may still be held briefly on Windows */
    }
  }

  const transport = {
    node: {
      messages: nodeClient.messages.length,
      notifications: nodeClient.notifications.length,
      orphans: nodeClient.orphans.length,
      badLines: nodeClient.badLines,
      stderr: normalize(nodeClient.stderr, 240),
      stdinError: nodeClient.stdinError,
      spawnError: nodeClient.spawnError,
      exited: nodeClient.exited,
    },
    rust: {
      messages: rustClient.messages.length,
      notifications: rustClient.notifications.length,
      orphans: rustClient.orphans.length,
      badLines: rustClient.badLines,
      stderr: normalize(rustClient.stderr, 240),
      stdinError: rustClient.stdinError,
      spawnError: rustClient.spawnError,
      exited: rustClient.exited,
    },
  };

  const diffCases = cases.filter((item) => item.verdict !== 'match');
  const toolsCase = cases.find((item) => item.id === 'tools-list');
  const initCase = cases.find((item) => item.id === 'initialize');
  const surfaceCase = cases.find((item) => item.id === 'surface');
  const report = {
    schema: SCHEMA,
    generatedAt: startedAt,
    finishedAt: new Date().toISOString(),
    harness: {
      node: process.version,
      platform: process.platform,
      arch: process.arch,
      nodeMcp: rel(nodeMcp),
      rustBin: fileMeta(rustBin),
      rustArgs,
      workdir: '<repo>',
    },
    contract: contractInfo,
    isolation: {
      bbHome: '<BB_HOME>',
      deadPort: port,
      env: {
        BB_HOME: '<BB_HOME>',
        BB_PORT: String(port),
        BB_AUTO_START: '0',
        BB_NO_PROBE: '1',
        DSH_HOME: '<BB_HOME>/dsh-home',
      },
      inheritedBBEnvRemoved: true,
    },
    transport,
    handshake,
    cases,
    summary: {
      total: cases.length,
      match: cases.filter((item) => item.verdict === 'match').length,
      diff: diffCases.length,
      verdict: diffCases.length ? 'DIFF' : 'MATCH',
      handshakeOk: handshake.ok,
      toolCounts: toolsCase && toolsCase.counts ? toolsCase.counts : null,
      toolSurface:
        toolsCase && toolsCase.hashes
          ? {
              requiredHashes: toolsCase.hashes.required,
              entriesHashes: toolsCase.hashes.entries,
              fullEntriesEqual: toolsCase.fullEntriesEqual ?? null,
              contractMatches: toolsCase.contract || null,
            }
          : null,
      initialize: initCase
        ? {
            verdict: initCase.verdict,
            capabilityOnlyNode: initCase.capabilities ? initCase.capabilities.onlyNode : [],
            experimentalOnlyNode: initCase.capabilities
              ? initCase.capabilities.experimental.onlyNode
              : [],
            wireOnlyNode: initCase.capabilities ? initCase.capabilities.wire.onlyNode : [],
            instructionsEqual: initCase.instructions ? initCase.instructions.equal : null,
          }
        : null,
      methodSurface: surfaceCase
        ? { requests: SURFACE_SEQUENCE.length, verdict: surfaceCase.verdict, diffs: surfaceCase.diffs.length }
        : null,
    },
  };

  if (!noOut) {
    try {
      fs.mkdirSync(path.dirname(outPath), { recursive: true });
      fs.writeFileSync(outPath, JSON.stringify(report, null, 2) + '\n', 'utf8');
      report.reportPath = rel(outPath);
    } catch (error) {
      report.reportWriteError = String((error && error.message) || error);
      report.reportPath = null;
    }
  } else {
    report.reportPath = null;
  }

  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else writeHuman(report);

  process.exitCode = diffCases.length || !handshake.ok ? 1 : 0;
}

function writeHuman(report) {
  const lines = [];
  lines.push('MCP parity: Node vs Rust');
  lines.push(`node MCP : ${report.harness.nodeMcp}`);
  lines.push(`rust MCP : ${report.harness.rustBin.path} ${report.harness.rustArgs.join(' ')}`);
  lines.push(`handshake: ${report.handshake.ok ? 'ok' : 'FAILED'}`);
  if (!report.handshake.ok) {
    if (report.handshake.nodeError) lines.push(`  node: ${report.handshake.nodeError}`);
    if (report.handshake.rustError) lines.push(`  rust: ${report.handshake.rustError}`);
  }
  lines.push('');
  lines.push('case'.padEnd(28) + 'verdict'.padEnd(10) + 'diffs'.padStart(6));
  for (const item of report.cases) {
    lines.push(String(item.id).padEnd(28) + String(item.verdict).padEnd(10) + String(item.diffs.length).padStart(6));
  }
  if (report.summary.toolCounts) {
    const counts = report.summary.toolCounts;
    lines.push('');
    lines.push(`tools/list: node=${counts.node} rust=${counts.rust} contract=${counts.contract ?? '-'}`);
    if (report.summary.toolSurface) {
      const surface = report.summary.toolSurface;
      lines.push(`  required hash: node=${surface.requiredHashes.node} rust=${surface.requiredHashes.rust}`);
      lines.push(`  contract hash: ${surface.requiredHashes.contract || '-'}`);
      lines.push(`  entries hash : node=${surface.entriesHashes.node} rust=${surface.entriesHashes.rust}`);
      lines.push(`  contract hash: ${surface.entriesHashes.contract || '-'}`);
    }
  }
  if (report.summary.initialize) {
    const init = report.summary.initialize;
    const capabilityOnlyNode = init.capabilityOnlyNode || [];
    const experimentalOnlyNode = init.experimentalOnlyNode || [];
    const wireOnlyNode = init.wireOnlyNode || [];
    lines.push('');
    lines.push('initialize:');
    if (
      init.instructionsEqual === null &&
      capabilityOnlyNode.length === 0 &&
      experimentalOnlyNode.length === 0 &&
      wireOnlyNode.length === 0
    ) {
      lines.push('  (comparison unavailable; see differences)');
    } else {
      lines.push(`  capability namespaces only in node: ${capabilityOnlyNode.join(', ') || '(none)'}`);
      lines.push(`  experimental namespaces only in node: ${experimentalOnlyNode.join(', ') || '(none)'}`);
      lines.push(`  wire methods only in node: ${wireOnlyNode.join(', ') || '(none)'}`);
      lines.push(`  instructions equal: ${init.instructionsEqual}`);
    }
  }
  if (report.summary.methodSurface) {
    const surface = report.summary.methodSurface;
    lines.push('');
    lines.push(`surface: ${surface.requests} requests, verdict=${surface.verdict}, diffs=${surface.diffs}`);
  }
  const diffsByCase = report.cases.filter((item) => item.verdict !== 'match');
  if (diffsByCase.length) {
    lines.push('');
    lines.push('differences:');
    for (const item of diffsByCase) {
      lines.push(`  [${item.id}] ${item.diffs.length} diff(s)`);
      if (item.nodeError) lines.push(`    node error: ${item.nodeError}`);
      if (item.rustError) lines.push(`    rust error: ${item.rustError}`);
      for (const diff of item.diffs.slice(0, 12)) {
        const left = diff.node === undefined ? '-' : String(diff.node).slice(0, 70);
        const right = diff.rust === undefined ? '-' : String(diff.rust).slice(0, 70);
        lines.push(`    ${diff.pointer} (${diff.kind}) node=${left} rust=${right}`);
      }
      if (item.diffs.length > 12) lines.push(`    ... ${item.diffs.length - 12} more`);
    }
  }
  lines.push('');
  lines.push(`report: ${report.reportPath || '(not written)'}`);
  if (report.reportWriteError) lines.push(`report write error: ${report.reportWriteError}`);
  process.stdout.write(lines.join('\n') + '\n');
}

function skip(message, code) {
  const payload = {
    schema: SCHEMA,
    generatedAt: new Date().toISOString(),
    verdict: 'SKIP',
    reason: message,
  };
  if (argv.includes('--json')) process.stdout.write(JSON.stringify(payload, null, 2) + '\n');
  else process.stderr.write(`[diff-mcp] ${message}\n`);
  process.exitCode = code;
  return undefined;
}

main().catch((error) => {
  process.stderr.write(`[diff-mcp] fatal: ${error && error.stack ? error.stack : error}\n`);
  cleanupChildren();
  process.exitCode = 1;
});
