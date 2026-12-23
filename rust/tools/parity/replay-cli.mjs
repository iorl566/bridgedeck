#!/usr/bin/env node
// rust/tools/parity/replay-cli.mjs
//
// Safe-command CLI replay: Node CLI vs Rust CLI against the SAME isolated
// Node daemon.
//
// Both CLIs read the same temporary BB_HOME (daemon.json, token, port, audit
// log, daemon.log), so differences are CLI behavior rather than daemon state.
// Only read/local commands are run: status, browsers, session list, audit
// list, recipe list, logs, doctor, settings (get), schema, version, help,
// and one daemon-role status probe. No browser actions, no writes, no install,
// no pairing mutations.
//
// Comparison:
//   - process exit code
//   - normalized stdout (JSON deep diff for JSON commands, line diff for text)
//   - normalized stderr
// Normalization replaces the isolated home/port/pids/timestamps/uptimes/sizes
// and redacts tokens. A case+pointer allowlist (rust/tools/parity/
// replay-allowlist.json) can accept explicitly reviewed differences.
//
// Usage:
//   node rust/tools/parity/replay-cli.mjs
//   node rust/tools/parity/replay-cli.mjs --json
//   node rust/tools/parity/replay-cli.mjs --only=status,doctor,logs
//   node rust/tools/parity/replay-cli.mjs --self-check --no-allowlist
//   RUST_BRIDGE_BIN=rust/target/release/bridge.exe node rust/tools/parity/replay-cli.mjs
//
// Exit codes:
//   0  all cases match (including allowlisted matches); cleanup is clean
//   1  at least one case has a blocking difference
//   2  setup problem: missing binary/daemon, bad flags, or nothing selected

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
const SCHEMA = 'bridge.parity.replay-cli/1';
const MAX_CAPTURE = 8 * 1024 * 1024;
const MAX_DIFFS = 200;
const MAX_LINE_DIFFS = 80;
const DEFAULT_TIMEOUT_MS = 20000;
const DEFAULT_STARTUP_TIMEOUT_MS = 15000;
const DEFAULT_DAEMON_SHUTDOWN_MS = 5000;
const DEFAULT_ALLOWLIST = 'rust/tools/parity/replay-allowlist.json';
const FORBIDDEN_PORTS = new Set([52900, 52901, 52902, 52903, 52904, 52905, 52906, 52907, 52908, 52909]);
const VOLATILE_KEYS = [
  [/^pid$/i, '<pid>'],
  [/^port$/i, '<port>'],
  [/^(token|secret|password|authorization|api[_-]?key)$/i, '<redacted>'],
  [/^(id|sessionid)$/i, '<id>'],
  [/^(at|ts|now)$/i, '<timestamp>'],
  [/^(startedat|startedatms|starttime|createdat|updatedat|connectedat|servedat|completedat|lastseenat|generatedat|finishedat|expiresat|checkedat|recoveredat|snapshotat|lastcheckat|pairedat|pendinguntil|commituntil|rotationuntil|nextcheckat)$/i, '<timestamp>'],
  [/^(uptimems|elapsedms|durationms|tookms|waitedms|latencyms)$/i, '<duration>'],
  [/^(size|bytes|freebytes|totalbytes|usedbytes|availablebytes)$/i, '<size>'],
  [/^(rss|heapused|heaptotal|external|arraybuffers|memory|load|cpu|freemem|totalmem|appends|syncs|writes|reads|rejected)$/i, '<metric>'],
];

const argv = process.argv.slice(2);

const USAGE = `Node vs Rust CLI safe-command replay

Usage:
  node rust/tools/parity/replay-cli.mjs [options]

Options:
  --json                  print the JSON report (it is also written to --out)
  --only=a,b              run only matching case ids (exact or prefix)
  --limit=N               run at most the first N selected cases
  --timeout=MS            per-CLI-run timeout in ms (default ${DEFAULT_TIMEOUT_MS})
  --node-cli=PATH         Node CLI entry (default cli/bridge.mjs)
  --node-daemon=PATH      Node daemon entry (default daemon/server.mjs)
  --rust-bin=PATH         Rust CLI binary (default RUST_BRIDGE_BIN or
                          rust/target/release/bridge[.exe])
  --self-check            run the Node CLI on both sides (harness self-test)
  --allowlist=PATH        JSON allowlist (default ${DEFAULT_ALLOWLIST})
  --no-allowlist          ignore the allowlist
  --out=PATH              JSON report path (default .tmp/parity/replay-cli.json)
  --no-out                do not write a report or daemon log
  --help, -h              show this help

Cases are read-only or local: status, browsers, session list, audit list,
recipe list, logs, doctor, settings (get), schema, version, help, and daemon
status. Nothing starts a browser, opens a session, writes settings, pairs a
device, installs anything, or stops the daemon. daemon.log and the audit
directory are the only daemon-side state that these read commands touch.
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

function typeName(value) {
  if (value === null) return 'null';
  if (Array.isArray(value)) return 'array';
  return typeof value;
}

function firstJson(text) {
  const raw = String(text || '');
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith('{')) continue;
    try {
      return JSON.parse(trimmed);
    } catch {
      /* keep looking */
    }
  }
  const whole = raw.trim();
  if (whole.startsWith('{')) {
    try {
      return JSON.parse(whole);
    } catch {
      /* no envelope */
    }
  }
  return null;
}

function redactText(text) {
  let out = String(text === null || text === undefined ? '' : text);
  out = out.replace(/\b(Bearer)\s+[A-Za-z0-9._~+/=-]+/gi, '$1 <redacted>');
  out = out.replace(/((?:token|secret|password|authorization|api[_-]?key)\s*[=:]\s*["']?)([^\s"',;}\]]+)/gi, '$1<redacted>');
  out = out.replace(/([?&](?:token|key|secret)=)[^&\s]+/gi, '$1<redacted>');
  out = out.replace(/\b[a-f0-9]{32,}\b/gi, '<redacted-hex>');
  return out;
}

function redactSecretsLight(text) {
  let out = String(text === null || text === undefined ? '' : text);
  out = out.replace(/\b(Bearer)\s+[A-Za-z0-9._~+/=-]+/gi, '$1 <redacted>');
  out = out.replace(/((?:token|secret|password|authorization|api[_-]?key)\s*[=:]\s*["']?)([^\s"',;}\]]+)/gi, '$1<redacted>');
  out = out.replace(/([?&](?:token|key|secret)=)[^&\s]+/gi, '$1<redacted>');
  return out;
}

function truncate(value, max = 240) {
  const text = String(value === null || value === undefined ? '' : value).replace(/\s+/g, ' ').trim();
  return text.length > max ? text.slice(0, max - 3) + '...' : text;
}

function makeNormalizer(home, rustRoleHome, tmpRoot) {
  const variants = [];
  for (const [needle, label] of [
    [home, '<BB_HOME>'],
    [rustRoleHome, '<BB_HOME_RS>'],
    [ROOT, '<repo>'],
    [tmpRoot, '<tmp>'],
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
  return function normalizeString(value, mode = 'json') {
    let out = mode === 'text' ? redactText(value) : redactSecretsLight(value);
    for (const [needle, label] of variants) out = out.split(needle).join(label);
    out = out.replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z?/g, '<timestamp>');
    out = out.replace(/127\.0\.0\.1:(\d+)/g, '127.0.0.1:<port>');
    out = out.replace(/\bport[ =:]+\d+/gi, 'port=<port>');
    out = out.replace(/\bpid[ =:]+\d+/gi, 'pid=<pid>');
    out = out.replace(/\buptime\s+\d+(?:\.\d+)?\s*(?:ms|s|m|h)?/gi, 'uptime <duration>');
    out = out.replace(/运行\s+\d+(?:\.\d+)?\s*(?:ms|s|m|h)?/g, '运行 <duration>');
    out = out.replace(/\b\d+(?:\.\d+)?\s*(?:B|KB|MB|GB)\b/g, '<size>');
    out = out.replace(/[A-Za-z]:\\[^\s"'`]+/g, '<abs-path>');
    out = out.replace(/\\\\/g, '/').split(path.sep).join('/');
    return out;
  };
}

function normalize(value, ctx, keyHint = '', mode = 'json') {
  if (value === null || value === undefined) return value;
  if (typeof value === 'string') {
    const rule = VOLATILE_KEYS.find(([re]) => re.test(keyHint));
    if (rule) return rule[1];
    return ctx.normalizeString(value, mode);
  }
  if (typeof value === 'number' || typeof value === 'boolean') {
    const rule = VOLATILE_KEYS.find(([re]) => re.test(keyHint));
    if (rule) return rule[1];
    return value;
  }
  if (Array.isArray(value)) return value.map((item) => normalize(item, ctx, keyHint, mode));
  if (typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = normalize(value[key], ctx, key, mode);
    return out;
  }
  return value;
}

function diffValues(a, b, pointer = '', out = [], depth = 0) {
  if (out.length >= MAX_DIFFS || depth > 14) return out;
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
      if (!(key in b)) out.push({ pointer: `${pointer}/${key}`, kind: 'missing-in-rust', node: truncate(JSON.stringify(a[key]), 200) });
    }
    for (const key of kb) {
      if (!(key in a)) out.push({ pointer: `${pointer}/${key}`, kind: 'extra-in-rust', rust: truncate(JSON.stringify(b[key]), 200) });
    }
    for (const key of ka) {
      if (key in b) diffValues(a[key], b[key], `${pointer}/${key}`, out, depth + 1);
    }
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) {
      out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    }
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

function diffLineSets(a, b, pointerPrefix = '/line', limit = MAX_LINE_DIFFS) {
  const al = String(a).split('\n');
  const bl = String(b).split('\n');
  const out = [];
  const count = Math.max(al.length, bl.length);
  for (let index = 0; index < count; index += 1) {
    const la = al[index];
    const lb = bl[index];
    if (la === lb) continue;
    out.push({
      pointer: `${pointerPrefix}/${index + 1}`,
      kind: 'value',
      node: la === undefined ? '<absent>' : truncate(la, 200),
      rust: lb === undefined ? '<absent>' : truncate(lb, 200),
    });
    if (out.length >= limit) break;
  }
  return out;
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

// ---------------------------------------------------------------------------
// Process / network helpers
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

function killAll() {
  for (const child of activeChildren) killTree(child);
}

process.on('SIGINT', () => {
  killAll();
  process.exit(130);
});
process.on('SIGTERM', () => {
  killAll();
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

function runCommand(exe, args, env, timeoutMs) {
  return new Promise((resolve) => {
    const started = Date.now();
    let child;
    try {
      child = spawn(exe, args, {
        cwd: ROOT,
        env,
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      });
    } catch (error) {
      resolve({
        exit: null,
        signal: null,
        stdout: '',
        stderr: '',
        ms: 0,
        timedOut: false,
        spawnError: String((error && error.message) || error),
      });
      return;
    }
    activeChildren.add(child);
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    let spawnError = null;
    let settled = false;
    let timer = null;
    let fallback = null;
    const finish = (code, signal) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      if (fallback) clearTimeout(fallback);
      activeChildren.delete(child);
      resolve({
        exit: code === undefined ? null : code,
        signal: signal || null,
        stdout: stdout.slice(0, MAX_CAPTURE),
        stderr: stderr.slice(0, MAX_CAPTURE),
        ms: Date.now() - started,
        timedOut,
        spawnError,
      });
    };
    child.stdout.on('data', (chunk) => {
      if (stdout.length < MAX_CAPTURE) stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      if (stderr.length < MAX_CAPTURE) stderr += chunk;
    });
    child.on('error', (error) => {
      spawnError = String((error && error.message) || error);
      if (child.pid === undefined) finish(null, null);
    });
    child.on('close', (code, signal) => finish(code, signal));
    timer = setTimeout(() => {
      timedOut = true;
      killTree(child);
      fallback = setTimeout(() => finish(null, null), 2500);
    }, timeoutMs);
  });
}

// ---------------------------------------------------------------------------
// Daemon startup / cleanup
// ---------------------------------------------------------------------------

function spawnDaemon(scriptPath, args, env) {
  const state = {
    child: null,
    stdout: '',
    stderr: '',
    exited: false,
    exitCode: null,
    signal: null,
    spawnError: null,
    pid: null,
  };
  try {
    state.child = spawn(NODE, [scriptPath, ...args], {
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
  state.pid = state.child.pid || null;
  state.child.stdout.on('data', (chunk) => {
    if (state.stdout.length < 256 * 1024) state.stdout += chunk;
  });
  state.child.stderr.on('data', (chunk) => {
    if (state.stderr.length < 256 * 1024) state.stderr += chunk;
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

async function waitDaemonReady(state, home, port, timeoutMs) {
  const deadline = Date.now() + timeoutMs;
  let lastReason = 'daemon.json not found';
  while (Date.now() < deadline) {
    if (state.spawnError) return { ok: false, reason: `spawn failed: ${state.spawnError}` };
    if (state.exited) return { ok: false, reason: `daemon exited before ready (exit=${state.exitCode})` };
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
            return { ok: true, info, health };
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
// Case definitions
// ---------------------------------------------------------------------------

function buildCases() {
  return [
    {
      id: 'help-flag',
      desc: '--help output',
      args: ['--help'],
      comparator: 'text',
      category: 'help',
    },
    {
      id: 'help-command',
      desc: 'help command output',
      args: ['help'],
      comparator: 'text',
      category: 'help',
    },
    {
      id: 'help-topic',
      desc: 'help status (method help)',
      args: ['help', 'status'],
      comparator: 'text',
      category: 'help',
    },
    {
      id: 'version',
      desc: 'version command (own version allowed to differ)',
      args: ['version'],
      comparator: 'version',
      category: 'version',
    },
    {
      id: 'version-flag',
      desc: '--version (own version allowed to differ)',
      args: ['--version'],
      comparator: 'version',
      category: 'version',
    },
    {
      id: 'version-json',
      desc: 'version --json (own version value allowed to differ)',
      args: ['version', '--json'],
      comparator: 'json+exit',
      category: 'version',
      ignoreResultVersion: true,
    },
    {
      id: 'schema-json',
      desc: 'schema --json (local protocol dump)',
      args: ['schema', '--json'],
      comparator: 'json+exit',
      category: 'local',
    },
    {
      id: 'logs-json',
      desc: 'logs --json (default tail behavior)',
      args: ['logs', '--json'],
      comparator: 'json+exit',
      category: 'local',
    },
    {
      id: 'logs-tail-json',
      desc: 'logs --tail 5 --json',
      args: ['logs', '--tail', '5', '--json'],
      comparator: 'json+exit',
      category: 'local',
    },
    {
      id: 'logs-tail-text',
      desc: 'logs --tail 5',
      args: ['logs', '--tail', '5'],
      comparator: 'text',
      category: 'local',
    },
    {
      id: 'logs-text',
      desc: 'logs (default text behavior)',
      args: ['logs'],
      comparator: 'text',
      category: 'local',
    },
    {
      id: 'status-json',
      desc: 'status --json (live isolated daemon)',
      args: ['status', '--json'],
      comparator: 'json+exit',
      category: 'daemon-read',
    },
    {
      id: 'status-text',
      desc: 'status (live isolated daemon)',
      args: ['status'],
      comparator: 'text',
      category: 'daemon-read',
    },
    {
      id: 'browsers-json',
      desc: 'browsers --json',
      args: ['browsers', '--json'],
      comparator: 'json+exit',
      category: 'daemon-read',
    },
    {
      id: 'session-list-json',
      desc: 'session list --json',
      args: ['session', 'list', '--json'],
      comparator: 'json+exit',
      category: 'daemon-read',
    },
    {
      id: 'session-list-text',
      desc: 'session list',
      args: ['session', 'list'],
      comparator: 'text',
      category: 'daemon-read',
    },
    {
      id: 'recipe-list-json',
      desc: 'recipe list --json',
      args: ['recipe', 'list', '--json'],
      comparator: 'json+exit',
      category: 'local',
    },
    {
      id: 'recipe-list-text',
      desc: 'recipe list',
      args: ['recipe', 'list'],
      comparator: 'text',
      category: 'local',
    },
    {
      id: 'settings-json',
      desc: 'settings --json (read; no browser attached)',
      args: ['settings', '--json'],
      comparator: 'json+exit',
      category: 'daemon-read',
    },
    {
      id: 'doctor-json',
      desc: 'doctor --json (live isolated daemon)',
      args: ['doctor', '--json'],
      comparator: 'json+exit',
      category: 'local',
    },
    {
      id: 'doctor-text',
      desc: 'doctor (live isolated daemon)',
      args: ['doctor'],
      comparator: 'text',
      category: 'local',
    },
    {
      id: 'daemon-status-json',
      desc: 'daemon status --json (role dispatch probe)',
      args: ['daemon', 'status', '--json'],
      comparator: 'json+exit',
      category: 'daemon-role',
    },
    {
      id: 'audit-list-json',
      desc: 'audit list --json (stateful: sees audit rows produced by earlier cases)',
      args: ['audit', 'list', '--json'],
      comparator: 'json+exit',
      category: 'local',
    },
    {
      id: 'audit-list-text',
      desc: 'audit list (stateful)',
      args: ['audit', 'list'],
      comparator: 'text',
      category: 'local',
    },
  ];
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
  const selfCheck = argv.includes('--self-check');
  const noAllowlist = argv.includes('--no-allowlist');
  const only = listArg('--only');
  const limit = intArg('--limit', null);
  const timeoutMs = intArg('--timeout', DEFAULT_TIMEOUT_MS);
  if (Number.isNaN(limit)) return skipRun('--limit must be a positive integer', 2);
  if (Number.isNaN(timeoutMs)) return skipRun('--timeout must be a positive integer', 2);

  const nodeCli = resolveFromRoot(argValue('--node-cli') || 'cli/bridge.mjs');
  const nodeDaemon = resolveFromRoot(argValue('--node-daemon') || 'daemon/server.mjs');
  const rustBin = resolveFromRoot(
    argValue('--rust-bin') ||
      process.env.RUST_BRIDGE_BIN ||
      path.join('rust', 'target', 'release', process.platform === 'win32' ? 'bridge.exe' : 'bridge'),
  );
  const allowlistPath = resolveFromRoot(argValue('--allowlist') || DEFAULT_ALLOWLIST);
  const outPath = resolveFromRoot(argValue('--out') || '.tmp/parity/replay-cli.json');

  if (!fs.existsSync(nodeCli)) return skipRun(`missing Node CLI: ${rel(nodeCli)}`, 2);
  if (!fs.existsSync(nodeDaemon)) return skipRun(`missing Node daemon: ${rel(nodeDaemon)}`, 2);
  if (!selfCheck && !fs.existsSync(rustBin)) {
    return skipRun(
      `missing Rust CLI binary: ${rel(rustBin)} (build it or set RUST_BRIDGE_BIN / --rust-bin)`,
      2,
    );
  }

  let allowlist = { entries: [], disabled: false, missing: false, error: null };
  if (noAllowlist) {
    allowlist.disabled = true;
  } else if (fs.existsSync(allowlistPath)) {
    try {
      const raw = JSON.parse(fs.readFileSync(allowlistPath, 'utf8'));
      allowlist.entries = Array.isArray(raw.entries) ? raw.entries : [];
      allowlist.schema = raw.schema || null;
    } catch (error) {
      allowlist.error = String((error && error.message) || error);
    }
  } else {
    allowlist.missing = true;
  }

  let cases = buildCases();
  const matchesOnly = (id) => only.length === 0 || only.some((token) => id === token || id.startsWith(token + '-') || id.startsWith(token + '.'));
  cases = cases.filter((item) => matchesOnly(item.id));
  if (limit !== null) cases = cases.slice(0, limit);
  if (!cases.length) return skipRun('no replay case matches --only', 2);

  fs.mkdirSync(path.join(ROOT, '.tmp'), { recursive: true });
  const tmpRoot = fs.mkdtempSync(path.join(ROOT, '.tmp', 'parity', 'replay-'));
  const home = path.join(tmpRoot, 'home');
  const rustRoleHome = path.join(tmpRoot, 'rust-home');
  const dshHome = path.join(tmpRoot, 'dsh-home');
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(rustRoleHome, { recursive: true });

  const guardHome = (target) => {
    const resolved = path.resolve(target);
    const allowed = path.resolve(ROOT, '.tmp', 'parity') + path.sep;
    if (!resolved.toLowerCase().startsWith(allowed.toLowerCase())) {
      throw new Error(`temporary home is not under .tmp/parity: ${resolved}`);
    }
    if (resolved.toLowerCase() === path.resolve(os.homedir(), '.browser-bridge').toLowerCase()) {
      throw new Error('temporary home must not be the user state directory');
    }
  };
  guardHome(home);
  guardHome(rustRoleHome);

  const cleanEnv = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (/^BB_/i.test(key)) continue;
    cleanEnv[key] = value;
  }
  const baseEnv = {
    ...cleanEnv,
    BB_HOME: home,
    BB_AUTO_START: '0',
    BB_NO_PROBE: '1',
    DSH_HOME: dshHome,
  };
  const nodePort = await freeSafePort();
  const nodeEnv = { ...baseEnv, BB_PORT: String(nodePort) };
  const rustEnv = { ...baseEnv, BB_PORT: String(nodePort), BB_HOME_RS: rustRoleHome };
  const daemonEnv = {
    ...cleanEnv,
    BB_HOME: home,
    BB_NO_PROBE: '1',
    BB_AUTO_START: '0',
    BB_DAEMON_IDLE: 'never',
  };

  const stringNormalizer = makeNormalizer(home, rustRoleHome, tmpRoot);
  const normCtx = { normalizeString: stringNormalizer };
  const normText = (text) => stringNormalizer(redactText(text), 'text');

  const startedAt = new Date().toISOString();
  const reportCases = [];
  const usedAllowIndexes = new Set();
  let staleAllowlist = [];
  let daemonInfo = null;
  const nodeState = spawnDaemon(
    nodeDaemon,
    ['--foreground', '--port', String(nodePort)],
    daemonEnv,
  );
  const activeDaemon = nodeState;
  let report = null;
  let cleanupInfo = null;
  let fatalError = null;

  const cleanup = async () => {
    if (activeDaemon && activeDaemon.child) {
      if (!activeDaemon.exited) killTree(activeDaemon.child);
      const deadline = Date.now() + 5000;
      while (Date.now() < deadline && !activeDaemon.exited) await sleep(100);
      try {
        activeDaemon.child.kill('SIGKILL');
      } catch {
        /* already gone */
      }
      if (activeDaemon.pid) {
        try {
          spawnSync('taskkill', ['/PID', String(activeDaemon.pid), '/T', '/F'], { stdio: 'ignore', timeout: 5000, windowsHide: true });
        } catch {
          /* already gone */
        }
      }
    }
    await sleep(200);
    let logPath = null;
    if (!noOut) {
      try {
        logPath = path.join(path.dirname(outPath), `${path.basename(outPath, '.json')}.daemon.log`);
        fs.mkdirSync(path.dirname(logPath), { recursive: true });
        const text = redactText([activeDaemon.stdout, activeDaemon.stderr].filter(Boolean).join(''));
        fs.writeFileSync(logPath, text + (text.endsWith('\n') || !text ? '' : '\n'), 'utf8');
      } catch {
        logPath = null;
      }
    }
    let tmpRemoved = false;
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true, maxRetries: 5, retryDelay: 150 });
      tmpRemoved = !fs.existsSync(tmpRoot);
    } catch {
      tmpRemoved = false;
    }
    cleanupInfo = {
      daemonExited: activeDaemon ? activeDaemon.exited : null,
      daemonPidAlive: activeDaemon && activeDaemon.pid ? isPidAlive(activeDaemon.pid) : null,
      tmpRemoved,
      daemonLog: logPath ? rel(logPath) : null,
    };
    return cleanupInfo;
  };

  try {
    const ready = await waitDaemonReady(nodeState, home, nodePort, DEFAULT_STARTUP_TIMEOUT_MS);
    if (!ready.ok) {
      await cleanup();
      return finishRun({
        report: {
          schema: SCHEMA,
          generatedAt: startedAt,
          finishedAt: new Date().toISOString(),
          mode: selfCheck ? 'self-check' : 'node-vs-rust',
          verdict: 'SETUP-ERROR',
          reason: normText(ready.reason || 'daemon not ready'),
          daemon: {
            started: false,
            requestedPort: nodePort,
            logTail: [nodeState.stdout, nodeState.stderr].filter(Boolean).join('\n').split(/\r?\n/).filter(Boolean).slice(-10).map((line) => normText(line)),
          },
          harness: harnessMeta(),
          isolation: isolationMeta(),
          allowlist: allowlistMeta(),
          summary: { total: 0, match: 0, matchWithAllowlist: 0, diff: 0, cleanup: cleanupInfo },
          cases: [],
          cleanup: cleanupInfo,
        },
        exitCode: 2,
        human: null,
      });
    }

    const info = ready.info;
    const health = ready.health;
    const daemonToken = info.token;
    daemonInfo = {
      started: true,
      pid: info.pid,
      requestedPort: nodePort,
      port: info.port,
      version: health.version || info.version || null,
      protocol: health.protocol || null,
      service: health.service || null,
      daemonJsonKeys: Object.keys(info).sort(),
      daemonJsonProtocol: {
        protocol: info.protocol === undefined ? null : info.protocol,
        protocolVersion: info.protocolVersion === undefined ? null : info.protocolVersion,
      },
      token: { present: true, redacted: true, length: String(daemonToken).length },
      home: '<BB_HOME>',
      logTail: [],
    };

    const runSide = async (which, c) => {
      if (which === 'node') return runCommand(NODE, [nodeCli, ...c.args], nodeEnv, timeoutMs);
      if (selfCheck) return runCommand(NODE, [nodeCli, ...c.args], nodeEnv, timeoutMs);
      return runCommand(rustBin, c.args, rustEnv, timeoutMs);
    };

    for (const c of cases) {
      const nodeRes = await runSide('node', c);
      const rustRes = await runSide('rust', c);
      const entry = {
        id: c.id,
        desc: c.desc,
        args: c.args,
        category: c.category,
        comparator: c.comparator,
        node: {
          exit: nodeRes.exit,
          signal: nodeRes.signal,
          ms: nodeRes.ms,
          stdoutBytes: nodeRes.stdout.length,
          stderrBytes: nodeRes.stderr.length,
          timedOut: nodeRes.timedOut,
          ...(nodeRes.spawnError ? { spawnError: normText(nodeRes.spawnError) } : {}),
        },
        rust: {
          exit: rustRes.exit,
          signal: rustRes.signal,
          ms: rustRes.ms,
          stdoutBytes: rustRes.stdout.length,
          stderrBytes: rustRes.stderr.length,
          timedOut: rustRes.timedOut,
          ...(rustRes.spawnError ? { spawnError: normText(rustRes.spawnError) } : {}),
        },
        diffs: [],
        verdict: 'diff',
        note: null,
      };

      const nodeStderr = normText(nodeRes.stderr);
      const rustStderr = normText(rustRes.stderr);
      const addStderrDiff = () => {
        if (nodeStderr.trim() === rustStderr.trim()) return;
        if (nodeStderr.trim() && rustStderr.trim()) {
          entry.diffs.push(...diffLineSets(nodeStderr, rustStderr, '/stderr/line'));
        } else {
          entry.diffs.push({
            pointer: '/stderr',
            kind: 'value',
            node: nodeStderr.trim() ? truncate(nodeStderr, 220) : '<empty>',
            rust: rustStderr.trim() ? truncate(rustStderr, 220) : '<empty>',
          });
        }
      };

      if (c.comparator === 'version') {
        const nodeVs = (String(nodeRes.stdout).match(/\d+\.\d+\.\d+/) || [null])[0];
        const rustVs = (String(rustRes.stdout).match(/\d+\.\d+\.\d+/) || [null])[0];
        entry.note = `node=${truncate(nodeRes.stdout, 80)} rust=${truncate(rustRes.stdout, 80)} (own version allowed to differ; both must be semver)`;
        if (!nodeVs) entry.diffs.push({ pointer: '/stdout', kind: 'not-semver', node: truncate(nodeRes.stdout, 160), rust: 'expected-semver' });
        if (!rustVs) entry.diffs.push({ pointer: '/stdout', kind: 'not-semver', node: 'expected-semver', rust: truncate(rustRes.stdout, 160) });
        if (nodeRes.exit !== rustRes.exit) entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.exit, rust: rustRes.exit });
        addStderrDiff();
        entry.node.version = nodeVs;
        entry.rust.version = rustVs;
      } else if (c.comparator === 'json+exit') {
        const nodeJson = firstJson(nodeRes.stdout) ?? firstJson(nodeRes.stderr);
        const rustJson = firstJson(rustRes.stdout) ?? firstJson(rustRes.stderr);
        if (nodeJson === null || rustJson === null) {
          entry.diffs.push({
            pointer: '/',
            kind: 'not-json',
            node: nodeJson === null ? truncate(normText(nodeRes.stdout || nodeRes.stderr), 220) : 'json-ok',
            rust: rustJson === null ? truncate(normText(rustRes.stdout || rustRes.stderr), 220) : 'json-ok',
          });
        } else {
          const nJson = normalize(nodeJson, normCtx, '', 'json');
          const rJson = normalize(rustJson, normCtx, '', 'json');
          if (c.ignoreResultVersion) {
            for (const obj of [nJson, rJson]) {
              if (obj && obj.result && typeof obj.result === 'object' && Object.prototype.hasOwnProperty.call(obj.result, 'version')) {
                obj.result.version = '<version>';
              }
            }
          }
          entry.diffs.push(...diffValues(nJson, rJson));
          entry.node.normalizedStdoutSha256 = sha256(JSON.stringify(nJson));
          entry.rust.normalizedStdoutSha256 = sha256(JSON.stringify(rJson));
        }
        if (nodeRes.exit !== rustRes.exit) entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.exit, rust: rustRes.exit });
        addStderrDiff();
      } else {
        const nodeText = normText(nodeRes.stdout.trim());
        const rustText = normText(rustRes.stdout.trim());
        if (nodeText !== rustText) entry.diffs.push(...diffLineSets(nodeText, rustText, '/line'));
        if (nodeRes.exit !== rustRes.exit) entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.exit, rust: rustRes.exit });
        addStderrDiff();
        entry.node.normalizedStdoutSha256 = sha256(nodeText);
        entry.rust.normalizedStdoutSha256 = sha256(rustText);
      }
      entry.node.normalizedStderrSha256 = sha256(nodeStderr);
      entry.rust.normalizedStderrSha256 = sha256(rustStderr);
      if (entry.diffs.length >= MAX_DIFFS) entry.diffsCapped = true;
      if (entry.diffs.some((diff) => String(diff.pointer).startsWith('/line/') || String(diff.pointer).startsWith('/stderr/line/'))) {
        const lineCount = entry.diffs.filter((diff) => String(diff.pointer).includes('/line/')).length;
        if (lineCount >= MAX_LINE_DIFFS) entry.lineDiffsCapped = true;
      }

      const allowed = [];
      const blocking = [];
      for (const diff of entry.diffs) {
        const idx = allowlist.entries.findIndex((item, index) => !usedAllowIndexes.has(index) && item.case === c.id && item.pointer === diff.pointer);
        if (idx >= 0) {
          usedAllowIndexes.add(idx);
          allowed.push({ ...diff, allowReason: allowlist.entries[idx].reason || '', allowStatus: allowlist.entries[idx].status || 'accepted' });
        } else {
          blocking.push(diff);
        }
      }
      entry.diffs = blocking;
      if (allowed.length) entry.allowedDiffs = allowed;
      if (blocking.length === 0 && allowed.length === 0) entry.verdict = 'match';
      else if (blocking.length === 0) entry.verdict = 'match-with-allowlist';
      else entry.verdict = 'diff';
      reportCases.push(entry);
    }

    staleAllowlist = allowlist.entries
      .map((item, index) => ({ item, index }))
      .filter(({ index }) => !usedAllowIndexes.has(index))
      .map(({ item }) => ({ case: item.case, pointer: item.pointer, reason: item.reason || '' }));
  } catch (error) {
    fatalError = String((error && error.stack) || error);
  } finally {
    await cleanup();
  }

  if (fatalError) {
    return finishRun({
      report: {
        schema: SCHEMA,
        generatedAt: startedAt,
        finishedAt: new Date().toISOString(),
        mode: selfCheck ? 'self-check' : 'node-vs-rust',
        verdict: 'ERROR',
        reason: redactText(fatalError).slice(0, 600),
        harness: harnessMeta(),
        isolation: isolationMeta(),
        allowlist: allowlistMeta(),
        summary: { total: 0, match: 0, matchWithAllowlist: 0, diff: 0, cleanup: cleanupInfo },
        cases: [],
        cleanup: cleanupInfo,
      },
      exitCode: 1,
      human: null,
    });
  }

  const counts = {};
  for (const entry of reportCases) counts[entry.verdict] = (counts[entry.verdict] || 0) + 1;
  const total = reportCases.length;
  const diffCount = counts.diff || 0;
  const allowCount = counts['match-with-allowlist'] || 0;
  const matchCount = counts.match || 0;
  const cleanupOk = Boolean(cleanupInfo && cleanupInfo.tmpRemoved && cleanupInfo.daemonPidAlive === false);
  const verdict = diffCount > 0 ? 'DIFF' : 'MATCH';
  const exitCode = diffCount > 0 || !cleanupOk ? 1 : 0;

  report = {
    schema: SCHEMA,
    generatedAt: startedAt,
    finishedAt: new Date().toISOString(),
    mode: selfCheck ? 'self-check(node-vs-node)' : 'node-vs-rust',
    verdict,
    harness: harnessMeta(),
    daemon: daemonInfo || null,
    isolation: isolationMeta(),
    allowlist: allowlistMeta(),
    summary: {
      total,
      match: matchCount,
      matchWithAllowlist: allowCount,
      diff: diffCount,
      skipped: 0,
      cleanup: cleanupInfo,
      cleanupOk,
      verdict,
    },
    cases: reportCases,
    cleanup: cleanupInfo,
    reportPath: null,
  };
  report.allowlist.used = usedAllowlistCount();
  report.allowlist.stale = staleAllowlist;
  report.allowlist.staleCount = staleAllowlist.length;

  if (!noOut) {
    try {
      fs.mkdirSync(path.dirname(outPath), { recursive: true });
      fs.writeFileSync(outPath, JSON.stringify(report, null, 2) + '\n', 'utf8');
      report.reportPath = rel(outPath);
    } catch (error) {
      report.reportWriteError = String((error && error.message) || error);
    }
  }

  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else writeHuman(report);
  process.exitCode = exitCode;
  return undefined;

  function harnessMeta() {
    return {
      node: process.version,
      platform: process.platform,
      arch: process.arch,
      nodeCli: rel(nodeCli),
      rustBin: selfCheck ? { path: rel(nodeCli), mode: 'self-check' } : { ...fileMeta(rustBin), mode: 'rust' },
      daemonScript: rel(nodeDaemon),
      workdir: '<repo>',
    };
  }

  function isolationMeta() {
    return {
      bbHome: '<BB_HOME>',
      rustRoleHome: '<BB_HOME_RS>',
      bbPort: nodePort,
      env: {
        shared: ['BB_HOME=<BB_HOME>', `BB_PORT=${nodePort}`, 'BB_AUTO_START=0', 'BB_NO_PROBE=1', 'DSH_HOME=<tmp>/dsh-home'],
        rustExtra: ['BB_HOME_RS=<BB_HOME_RS>'],
      },
      inheritedBBEnvRemoved: true,
      userDaemonTouched: false,
      reservedPortRangeUsed: false,
      cleanup: cleanupInfo,
    };
  }

  function allowlistMeta() {
    return {
      path: rel(allowlistPath),
      disabled: allowlist.disabled,
      missing: allowlist.missing,
      error: allowlist.error,
      entries: allowlist.entries.length,
      used: usedAllowlistCount(),
      stale: staleAllowlist,
    };
  }

  function usedAllowlistCount() {
    return usedAllowIndexes.size;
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
    else if (finalReport.verdict === 'SETUP-ERROR' || finalReport.verdict === 'ERROR') {
      process.stderr.write(`[replay-cli] ${finalReport.verdict}: ${finalReport.reason || 'setup failed'}\n`);
      process.stdout.write(JSON.stringify(finalReport, null, 2) + '\n');
    }
    process.exitCode = result.exitCode;
    return undefined;
  }
}

function writeHuman(report) {
  const lines = [];
  const s = report.summary;
  lines.push(`CLI safe-command replay: Node vs Rust (${report.mode})`);
  lines.push(`node CLI : ${report.harness.nodeCli}`);
  lines.push(`rust CLI : ${report.harness.rustBin.path}${report.harness.rustBin.sha256 ? ` (sha256 ${report.harness.rustBin.sha256.slice(0, 12)}...)` : ''}`);
  lines.push(`daemon   : ${report.daemon && report.daemon.started ? `pid ${report.daemon.pid} port ${report.daemon.port} v${report.daemon.version} protocol ${report.daemon.protocol}` : 'NOT READY'}; home <BB_HOME>`);
  lines.push(`cases    : ${s.total}; match ${s.match}; match-with-allowlist ${s.matchWithAllowlist}; diff ${s.diff}`);
  lines.push('');
  for (const entry of report.cases) {
    const icon = entry.verdict === 'match' ? 'PASS' : entry.verdict === 'match-with-allowlist' ? 'PASS*' : 'DIFF';
    lines.push(`${icon.padEnd(5)} ${entry.id.padEnd(20)} exit ${String(entry.node.exit).padStart(2)}/${String(entry.rust.exit).padStart(2)}  diffs ${String(entry.diffs.length).padStart(3)}  ${entry.desc}`);
  }
  const diffs = report.cases.filter((entry) => entry.diffs.length);
  if (diffs.length) {
    lines.push('');
    lines.push('difference details:');
    for (const entry of diffs) {
      lines.push(`  [${entry.id}] ${entry.diffs.length} blocking difference(s)`);
      for (const diff of entry.diffs.slice(0, 10)) {
        lines.push(`    ${diff.pointer} (${diff.kind}) node=${diff.node === undefined ? '-' : diff.node} rust=${diff.rust === undefined ? '-' : diff.rust}`);
      }
      if (entry.diffs.length > 10) lines.push(`    ... ${entry.diffs.length - 10} more in JSON`);
    }
  }
  const allowed = report.cases.filter((entry) => entry.allowedDiffs && entry.allowedDiffs.length);
  if (allowed.length) {
    lines.push('');
    lines.push('allowlisted differences:');
    for (const entry of allowed) {
      for (const diff of entry.allowedDiffs) {
        lines.push(`  - ${entry.id} ${diff.pointer} (${diff.kind}) [${diff.allowStatus}] ${diff.allowReason}`);
      }
    }
  }
  lines.push('');
  lines.push(`allowlist: ${report.allowlist.path} (entries ${report.allowlist.entries}, used ${report.allowlist.used}, stale ${report.allowlist.staleCount}${report.allowlist.disabled ? ', disabled' : ''}${report.allowlist.missing ? ', missing' : ''})`);
  if (report.allowlist.error) lines.push(`allowlist error: ${report.allowlist.error}`);
  if (report.allowlist.staleCount) {
    for (const item of report.allowlist.stale) lines.push(`  stale: ${item.case} ${item.pointer}`);
  }
  lines.push(`cleanup  : tmpRemoved=${report.cleanup.tmpRemoved}; daemonPidAlive=${report.cleanup.daemonPidAlive}; daemonLog=${report.cleanup.daemonLog || '(not written)'}`);
  lines.push(`verdict  : ${report.verdict}`);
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
  else process.stderr.write(`[replay-cli] ${message}\n`);
  process.exitCode = code;
  return undefined;
}

main().catch((error) => {
  process.stderr.write(`[replay-cli] fatal: ${redactText(error && error.stack ? error.stack : error)}\n`);
  killAll();
  process.exitCode = 1;
});
