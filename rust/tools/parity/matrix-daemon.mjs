#!/usr/bin/env node
// rust/tools/parity/matrix-daemon.mjs
//
// Per-method daemon RPC parity probe: Node daemon vs Rust daemon.
//
// Starts both daemons on free loopback ports with isolated homes, waits for
// daemon.json + /health, then sends a minimal POST /rpc for every method in
// protocol/methods.json (166 at the time of writing) and compares:
//   - HTTP status
//   - body.ok
//   - body.error.code
//
// Additional, non-blocking evidence is recorded for each row:
//   - normalized error message text (message-shape comparison)
//   - success result shape (key/type structure, ignoring values)
//   - whether error codes exist in protocol/errors.json
// A small set of supplemental probes covers auth, malformed requests,
// record.await routing, pairing, and local methods that are outside the
// 166-method contract. daemon.stop is probed last; both daemons must stop.
//
// Safety:
//   - inherited BB_* variables are removed; Node gets BB_HOME=<temp>,
//     Rust gets BB_HOME_RS=<temp>. Nothing touches a real user home and no
//     port in 52900..52909 is used.
//   - the contract daemon.stop is sent only to the isolated daemons and only
//     after every other probe; cleanup force-kills whatever is still alive.
//   - tokens are never written to the report or to logs; paths/pids/ports are
//     normalized. Temporary homes are removed in the final cleanup.
//
// Usage:
//   node rust/tools/parity/matrix-daemon.mjs
//   node rust/tools/parity/matrix-daemon.mjs --json
//   node rust/tools/parity/matrix-daemon.mjs --only=record.await,pair --no-extras
//   node rust/tools/parity/matrix-daemon.mjs --limit=20 --json
//   node rust/tools/parity/matrix-daemon.mjs --rust-daemon=rust/target/release/bb-daemon.exe
//   node rust/tools/parity/matrix-daemon.mjs --rust-bin=rust/target/release/bridge.exe
//   node rust/tools/parity/matrix-daemon.mjs --strict-shape
//
// Exit codes:
//   0  primary comparison passed (status + ok + error.code), daemons stopped
//   1  primary mismatch/missing/timeout, or a daemon failed to stop;
//      with --strict-shape also any success-result shape mismatch;
//      with --strict-extra also any supplemental mismatch
//   2  setup problem: missing contract/binary, daemon failed to start,
//      bad flags, or nothing selected

import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..', '..');
const NODE = process.execPath;
const SCHEMA = 'bridge.parity.daemon-matrix/1';
const MAX_CAPTURE = 8 * 1024 * 1024;
const MAX_LOG_CAPTURE = 256 * 1024;
const MAX_BODY_CAPTURE = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS = 8000;
const DEFAULT_STARTUP_TIMEOUT_MS = 15000;
const DEFAULT_SHUTDOWN_TIMEOUT_MS = 8000;
const DEFAULT_ERRORS = 'protocol/errors.json';
const FORBIDDEN_PORTS = new Set([52900, 52901, 52902, 52903, 52904, 52905, 52906, 52907, 52908, 52909]);
const VOLATILE_VALUE_KEYS = new Set([
  'pid', 'port', 'uptimeMs', 'startedAt', 'startedAtMs', 'version', 'now', 'at', 'ts',
  'durationMs', 'elapsedMs', 'waitedMs', 'tookMs', 'latencyMs', 'generatedAt',
  'updatedAt', 'createdAt', 'connectedAt', 'servedAt', 'completedAt', 'lastSeenAt',
]);

const argv = process.argv.slice(2);

const USAGE = `Node vs Rust daemon RPC parity matrix

Usage:
  node rust/tools/parity/matrix-daemon.mjs [options]

Options:
  --json                  print the JSON report (it is also written to --out)
  --only=a,b              probe only matching methods / supplemental ids
                          (exact name or name prefix, e.g. "pair", "record.await")
  --skip=a,b              exclude matching methods / supplemental ids
  --limit=N               probe at most the first N selected contract methods
  --timeout=MS            per-RPC timeout in ms (default ${DEFAULT_TIMEOUT_MS})
  --startup-timeout=MS    daemon readiness timeout in ms (default ${DEFAULT_STARTUP_TIMEOUT_MS})
  --shutdown-timeout=MS   daemon.stop exit wait in ms (default ${DEFAULT_SHUTDOWN_TIMEOUT_MS})
  --contract=PATH         method contract (default protocol/methods.json)
  --errors=PATH           error-code contract (default ${DEFAULT_ERRORS})
  --node-daemon=PATH      Node daemon entry (default daemon/server.mjs)
  --rust-bin=PATH         Rust multicall binary; launched as "<bin> daemon ..."
--rust-role=ROLE        Explicit daemon role (e.g. "__daemon" for the single-file bridge.exe)
                          (default RUST_BRIDGE_BIN or rust/target/release/bridge[.exe])
  --rust-daemon=PATH      standalone Rust daemon binary; launched without a
                          role word (default RUST_DAEMON_BIN if set)
  --no-extras             skip supplemental auth/record.await/pairing probes
  --strict-shape          fail when a success result shape differs
  --strict-extra          fail when a supplemental probe mismatches
  --out=PATH              JSON report path (default .tmp/parity/matrix-daemon.json)
  --no-out                do not write a report or daemon logs
  --help, -h              show this help

Notes:
  A method row compares HTTP status, body.ok and body.error.code. Message text
  and success result shape are reported separately and do not fail the run
  unless --strict-shape is given. The contract method daemon.stop runs last
  and is included in the 166-method coverage; supplemental probes are outside
  the contract. The environment is isolated: Node uses BB_HOME, Rust uses
  BB_HOME_RS, both under .tmp/parity, on free loopback ports.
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

function resolveFromRoot(value) {
  return path.isAbsolute(value) ? path.normalize(value) : path.resolve(ROOT, value);
}

function rel(target) {
  const relative = path.relative(ROOT, target);
  return relative && !relative.startsWith('..') ? relative.split(path.sep).join('/') : target;
}

function sha256(value) {
  return crypto.createHash('sha256').update(value).digest('hex');
}

function round(value, digits = 1) {
  return Number(Number(value).toFixed(digits));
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

function redactText(text) {
  let out = String(text === null || text === undefined ? '' : text);
  out = out.replace(/\b(Bearer)\s+[A-Za-z0-9._~+/=-]+/gi, '$1 <redacted>');
  out = out.replace(/((?:token|secret|password|authorization|api[_-]?key)\s*[=:]\s*["']?)([^\s"',;}\]]+)/gi, '$1<redacted>');
  out = out.replace(/([?&](?:token|key|secret)=)[^&\s]+/gi, '$1<redacted>');
  out = out.replace(/\b[a-f0-9]{32,}\b/gi, '<redacted-hex>');
  return out;
}

function truncate(value, max = 240) {
  const text = String(value === null || value === undefined ? '' : value).replace(/\s+/g, ' ').trim();
  return text.length > max ? text.slice(0, max - 3) + '...' : text;
}

function makeNormalizer(home) {
  const variants = [];
  for (const [needle, label] of [
    [home, '<BB_HOME>'],
    [ROOT, '<repo>'],
  ]) {
    if (!needle || needle.length <= 1) continue;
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
    out = out.replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z?/g, '<timestamp>');
    out = out.replace(/127\.0\.0\.1:(\d+)/g, '127.0.0.1:<port>');
    out = out.replace(/\bpid[=: ]+\d+/gi, 'pid=<pid>');
    out = out.replace(/\bport[=: ]+\d+/gi, 'port=<port>');
    out = out.replace(/\\\\/g, '/');
    return truncate(out, max);
  };
}

// ---------------------------------------------------------------------------
// Process / network helpers
// ---------------------------------------------------------------------------

const activeDaemons = new Map();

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

function killAllDaemons() {
  for (const state of activeDaemons.values()) killTree(state.child);
}

process.on('SIGINT', () => {
  killAllDaemons();
  process.exit(130);
});
process.on('SIGTERM', () => {
  killAllDaemons();
  process.exit(143);
});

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

async function freeSafePort() {
  for (let attempt = 0; attempt < 20; attempt += 1) {
    const port = await freePort();
    if (!FORBIDDEN_PORTS.has(port) && port > 0) return port;
  }
  throw new Error('could not allocate a safe ephemeral port');
}

function httpGet(port, pathname, timeoutMs = 800) {
  return new Promise((resolve) => {
    let settled = false;
    const done = (value) => {
      if (settled) return;
      settled = true;
      resolve(value);
    };
    let req;
    try {
      req = http.request(
        { host: '127.0.0.1', port, method: 'GET', path: pathname, timeout: timeoutMs, agent: false },
        (res) => {
          let text = '';
          res.setEncoding('utf8');
          res.on('data', (chunk) => {
            text += chunk;
            if (text.length > MAX_BODY_CAPTURE) req.destroy();
          });
          res.on('end', () => done({ status: res.statusCode || 0, text }));
        },
      );
    } catch (error) {
      done({ status: 0, text: String((error && error.message) || error) });
      return;
    }
    req.on('error', (error) => done({ status: 0, text: String((error && error.message) || error) }));
    req.on('timeout', () => {
      req.destroy();
      done({ status: 0, text: 'timeout' });
    });
    req.end();
  });
}

function postRaw(port, options) {
  const {
    method = null,
    params = {},
    token = null,
    rawBody = null,
    headers = {},
    timeoutMs = DEFAULT_TIMEOUT_MS,
  } = options || {};
  const payload = rawBody !== null ? rawBody : JSON.stringify({ method, params });
  const requestHeaders = {
    'content-type': 'application/json',
    'content-length': Buffer.byteLength(payload),
    ...(token !== null && token !== undefined ? { 'x-bridge-token': token } : {}),
    ...headers,
  };
  return new Promise((resolve) => {
    const started = Date.now();
    let settled = false;
    let req;
    const finish = (value) => {
      if (settled) return;
      settled = true;
      resolve({ ...value, ms: Date.now() - started });
    };
    try {
      req = http.request(
        { host: '127.0.0.1', port, method: 'POST', path: '/rpc', timeout: timeoutMs, headers: requestHeaders, agent: false },
        (res) => {
          let text = '';
          res.setEncoding('utf8');
          res.on('data', (chunk) => {
            text += chunk;
            if (text.length > MAX_BODY_CAPTURE) req.destroy();
          });
          res.on('end', () => {
            let body = null;
            let parseError = null;
            try {
              body = JSON.parse(text);
            } catch (error) {
              parseError = String((error && error.message) || error);
            }
            finish({ status: res.statusCode || 0, body, text, parseError, timedOut: false, networkError: null });
          });
        },
      );
    } catch (error) {
      finish({ status: 0, body: null, text: '', parseError: null, timedOut: false, networkError: String((error && error.message) || error) });
      return;
    }
    req.on('error', (error) => {
      finish({ status: 0, body: null, text: '', parseError: null, timedOut: false, networkError: String((error && error.message) || error) });
    });
    req.on('timeout', () => {
      req.destroy();
      finish({ status: 0, body: null, text: '', parseError: null, timedOut: true, networkError: 'timeout' });
    });
    req.write(payload);
    req.end();
  });
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function isPidAlive(pid) {
  if (!pid) return false;
  if (process.platform === 'win32') {
    try {
      const result = spawnSync('tasklist', ['/FI', `PID eq ${pid}`, '/NH'], {
        encoding: 'utf8',
        timeout: 10000,
        windowsHide: true,
      });
      return result.status === 0 && String(result.stdout || '').includes(String(pid));
    } catch {
      return false;
    }
  }
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// Daemon startup
// ---------------------------------------------------------------------------

function spawnDaemon(label, exe, args, env, logPath) {
  const state = {
    label,
    exe,
    args,
    child: null,
    stdout: '',
    stderr: '',
    exited: false,
    exitCode: null,
    signal: null,
    spawnError: null,
    startedAt: Date.now(),
    logPath,
  };
  try {
    state.child = spawn(exe, args, {
      cwd: ROOT,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
  } catch (error) {
    state.spawnError = String((error && error.message) || error);
    state.exited = true;
    return state;
  }
  activeDaemons.set(label, state);
  state.pid = state.child.pid || null;
  state.child.stdout.on('data', (chunk) => {
    if (state.stdout.length < MAX_LOG_CAPTURE) state.stdout += chunk;
  });
  state.child.stderr.on('data', (chunk) => {
    if (state.stderr.length < MAX_LOG_CAPTURE) state.stderr += chunk;
  });
  state.child.on('error', (error) => {
    state.spawnError = String((error && error.message) || error);
  });
  state.child.on('close', (code, signal) => {
    state.exited = true;
    state.exitCode = code === undefined ? null : code;
    state.signal = signal || null;
  });
  return state;
}

function logTail(state, normalizeText) {
  const merged = [state.stdout, state.stderr].filter(Boolean).join('\n');
  const lines = merged.split(/\r?\n/).filter(Boolean).slice(-12);
  return lines.map((line) => normalizeText(line, 300));
}

async function waitReady(state, home, port, tokenInfo, timeoutMs, normalizeText) {
  const deadline = Date.now() + timeoutMs;
  let lastReason = 'daemon.json not found';
  while (Date.now() < deadline) {
    if (state.spawnError) return { ok: false, reason: `spawn failed: ${normalizeText(state.spawnError)}` };
    if (state.exited) {
      return {
        ok: false,
        reason: `process exited before ready (exit=${state.exitCode}${state.signal ? `, signal=${state.signal}` : ''})`,
      };
    }
    try {
      const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
      if (!info || info.port !== port || typeof info.token !== 'string' || !info.token) {
        lastReason = 'daemon.json exists but port/token is not ready';
      } else {
        const healthRes = await httpGet(port, '/health', 800);
        if (healthRes.status === 200) {
          let health = null;
          try {
            health = JSON.parse(healthRes.text);
          } catch {
            health = null;
          }
          if (health && health.port === port && Number(health.pid) === Number(info.pid)) {
            return {
              ok: true,
              info,
              health,
              token: info.token,
            };
          }
          lastReason = 'health did not match daemon.json pid/port';
        } else {
          lastReason = `health returned ${healthRes.status || 'no response'}`;
        }
      }
    } catch (error) {
      lastReason = `daemon.json/health not ready (${String((error && error.message) || error).slice(0, 120)})`;
    }
    await sleep(100);
  }
  return { ok: false, reason: `timeout after ${timeoutMs}ms: ${lastReason}` };
}

// ---------------------------------------------------------------------------
// Shape / value comparison helpers
// ---------------------------------------------------------------------------

function typeName(value) {
  if (value === null) return 'null';
  if (Array.isArray(value)) return 'array';
  return typeof value;
}

function shapeOf(value, depth = 0) {
  if (value === null) return 'null';
  if (Array.isArray(value)) return value.length ? [shapeOf(value[0], depth + 1)] : [];
  if (typeof value === 'object') {
    if (depth > 5) return '{...}';
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = shapeOf(value[key], depth + 1);
    return out;
  }
  return typeof value;
}

function shapeKind(shape) {
  if (shape === null) return 'null';
  if (Array.isArray(shape)) return 'array';
  return typeof shape;
}

function shapeSummary(shape) {
  return truncate(JSON.stringify(shape), 140);
}

function shapeDiff(a, b, pointer = '', out = [], depth = 0) {
  if (out.length >= 40 || depth > 12) return out;
  const ta = shapeKind(a);
  const tb = shapeKind(b);
  if (ta !== tb) {
    out.push({ pointer: pointer || '/', kind: 'shape', node: shapeSummary(a), rust: shapeSummary(b) });
    return out;
  }
  if (ta === 'object') {
    const ka = Object.keys(a).sort();
    const kb = Object.keys(b).sort();
    for (const key of ka) {
      if (!(key in b)) out.push({ pointer: `${pointer}/${key}`, kind: 'only-node', node: shapeSummary(a[key]) });
    }
    for (const key of kb) {
      if (!(key in a)) out.push({ pointer: `${pointer}/${key}`, kind: 'only-rust', rust: shapeSummary(b[key]) });
    }
    for (const key of ka) {
      if (key in b) shapeDiff(a[key], b[key], `${pointer}/${key}`, out, depth + 1);
    }
    return out;
  }
  if (ta === 'array') {
    if (!a.length || !b.length) {
      if (a.length !== b.length) out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
      return out;
    }
    shapeDiff(a[0], b[0], `${pointer}[]`, out, depth + 1);
    return out;
  }
  if (a !== b) out.push({ pointer: pointer || '/', kind: 'value', node: a, rust: b });
  return out;
}

function normalizeVolatile(value, key = '') {
  if (value === null || value === undefined) return value;
  if (VOLATILE_VALUE_KEYS.has(key)) return `<${key}>`;
  if (Array.isArray(value)) return value.map((item) => normalizeVolatile(item, key));
  if (typeof value === 'object') {
    const out = {};
    for (const child of Object.keys(value).sort()) out[child] = normalizeVolatile(value[child], child);
    return out;
  }
  return value;
}

function diffValues(a, b, pointer = '', out = [], depth = 0) {
  if (out.length >= 40 || depth > 10) return out;
  const ta = typeName(a);
  const tb = typeName(b);
  if (ta !== tb) {
    out.push({ pointer: pointer || '/', kind: 'type', node: `${ta}:${truncate(JSON.stringify(a), 100)}`, rust: `${tb}:${truncate(JSON.stringify(b), 100)}` });
    return out;
  }
  if (ta === 'object') {
    const ka = Object.keys(a).sort();
    const kb = Object.keys(b).sort();
    for (const key of ka) {
      if (!(key in b)) out.push({ pointer: `${pointer}/${key}`, kind: 'missing-in-rust', node: truncate(JSON.stringify(a[key]), 160) });
    }
    for (const key of kb) {
      if (!(key in a)) out.push({ pointer: `${pointer}/${key}`, kind: 'extra-in-rust', rust: truncate(JSON.stringify(b[key]), 160) });
    }
    for (const key of ka) {
      if (key in b) diffValues(a[key], b[key], `${pointer}/${key}`, out, depth + 1);
    }
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    const count = Math.min(a.length, b.length, 20);
    for (let index = 0; index < count; index += 1) diffValues(a[index], b[index], `${pointer}/${index}`, out, depth + 1);
    return out;
  }
  if (a !== b) {
    out.push({
      pointer: pointer || '/',
      kind: 'value',
      node: truncate(JSON.stringify(a), 160),
      rust: truncate(JSON.stringify(b), 160),
    });
  }
  return out;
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
  const skip = listArg('--skip');
  const limit = intArg('--limit', null);
  const timeoutMs = intArg('--timeout', DEFAULT_TIMEOUT_MS);
  const startupTimeoutMs = intArg('--startup-timeout', DEFAULT_STARTUP_TIMEOUT_MS);
  const shutdownTimeoutMs = intArg('--shutdown-timeout', DEFAULT_SHUTDOWN_TIMEOUT_MS);
  const noExtras = argv.includes('--no-extras');
  const strictShape = argv.includes('--strict-shape');
  const strictExtra = argv.includes('--strict-extra');
  if (Number.isNaN(limit)) return skipRun('--limit must be a positive integer', 2);
  if (Number.isNaN(timeoutMs)) return skipRun('--timeout must be a positive integer', 2);
  if (Number.isNaN(startupTimeoutMs)) return skipRun('--startup-timeout must be a positive integer', 2);
  if (Number.isNaN(shutdownTimeoutMs)) return skipRun('--shutdown-timeout must be a positive integer', 2);

  const contractPath = resolveFromRoot(argValue('--contract') || 'protocol/methods.json');
  const errorsPath = resolveFromRoot(argValue('--errors') || DEFAULT_ERRORS);
  const nodeDaemon = resolveFromRoot(argValue('--node-daemon') || 'daemon/server.mjs');
  const outPath = resolveFromRoot(argValue('--out') || '.tmp/parity/matrix-daemon.json');

  let rustExe;
  let rustLauncher;
  let rustPrefix;
  const explicitRustDaemon = argValue('--rust-daemon') || process.env.RUST_DAEMON_BIN || null;
  const explicitRustRole = argValue('--rust-role');
  if (explicitRustDaemon) {
    rustExe = resolveFromRoot(explicitRustDaemon);
    rustLauncher = 'standalone';
    rustPrefix = [];
  } else {
    rustExe = resolveFromRoot(
      argValue('--rust-bin') ||
        process.env.RUST_BRIDGE_BIN ||
        path.join('rust', 'target', 'release', process.platform === 'win32' ? 'bridge.exe' : 'bridge'),
    );
    const base = path.basename(rustExe).toLowerCase();
    if (explicitRustRole !== null && explicitRustRole !== '') {
      // 单文件 `bridge __daemon ...`：显式隐藏角色。
      rustLauncher = 'multicall';
      rustPrefix = [explicitRustRole];
    } else if (/^bb-daemon(\.exe)?$/.test(base)) {
      rustLauncher = 'standalone';
      rustPrefix = [];
    } else {
      rustLauncher = 'multicall';
      rustPrefix = ['daemon'];
    }
  }

  if (!fs.existsSync(contractPath)) return skipRun(`missing method contract: ${rel(contractPath)}`, 2);
  if (!fs.existsSync(errorsPath)) return skipRun(`missing error contract: ${rel(errorsPath)}`, 2);
  if (!fs.existsSync(nodeDaemon)) return skipRun(`missing Node daemon: ${rel(nodeDaemon)}`, 2);
  if (!fs.existsSync(rustExe)) {
    return skipRun(
      `missing Rust daemon binary: ${rel(rustExe)} (build it or set RUST_BRIDGE_BIN / RUST_DAEMON_BIN / --rust-bin / --rust-daemon)`,
      2,
    );
  }

  let contract;
  let errorContract;
  try {
    contract = JSON.parse(fs.readFileSync(contractPath, 'utf8'));
    errorContract = JSON.parse(fs.readFileSync(errorsPath, 'utf8'));
  } catch (error) {
    return skipRun(`cannot parse contract: ${String((error && error.message) || error)}`, 2);
  }
  const methods = Array.isArray(contract.methods) ? contract.methods : [];
  if (!methods.length) return skipRun('method contract has no methods', 2);
  const errorCodes = new Set(Array.isArray(errorContract.codes) ? errorContract.codes : []);
  const contractByName = new Map(methods.map((entry) => [entry.name, entry]));
  const allNames = methods.map((entry) => entry.name);

  function matchesToken(name, tokens) {
    return tokens.some((token) => name === token || name.startsWith(token + '.') || name.startsWith(token + ':'));
  }

  const matchesSelection = (name, tokens) => (tokens.length === 0 ? true : matchesToken(name, tokens));
  const matchesSkip = (name) => (skip.length > 0 && matchesToken(name, skip));

  let selected = allNames.filter((name) => matchesSelection(name, only) && !matchesSkip(name));
  if (limit !== null) selected = selected.slice(0, limit);
  if (!selected.length && only.length === 0) return skipRun('no method selected', 2);

  const EXTRAS = [
    {
      id: 'auth.missing-token',
      method: 'status',
      params: {},
      token: 'none',
      desc: 'POST /rpc status without x-bridge-token',
      group: 'auth',
    },
    {
      id: 'auth.wrong-token',
      method: 'status',
      params: {},
      token: 'wrong',
      desc: 'POST /rpc status with a wrong x-bridge-token',
      group: 'auth',
    },
    {
      id: 'auth.bad-json',
      method: null,
      rawBody: '{not json',
      token: 'valid',
      desc: 'POST /rpc with malformed JSON',
      group: 'auth',
    },
    {
      id: 'auth.missing-method',
      method: null,
      rawBody: '{"params":{}}',
      token: 'valid',
      desc: 'POST /rpc with a JSON body that has no method',
      group: 'auth',
    },
    {
      id: 'unknown.method',
      method: 'no.such.parity.method',
      params: {},
      desc: 'POST /rpc with an unknown method',
      group: 'dispatch',
    },
    {
      id: 'record.await.timeout',
      method: 'record.await',
      params: { timeoutMs: 1 },
      desc: 'record.await with only timeoutMs (no session)',
      group: 'record.await',
    },
    {
      id: 'record.await.session',
      method: 'record.await',
      params: { session: 'parity-no-such-session', timeoutMs: 1 },
      desc: 'record.await with a non-existent session id',
      group: 'record.await',
    },
    {
      id: 'pair.redeem.invalid',
      method: 'pair.redeem',
      params: { code: 'PARITY00' },
      desc: 'pair.redeem with an invalid code',
      group: 'pairing',
    },
    {
      id: 'pair.revoke.invalid',
      method: 'pair.revoke',
      params: { code: 'PARITY00' },
      desc: 'pair.revoke with an invalid code',
      group: 'pairing',
    },
    {
      id: 'pair.rotate',
      method: 'pair.rotate',
      params: {},
      desc: 'pair.rotate (outside the 166-method contract)',
      group: 'pairing',
    },
    {
      id: 'queue.metrics',
      method: 'queue.metrics',
      params: {},
      desc: 'queue.metrics (outside the 166-method contract)',
      group: 'queue',
    },
    {
      id: 'ledger.status',
      method: 'ledger.status',
      params: {},
      desc: 'ledger.status (outside the 166-method contract)',
      group: 'ledger',
    },
    {
      id: 'daemon.auth_info',
      method: 'daemon.auth_info',
      params: {},
      desc: 'daemon.auth_info (outside the 166-method contract)',
      group: 'auth',
    },
    {
      id: 'cancel.missing',
      method: 'cancel',
      params: {},
      desc: 'cancel with no rpc_id (outside the 166-method contract)',
      group: 'dispatch',
    },
  ];

  const extras = noExtras ? [] : EXTRAS.filter((item) => matchesSelection(item.id, only) && !matchesSkip(item.id));
  if (!selected.length && !extras.length) return skipRun('no method or supplemental probe selected', 2);

  const stopSelected = selected.includes('daemon.stop');
  const normalSelected = selected.filter((name) => name !== 'daemon.stop');

  fs.mkdirSync(path.join(ROOT, '.tmp'), { recursive: true });
  const nodeHome = fs.mkdtempSync(path.join(ROOT, '.tmp', 'parity', 'daemon-node-'));
  const rustHome = fs.mkdtempSync(path.join(ROOT, '.tmp', 'parity', 'daemon-rust-'));
  const normalizeNode = makeNormalizer(nodeHome);
  const normalizeRust = makeNormalizer(rustHome);
  const guardHome = (home, label) => {
    const resolved = path.resolve(home);
    const allowed = path.resolve(ROOT, '.tmp', 'parity') + path.sep;
    if (!resolved.toLowerCase().startsWith(allowed.toLowerCase())) {
      throw new Error(`${label} home is not under .tmp/parity: ${resolved}`);
    }
    const userHome = path.resolve(os.homedir(), '.browser-bridge');
    if (resolved.toLowerCase() === userHome.toLowerCase()) {
      throw new Error(`${label} home must not be the user state directory`);
    }
  };

  const nodePort = await freeSafePort();
  let rustPort = await freeSafePort();
  while (rustPort === nodePort) rustPort = await freeSafePort();
  if (FORBIDDEN_PORTS.has(nodePort) || FORBIDDEN_PORTS.has(rustPort)) {
    return skipRun('allocated a port in the reserved default range; refusing to continue', 2);
  }
  guardHome(nodeHome, 'Node');
  guardHome(rustHome, 'Rust');

  const cleanEnv = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (/^BB_/i.test(key)) continue;
    cleanEnv[key] = value;
  }
  const nodeEnv = {
    ...cleanEnv,
    BB_HOME: nodeHome,
    BB_NO_PROBE: '1',
    BB_AUTO_START: '0',
    BB_DAEMON_IDLE: 'never',
  };
  const rustEnv = {
    ...cleanEnv,
    BB_HOME_RS: rustHome,
    BB_NO_PROBE: '1',
    BB_AUTO_START: '0',
    BB_DAEMON_IDLE: 'never',
  };

  const logDir = path.dirname(outPath);
  const outBase = path.basename(outPath, '.json');
  const nodeLogPath = noOut ? null : path.join(logDir, `${outBase}.node.log`);
  const rustLogPath = noOut ? null : path.join(logDir, `${outBase}.rust.log`);
  const nodeState = spawnDaemon('node', NODE, [nodeDaemon, '--foreground', '--port', String(nodePort)], nodeEnv, nodeLogPath);
  const rustState = spawnDaemon('rust', rustExe, [...rustPrefix, '--port', String(rustPort), '--foreground'], rustEnv, rustLogPath);

  const startedAt = new Date().toISOString();
  const rows = [];
  let report = null;
  let setupOk = false;
  let daemon = null;
  let fatalError = null;
  let nodeToken = null;
  let rustToken = null;

  try {
    const [nodeReady, rustReady] = await Promise.all([
      waitReady(nodeState, nodeHome, nodePort, {}, startupTimeoutMs, normalizeNode),
      waitReady(rustState, rustHome, rustPort, {}, startupTimeoutMs, normalizeRust),
    ]);

    const makeDaemonInfo = (side, state, home, port, ready, normalize) => {
      const info = ready.ok ? ready.info : null;
      const health = ready.ok ? ready.health : null;
      const jsonKeys = info ? Object.keys(info).sort() : [];
      const displayArg = (arg) => {
        const text = String(arg);
        if (/^\d+$/.test(text)) return '<port>';
        return path.isAbsolute(text) ? rel(text) : text;
      };
      return {
        started: Boolean(ready.ok),
        reason: ready.ok ? null : normalize(ready.reason || 'not ready', 300),
        exe: side === 'node' ? 'node' : rel(state.exe),
        script: side === 'node' ? rel(nodeDaemon) : null,
        launcher: side === 'node' ? 'node-script' : rustLauncher,
        args: state.args.map(displayArg),
        requestedPort: port,
        port: info ? info.port : null,
        pid: info ? info.pid : null,
        version: health ? health.version : null,
        protocol: health ? health.protocol : null,
        service: health ? health.service : null,
        daemonJsonKeys: jsonKeys,
        daemonJsonProtocol: info
          ? {
              protocol: info.protocol === undefined ? null : info.protocol,
              protocolVersion: info.protocolVersion === undefined ? null : info.protocolVersion,
              features: Array.isArray(info.features) ? info.features : null,
            }
          : null,
        healthKeys: health ? Object.keys(health).sort() : [],
        token: info ? { present: true, length: String(info.token || '').length } : { present: false, length: 0 },
        logTail: ready.ok ? [] : logTail(state, normalize),
      };
    };

    const nodeInfo = makeDaemonInfo('node', nodeState, nodeHome, nodePort, nodeReady, normalizeNode);
    const rustInfo = makeDaemonInfo('rust', rustState, rustHome, rustPort, rustReady, normalizeRust);
    const nodeKeySet = new Set(nodeInfo.daemonJsonKeys);
    const rustKeySet = new Set(rustInfo.daemonJsonKeys);
    daemon = {
      node: nodeInfo,
      rust: rustInfo,
      daemonJsonKeyDiff: {
        onlyNode: [...nodeKeySet].filter((key) => !rustKeySet.has(key)),
        onlyRust: [...rustKeySet].filter((key) => !nodeKeySet.has(key)),
      },
      protocol: {
        nodeHealth: nodeInfo.protocol,
        rustHealth: rustInfo.protocol,
        matches: nodeInfo.protocol === rustInfo.protocol && nodeInfo.protocol !== null,
      },
    };

    if (!nodeReady.ok || !rustReady.ok) {
      const reason = [
        !nodeReady.ok ? `node: ${normalizeNode(nodeReady.reason || 'not ready', 240)}` : null,
        !rustReady.ok ? `rust: ${normalizeRust(rustReady.reason || 'not ready', 240)}` : null,
      ].filter(Boolean).join('; ');
      await cleanupAll();
      return finishRun({
        report: {
          schema: SCHEMA,
          generatedAt: startedAt,
          finishedAt: new Date().toISOString(),
          verdict: 'SETUP-ERROR',
          reason,
          harness: harnessMeta(),
          contract: contractMeta(),
          isolation: isolationMeta(),
          daemon,
          filters: filterMeta(),
          totals: emptyTotals(),
          cleanup: cleanupMeta(),
          rows: [],
        },
        exitCode: 2,
        human: null,
      });
    }

    setupOk = true;
    nodeToken = nodeReady.token;
    rustToken = rustReady.token;
    daemon.node.token = { present: true, length: String(nodeToken).length };
    daemon.rust.token = { present: true, length: String(rustToken).length };

    const callSide = async (port, token, method, params, rawOptions = {}) => {
      const res = await postRaw(port, {
        method,
        params,
        token,
        rawBody: rawOptions.rawBody === undefined ? null : rawOptions.rawBody,
        timeoutMs,
      });
      return res;
    };

    const describeResponse = (res, side, normalize) => {
      const body = res.body && typeof res.body === 'object' ? res.body : null;
      const error = body && body.error && typeof body.error === 'object' ? body.error : null;
      const ok = body ? body.ok === true : null;
      const code = error && error.code !== undefined ? String(error.code) : null;
      const message = error && error.message !== undefined ? normalize(error.message, 260) : '';
      const result = body && Object.prototype.hasOwnProperty.call(body, 'result') ? body.result : undefined;
      return {
        http: res.status,
        ok,
        code,
        message,
        ms: res.ms,
        timedOut: Boolean(res.timedOut),
        networkError: res.networkError ? normalize(res.networkError, 180) : null,
        parseError: res.parseError ? normalize(res.parseError, 180) : null,
        ...(body === null ? { bodyPreview: normalize(res.text, 180) } : {}),
        ...(side === 'rust' ? { unimplemented: false, unknown: false } : {}),
        ...(result !== undefined ? { result } : {}),
      };
    };

    const classify = (nodeRow, rustRow, methodName) => {
      const rustText = `${rustRow.message || ''}`;
      const rustUnimplemented =
        rustRow.code === 'E_UNSUPPORTED_CAPABILITY' &&
        (/未实现/.test(rustText) || rustRow.unimplemented === true) &&
        nodeRow.code !== 'E_UNSUPPORTED_CAPABILITY';
      const nodeUnknown = nodeRow.http === 404 && nodeRow.code === 'E_UNKNOWN_METHOD';
      const rustUnknown = rustRow.http === 404 && rustRow.code === 'E_UNKNOWN_METHOD';
      if (nodeRow.timedOut) return { verdict: 'mismatch', reason: 'node-timeout' };
      if (rustRow.timedOut) return { verdict: 'mismatch', reason: 'rust-timeout' };
      if (nodeRow.networkError && nodeRow.http === 0) return { verdict: 'mismatch', reason: 'node-network' };
      if (rustRow.networkError && rustRow.http === 0) return { verdict: 'mismatch', reason: 'rust-network' };
      if (rustUnimplemented) return { verdict: 'missing', reason: 'rust-unimplemented' };
      if (nodeUnknown && !rustUnknown) return { verdict: 'mismatch', reason: 'node-unknown-method' };
      if (rustUnknown && !nodeUnknown) return { verdict: 'missing', reason: 'rust-unknown-method' };
      const httpMatch = nodeRow.http === rustRow.http;
      const okMatch = nodeRow.ok === rustRow.ok;
      const codeMatch = (nodeRow.code ?? null) === (rustRow.code ?? null);
      if (httpMatch && okMatch && codeMatch) return { verdict: 'covered', reason: 'ok' };
      const parts = [];
      if (!httpMatch) parts.push('http');
      if (!okMatch) parts.push('ok');
      if (!codeMatch) parts.push('code');
      return { verdict: 'mismatch', reason: parts.join('+') || 'unknown' };
    };

    const buildRow = (params) => {
      const {
        id,
        kind,
        method,
        owner,
        effect,
        desc,
        group,
        request,
        nodeRes,
        rustRes,
      } = params;
      const nodeRowRaw = describeResponse(nodeRes, 'node', normalizeNode);
      const rustRowRaw = describeResponse(rustRes, 'rust', normalizeRust);
      const nodeResult = nodeRowRaw.result;
      const rustResult = rustRowRaw.result;
      const resultKeys = (value) => (value && typeof value === 'object' && !Array.isArray(value) ? Object.keys(value).sort() : null);
      nodeRowRaw.resultKeys = resultKeys(nodeResult);
      rustRowRaw.resultKeys = resultKeys(rustResult);
      delete nodeRowRaw.result;
      delete rustRowRaw.result;

      const bothOk = nodeRowRaw.ok === true && rustRowRaw.ok === true;
      const nodeShape = bothOk ? shapeOf(nodeResult) : null;
      const rustShape = bothOk ? shapeOf(rustResult) : null;
      const resultShapeEqual = bothOk ? JSON.stringify(nodeShape) === JSON.stringify(rustShape) : null;
      const resultShapeDiff = bothOk && !resultShapeEqual ? shapeDiff(nodeShape, rustShape) : [];
      const messageCompared = !(nodeRowRaw.message === '' && rustRowRaw.message === '');
      const messageEqual = messageCompared ? nodeRowRaw.message === rustRowRaw.message : null;
      const rustUnimplemented =
        rustRowRaw.code === 'E_UNSUPPORTED_CAPABILITY' &&
        /未实现/.test(rustRowRaw.message || '') &&
        nodeRowRaw.code !== 'E_UNSUPPORTED_CAPABILITY';
      rustRowRaw.unimplemented = rustUnimplemented;
      rustRowRaw.unknown = rustRowRaw.http === 404 && rustRowRaw.code === 'E_UNKNOWN_METHOD';

      const classification = kind === 'method'
        ? classify(nodeRowRaw, rustRowRaw, method)
        : classify(nodeRowRaw, rustRowRaw, method || id);

      const row = {
        id,
        kind,
        method: method || null,
        owner: owner || null,
        effect: effect || null,
        group: group || null,
        desc: desc || null,
        params: request ? request.params : (params.request ? params.request.params : {}),
        node: nodeRowRaw,
        rust: rustRowRaw,
        verdict: classification.verdict,
        reason: classification.reason,
        messageEqual,
        resultShapeEqual,
        ...(resultShapeDiff.length ? { resultShapeDiff } : {}),
        ...(messageCompared && !messageEqual ? { messageDiff: { node: nodeRowRaw.message, rust: rustRowRaw.message } } : {}),
      };
      if (row.statusValues === undefined && method === 'status' && bothOk) {
        const valueDiffs = diffValues(normalizeVolatile(nodeResult), normalizeVolatile(rustResult));
        row.statusValues = { equal: valueDiffs.length === 0, diffs: valueDiffs };
      }
      for (const side of ['node', 'rust']) {
        const errorCode = row[side].code;
        row[side].codeKnown = errorCode === null ? null : errorCodes.has(errorCode);
      }
      return row;
    };

    const probeOne = async (sidePort, sideToken, method, extra) => {
      return callSide(sidePort, sideToken, method, {}, extra || {});
    };

    for (const name of normalSelected) {
      const entry = contractByName.get(name) || { name, owner: null, effect: null };
      const nodeRes = await probeOne(nodePort, nodeToken, name);
      const rustRes = await probeOne(rustPort, rustToken, name);
      rows.push(
        buildRow({
          id: name,
          kind: 'method',
          method: name,
          owner: entry.owner,
          effect: entry.effect,
          request: { params: {} },
          nodeRes,
          rustRes,
        }),
      );
    }

    for (const extra of extras) {
      const tokenFor = (side) => {
        const chosen = extra.token === undefined ? 'valid' : extra.token;
        if (chosen === 'none') return null;
        if (chosen === 'wrong') return 'parity-invalid-token';
        return side === 'node' ? nodeToken : rustToken;
      };
      const raw = extra.rawBody !== undefined ? { rawBody: extra.rawBody } : {};
      const nodeRes = extra.rawBody !== undefined
        ? await callSide(nodePort, tokenFor('node'), null, {}, raw)
        : await callSide(nodePort, tokenFor('node'), extra.method, extra.params || {});
      const rustRes = extra.rawBody !== undefined
        ? await callSide(rustPort, tokenFor('rust'), null, {}, raw)
        : await callSide(rustPort, tokenFor('rust'), extra.method, extra.params || {});
      rows.push(
        buildRow({
          id: extra.id,
          kind: 'supplemental',
          method: extra.method,
          group: extra.group,
          desc: extra.desc,
          request: { params: extra.params || {} },
          nodeRes,
          rustRes,
        }),
      );
    }

    if (stopSelected) {
      const nodeRes = await callSide(nodePort, nodeToken, 'daemon.stop', {});
      const rustRes = await callSide(rustPort, rustToken, 'daemon.stop', {});
      const row = buildRow({
        id: 'daemon.stop',
        kind: 'method',
        method: 'daemon.stop',
        owner: 'local',
        effect: 'control_plane',
        request: { params: {} },
        nodeRes,
        rustRes,
      });
      const stopDeadline = Date.now() + shutdownTimeoutMs;
      while (Date.now() < stopDeadline && (!nodeState.exited || !rustState.exited)) await sleep(100);
      row.shutdown = {
        node: {
          exited: nodeState.exited,
          exitCode: nodeState.exitCode,
          signal: nodeState.signal,
          alive: nodeState.pid ? isPidAlive(nodeState.child && nodeState.child.pid) : false,
        },
        rust: {
          exited: rustState.exited,
          exitCode: rustState.exitCode,
          signal: rustState.signal,
          alive: rustState.pid ? isPidAlive(rustState.child && rustState.child.pid) : false,
        },
      };
      rows.push(row);
    }
  } catch (error) {
    fatalError = String((error && error.stack) || error);
  } finally {
    await cleanupAll();
  }

  if (fatalError) {
    return finishRun({
      report: {
        schema: SCHEMA,
        generatedAt: startedAt,
        finishedAt: new Date().toISOString(),
        verdict: 'ERROR',
        reason: redactText(fatalError).slice(0, 600),
        harness: harnessMeta(),
        contract: contractMeta(),
        isolation: isolationMeta(),
        daemon,
        filters: filterMeta(),
        totals: emptyTotals(),
        rows,
      },
      exitCode: 1,
      human: null,
    });
  }

  // ---- aggregation ----
  const methodRows = rows.filter((row) => row.kind === 'method');
  const extraRows = rows.filter((row) => row.kind === 'supplemental');
  const probed = methodRows.length;
  const coveredRows = methodRows.filter((row) => row.verdict === 'covered');
  const mismatchRows = methodRows.filter((row) => row.verdict === 'mismatch');
  const missingRows = methodRows.filter((row) => row.verdict === 'missing');
  const shapeRows = methodRows.filter((row) => row.resultShapeEqual === false);
  const shapeCompared = methodRows.filter((row) => row.resultShapeEqual !== null);
  const messageRows = methodRows.filter((row) => row.messageEqual !== null);
  const messageDifferent = messageRows.filter((row) => row.messageEqual === false);
  const extraMismatches = extraRows.filter((row) => row.verdict !== 'covered');
  const stopRow = methodRows.find((row) => row.id === 'daemon.stop') || null;
  const shutdownOk = stopRow && stopRow.shutdown
    ? Boolean(stopRow.shutdown.node.exited && stopRow.shutdown.rust.exited)
    : null;
  const unknownErrorCodes = [...new Set(
    rows.flatMap((row) => ['node', 'rust'].flatMap((side) => {
      const item = row[side];
      if (item && item.code && item.codeKnown === false) return [item.code];
      return [];
    })),
  )].sort();

  const byOwner = {};
  for (const row of methodRows) {
    const key = row.owner || 'unknown';
    byOwner[key] = byOwner[key] || { total: 0, covered: 0, mismatches: 0, missing: 0, shapeMismatches: 0 };
    byOwner[key].total += 1;
    if (row.verdict === 'covered') byOwner[key].covered += 1;
    if (row.verdict === 'mismatch') byOwner[key].mismatches += 1;
    if (row.verdict === 'missing') byOwner[key].missing += 1;
    if (row.resultShapeEqual === false) byOwner[key].shapeMismatches += 1;
  }
  const outcomes = {};
  for (const row of methodRows) {
    const key = row.node.ok === true ? 'ok' : row.node.code || `http${row.node.http}`;
    outcomes[key] = (outcomes[key] || 0) + 1;
  }
  const sortedOutcomes = Object.fromEntries(Object.entries(outcomes).sort((a, b) => b[1] - a[1]));

  const coveragePct = probed ? round((coveredRows.length / probed) * 100, 1) : 0;
  const contractCoveragePct = round((coveredRows.length / methods.length) * 100, 1);

  const primarySelected = selected.length > 0;
  const primaryPassed = !primarySelected || (probed > 0 && mismatchRows.length === 0 && missingRows.length === 0 && (shutdownOk !== false));
  const shapePassed = shapeRows.length === 0;
  const extraPassed = extraMismatches.length === 0;
  const extraBlocking = strictExtra || !primarySelected;
  const overallPassed = primaryPassed && (!extraBlocking || extraPassed) && (!strictShape || shapePassed);
  const exitCode = overallPassed ? 0 : 1;

  // Cleanup evidence: homes should be gone and daemons should not be alive.
  const cleanup = cleanupMeta();
  const statusRow = methodRows.find((row) => row.method === 'status') || null;

  report = {
    schema: SCHEMA,
    generatedAt: startedAt,
    finishedAt: new Date().toISOString(),
    verdict: overallPassed ? 'PASS' : 'GAPS',
    verdicts: {
      primary: primarySelected ? (primaryPassed ? 'PASS' : 'GAPS') : 'NOT-SELECTED',
      successShape: shapePassed ? 'PASS' : 'GAPS',
      supplemental: extraPassed ? 'PASS' : 'GAPS',
      strictShape,
      strictExtra,
    },
    harness: harnessMeta(),
    contract: contractMeta(),
    isolation: isolationMeta(),
    daemon,
    filters: filterMeta(),
    totals: {
      contractMethods: methods.length,
      selectedMethods: selected.length,
      probedMethods: probed,
      covered: coveredRows.length,
      mismatches: mismatchRows.length,
      missing: missingRows.length,
      nodeUnknown: methodRows.filter((row) => row.reason === 'node-unknown-method').length,
      probeErrors: methodRows.filter((row) => /network|timeout/.test(row.reason || '')).length,
      coveragePct,
      contractCoveragePct,
      shapeCompared: shapeCompared.length,
      shapeMismatches: shapeRows.length,
      messagesCompared: messageRows.length,
      messagesEqual: messageRows.length - messageDifferent.length,
      messagesDifferent: messageDifferent.length,
      supplemental: extraRows.length,
      supplementalMismatches: extraMismatches.length,
      unknownErrorCodes,
      outcomes: sortedOutcomes,
      byOwner,
    },
    shutdown: stopRow && stopRow.shutdown ? stopRow.shutdown : { notProbed: true },
    statusValues: statusRow && statusRow.statusValues
      ? { compared: true, equal: statusRow.statusValues.equal, diffs: statusRow.statusValues.diffs }
      : { compared: false, equal: null, diffs: [] },
    cleanup,
    mismatchList: [...mismatchRows, ...missingRows].map((row) => ({
      method: row.method,
      verdict: row.verdict,
      reason: row.reason,
      node: { http: row.node.http, ok: row.node.ok, code: row.node.code },
      rust: { http: row.rust.http, ok: row.rust.ok, code: row.rust.code },
    })),
    missingMethods: missingRows.map((row) => row.method),
    shapeMismatchList: shapeRows.map((row) => ({
      method: row.method,
      owner: row.owner,
      node: { keys: row.node.resultKeys || null },
      rust: { keys: row.rust.resultKeys || null },
      diff: row.resultShapeDiff || [],
    })),
    supplementalList: extraRows.map((row) => ({
      id: row.id,
      method: row.method,
      verdict: row.verdict,
      reason: row.reason,
      node: { http: row.node.http, ok: row.node.ok, code: row.node.code, message: truncate(row.node.message, 120) },
      rust: { http: row.rust.http, ok: row.rust.ok, code: row.rust.code, message: truncate(row.rust.message, 120) },
    })),
    messageExamples: messageDifferent.slice(0, 12).map((row) => ({
      method: row.method,
      node: truncate(row.node.message, 160),
      rust: truncate(row.rust.message, 160),
    })),
    extras: extraRows,
    rows,
  };

  if (report.shapeMismatchList.length) {
    for (const item of report.shapeMismatchList) {
      const row = rows.find((candidate) => candidate.method === item.method && candidate.kind === 'method');
      if (!row) continue;
      item.node.keys = row.node.resultKeys || null;
      item.rust.keys = row.rust.resultKeys || null;
    }
  }

  let written = false;
  if (!noOut) {
    try {
      fs.mkdirSync(path.dirname(outPath), { recursive: true });
      fs.writeFileSync(outPath, JSON.stringify(report, null, 2) + '\n', 'utf8');
      report.reportPath = rel(outPath);
      written = true;
    } catch (error) {
      report.reportWriteError = String((error && error.message) || error);
    }
  }

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  } else {
    writeHuman(report);
  }
  process.exitCode = exitCode;
  return undefined;

  function harnessMeta() {
    return {
      node: process.version,
      platform: process.platform,
      arch: process.arch,
      nodeDaemon: rel(nodeDaemon),
      rustExe: { ...fileMeta(rustExe), launcher: rustLauncher },
      workdir: '<repo>',
    };
  }

  function contractMeta() {
    return {
      methodsPath: rel(contractPath),
      methodsSchemaVersion: contract.schemaVersion ?? null,
      methodNames: methods.length,
      protocolCurrent: contract.protocolCurrent ?? null,
      errorsPath: rel(errorsPath),
      errorCodes: errorCodes.size,
    };
  }

  function isolationMeta() {
    return {
      nodeHome: '<BB_HOME>',
      rustHome: '<BB_HOME_RS>',
      inheritedBBEnvRemoved: true,
      userHomeTouched: false,
      reservedPortRangeUsed: false,
      env: {
        node: ['BB_HOME=<BB_HOME>', 'BB_NO_PROBE=1', 'BB_AUTO_START=0', 'BB_DAEMON_IDLE=never'],
        rust: ['BB_HOME_RS=<BB_HOME_RS>', 'BB_NO_PROBE=1', 'BB_AUTO_START=0', 'BB_DAEMON_IDLE=never'],
      },
      cleanup: cleanupMeta(),
    };
  }

  function cleanupMeta() {
    return {
      homesRemoved: !fs.existsSync(nodeHome) && !fs.existsSync(rustHome),
      nodeAlive: nodeState && nodeState.pid ? isPidAlive(nodeState.pid) : false,
      rustAlive: rustState && rustState.pid ? isPidAlive(rustState.pid) : false,
      logs: [nodeLogPath, rustLogPath].filter(Boolean).map((item) => rel(item)),
    };
  }

  async function cleanupAll() {
    // Force-stop anything that is still running, then remove the isolated homes.
    for (const state of [nodeState, rustState]) {
      if (state && state.child && !state.exited) killTree(state.child);
    }
    const waitDeadline = Date.now() + 5000;
    while (Date.now() < waitDeadline && [nodeState, rustState].some((state) => state && state.child && !state.exited)) {
      await sleep(100);
    }
    for (const state of [nodeState, rustState]) {
      if (state && state.child) {
        try {
          state.child.kill('SIGKILL');
        } catch {
          /* already gone */
        }
      }
    }
    await sleep(150);
    for (const state of [nodeState, rustState]) {
      if (state && state.pid) {
        try {
          spawnSync('taskkill', ['/PID', String(state.pid), '/T', '/F'], { stdio: 'ignore', timeout: 5000, windowsHide: true });
        } catch {
          /* already gone */
        }
      }
    }
    if (!quietLogWrites()) {
      for (const [state, logPath] of [[nodeState, nodeLogPath], [rustState, rustLogPath]]) {
        if (!logPath || !state) continue;
        try {
          fs.mkdirSync(path.dirname(logPath), { recursive: true });
          const text = redactText([state.stdout, state.stderr].filter(Boolean).join(''));
          fs.writeFileSync(logPath, text + (text.endsWith('\n') || !text ? '' : '\n'), 'utf8');
        } catch {
          /* logs are best-effort */
        }
      }
    }
    await sleep(150);
    for (const home of [nodeHome, rustHome]) {
      try {
        fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 150 });
      } catch {
        /* best-effort on Windows */
      }
    }
  }

  function filterMeta() {
    return {
      only,
      skip,
      limit,
      extrasEnabled: !noExtras,
      timeoutMs,
      startupTimeoutMs,
      shutdownTimeoutMs,
      strictShape,
      strictExtra,
    };
  }

  function emptyTotals() {
    return {
      contractMethods: methods.length,
      selectedMethods: selected.length,
      probedMethods: 0,
      covered: 0,
      mismatches: 0,
      missing: 0,
      shapeMismatches: 0,
      supplemental: extras.length,
    };
  }

  function quietLogWrites() {
    return noOut;
  }

  function finishRun(result) {
    const finalReport = result.report;
    if (!noOut) {
      try {
        fs.mkdirSync(path.dirname(outPath), { recursive: true });
        fs.writeFileSync(outPath, JSON.stringify(finalReport, null, 2) + '\n', 'utf8');
        finalReport.reportPath = rel(outPath);
      } catch (error) {
        finalReport.reportWriteError = String((error && error.message) || error);
      }
    }
    if (asJson) process.stdout.write(JSON.stringify(finalReport, null, 2) + '\n');
    else if (result.human) process.stdout.write(result.human + '\n');
    else if (finalReport.verdict === 'SETUP-ERROR' || finalReport.verdict === 'ERROR') {
      process.stderr.write(`[matrix-daemon] ${finalReport.verdict}: ${finalReport.reason || 'setup failed'}\n`);
      if (!asJson) process.stdout.write(JSON.stringify(finalReport, null, 2) + '\n');
    }
    process.exitCode = result.exitCode;
    return undefined;
  }
}

function writeHuman(report) {
  const lines = [];
  const t = report.totals;
  const d = report.daemon || {};
  lines.push('daemon method parity: Node vs Rust');
  lines.push(`contract : ${report.contract.methodsPath} (${report.contract.methodNames} methods; protocol ${report.contract.protocolCurrent})`);
  lines.push(`daemons  : node ${d.node && d.node.started ? `pid ${d.node.pid} port ${d.node.port} v${d.node.version}` : 'NOT READY'}; rust ${d.rust && d.rust.started ? `pid ${d.rust.pid} port ${d.rust.port} v${d.rust.version}` : 'NOT READY'} (${d.rust ? d.rust.launcher : '?'})`);
  lines.push(`selected : ${report.filters.only.length ? report.filters.only.join(',') : 'all'}${report.filters.limit !== null ? ` limit=${report.filters.limit}` : ''}; probed ${t.probedMethods}/${report.contract.methodNames}`);
  lines.push(`primary  : covered ${t.covered}; mismatches ${t.mismatches}; missing ${t.missing}; node-unknown ${t.nodeUnknown}; probe-errors ${t.probeErrors}; coverage ${t.coveragePct}% (${t.covered}/${t.probedMethods})`);
  lines.push(`success  : result-shape compared ${t.shapeCompared}; shape mismatches ${t.shapeMismatches}${report.filters.strictShape ? ' (gating)' : ' (informational)'}`);
  lines.push(`messages : ${t.messagesEqual}/${t.messagesCompared} equal${report.filters.strictShape ? '' : ' (informational)'}`);
  if (report.statusValues && report.statusValues.compared) {
    lines.push(`status   : normalized payload values ${report.statusValues.equal ? 'equal' : `differ (${report.statusValues.diffs.length})`}`);
  }
  lines.push(`extras   : ${t.supplemental} supplemental probes; ${t.supplementalMismatches} mismatch${report.filters.strictExtra ? ' (gating)' : ' (informational)'}`);
  if (t.unknownErrorCodes.length) lines.push(`unknown error codes: ${t.unknownErrorCodes.join(', ')}`);
  const outcomes = Object.entries(t.outcomes || {});
  if (outcomes.length) lines.push(`node outcomes: ${outcomes.map(([key, count]) => `${key}=${count}`).join(', ')}`);
  lines.push(`daemon.json: only-node=[${(d.daemonJsonKeyDiff && d.daemonJsonKeyDiff.onlyNode || []).join(', ')}]; only-rust=[${(d.daemonJsonKeyDiff && d.daemonJsonKeyDiff.onlyRust || []).join(', ')}]`);
  lines.push(`shutdown : ${report.shutdown && report.shutdown.notProbed ? 'not probed' : `node exited=${report.shutdown.node.exited}; rust exited=${report.shutdown.rust.exited}`}`);
  if (report.mismatchList.length) {
    lines.push('');
    lines.push('primary mismatches / missing:');
    for (const item of report.mismatchList) {
      lines.push(`  - ${item.method}: [${item.verdict}:${item.reason}] node=${item.node.http}/ok=${item.node.ok}/code=${item.node.code || '-'}; rust=${item.rust.http}/ok=${item.rust.ok}/code=${item.rust.code || '-'}`);
    }
  }
  if (report.shapeMismatchList.length) {
    lines.push('');
    lines.push('success result-shape mismatches:');
    for (const item of report.shapeMismatchList) {
      lines.push(`  - ${item.method}: ${item.diff.map((entry) => `${entry.pointer}(${entry.kind})`).join(', ')}`);
    }
  }
  if (report.supplementalList.length) {
    const bad = report.supplementalList.filter((item) => item.verdict !== 'covered');
    if (bad.length) {
      lines.push('');
      lines.push('supplemental mismatches:');
      for (const item of bad) {
        lines.push(`  - ${item.id}: [${item.verdict}:${item.reason}] node=${item.node.http}/ok=${item.node.ok}/code=${item.node.code || '-'}; rust=${item.rust.http}/ok=${item.rust.ok}/code=${item.rust.code || '-'}`);
      }
    }
  }
  if (report.messageExamples.length) {
    lines.push('');
    lines.push('message differences (first examples, informational):');
    for (const item of report.messageExamples.slice(0, 6)) {
      lines.push(`  - ${item.method}`);
      lines.push(`      node: ${item.node.slice(0, 120)}`);
      lines.push(`      rust: ${item.rust.slice(0, 120)}`);
    }
  }
  lines.push('');
  lines.push(`verdict  : primary=${report.verdicts.primary}; success-shape=${report.verdicts.successShape}; supplemental=${report.verdicts.supplemental}`);
  lines.push(`cleanup  : homesRemoved=${report.cleanup.homesRemoved}; nodeAlive=${report.cleanup.nodeAlive}; rustAlive=${report.cleanup.rustAlive}`);
  lines.push(`report   : ${report.reportPath || '(not written)'}${report.reportWriteError ? ` (write error: ${report.reportWriteError})` : ''}`);
  process.stdout.write(lines.join('\n') + '\n');
}

function skipRun(message, code) {
  const payload = {
    schema: SCHEMA,
    generatedAt: new Date().toISOString(),
    verdict: 'SKIP',
    reason: message,
  };
  if (process.argv.slice(2).includes('--json')) process.stdout.write(JSON.stringify(payload, null, 2) + '\n');
  else process.stderr.write(`[matrix-daemon] ${message}\n`);
  process.exitCode = code;
  return undefined;
}

main().catch((error) => {
  process.stderr.write(`[matrix-daemon] fatal: ${redactText(error && error.stack ? error.stack : error)}\n`);
  killAllDaemons();
  process.exitCode = 1;
});
