// tools/migration/diff-daemon.mjs —— Node daemon vs Rust daemon 影子差分（Phase 3 / G3 主证据）。
//
// 思路与 CLI/MCP 的差分一致，但对象换成**对端进程**：
//   1. 各起一个隔离 daemon（Node 用临时 BB_HOME，Rust 用临时 BB_HOME_RS），各自随机端口；
//   2. 把**同一串请求**按相同顺序打给两边；
//   3. 归一化 pid/port/token/时间戳/路径后逐 JSON pointer 比对；
//   4. 顺带比对审计 JSONL 的事件序列；
//   5. 未声明的差异 → 失败；差异必须进 diff-daemon-allowlist.json。
//
// 目前 Rust daemon 只实现最小面（/health、/rpc status、session.list、daemon.stop），
// 所以本脚本会**如实报出缺失**，不把"没实现"糊成"一致"。
//
// 用法：
//   node tools/migration/diff-daemon.mjs              # Node vs Rust
//   node tools/migration/diff-daemon.mjs --self-check # Node vs Node（验证工具自身）
//   node tools/migration/diff-daemon.mjs --json       # 写 reports/phase3/diff-daemon.json
//
// 退出码：0 无未声明差异；1 有；2 Rust 二进制缺失或任一侧起不来（SKIP）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_DAEMON = path.join(ROOT, 'daemon', 'server.mjs');
const RUST_DAEMON = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase3', 'diff-daemon.json');
const ALLOWLIST_PATH = path.join(ROOT, 'tools', 'migration', 'diff-daemon-allowlist.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const selfCheck = argv.includes('--self-check');
const injectDiff = argv.includes('--inject-diff');
const only = (argv.find((a) => a.startsWith('--only=')) || '').slice('--only='.length) || null;

function log(m) {
  if (!asJson) process.stderr.write(`[diff-daemon] ${m}\n`);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

/** 最小 HTTP 客户端：返回 {status, json|null, text}。刻意不用第三方库。 */
function httpCall({ port, method, path: urlPath, token, body }) {
  return new Promise((resolve) => {
    const payload = body === undefined ? null : JSON.stringify(body);
    const headers = {};
    if (payload !== null) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(payload);
    }
    if (token) headers['x-bridge-token'] = token;
    const req = http.request({ host: '127.0.0.1', port, method, path: urlPath, headers, timeout: 20000 }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let parsed = null;
        try {
          parsed = JSON.parse(text);
        } catch {
          parsed = null;
        }
        resolve({ status: res.statusCode, json: parsed, text });
      });
    });
    req.on('error', (err) => resolve({ status: 0, json: null, text: String(err.message || err) }));
    req.on('timeout', () => {
      req.destroy();
      resolve({ status: 0, json: null, text: 'timeout' });
    });
    if (payload !== null) req.write(payload);
    req.end();
  });
}

async function startDaemon(kind, home, port) {
  const isNode = kind === 'node';
  const child = isNode
    ? spawn(NODE, [NODE_DAEMON, '--foreground', '--port', String(port)], {
        cwd: ROOT,
        env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_DAEMON_TRACE: '0' },
        stdio: ['ignore', 'pipe', 'pipe'],
      })
    : spawn(RUST_DAEMON, ['--port', String(port)], {
        cwd: ROOT,
        env: { ...process.env, BB_HOME_RS: home, BB_DAEMON_TRACE: '0' },
        stdio: ['ignore', 'pipe', 'pipe'],
      });
  let stderr = '';
  child.stderr.on('data', (d) => {
    stderr += d;
  });
  child.stdout.on('data', () => {});

  const deadline = Date.now() + 30000;
  let healthy = false;
  while (Date.now() < deadline) {
    const res = await httpCall({ port, method: 'GET', path: '/health' });
    if (res.status === 200) {
      healthy = true;
      break;
    }
    if (child.exitCode !== null) break;
    await sleep(150);
  }
  let token = null;
  const infoPath = path.join(home, 'daemon.json');
  if (fs.existsSync(infoPath)) {
    try {
      token = JSON.parse(fs.readFileSync(infoPath, 'utf8')).token || null;
    } catch {
      token = null;
    }
  }
  return { kind, home, port, child, healthy, token, stderrTail: stderr.split(/\r?\n/).filter(Boolean).slice(-6) };
}

async function stopDaemon(d) {
  const attempts = [];
  if (d.token) {
    const res = await httpCall({ port: d.port, method: 'POST', path: '/rpc', token: d.token, body: { method: 'daemon.stop', params: {} } });
    attempts.push({ via: 'rpc daemon.stop', status: res.status });
  }
  const deadline = Date.now() + 8000;
  while (d.child.exitCode === null && Date.now() < deadline) await sleep(100);
  if (d.child.exitCode === null) {
    try {
      d.child.kill();
    } catch {
      /* ignore */
    }
    attempts.push({ via: 'kill', status: 'sent' });
  }
  return { attempts, exitCode: d.child.exitCode };
}

// ---------------------------------------------------------------------------
// 归一化
// ---------------------------------------------------------------------------
const VOLATILE_KEY = /^(?:[^/]*\/)?(pid|port|token|uptimeMs|startedAt|timestamp|elapsedMs|durationMs|tookMs|waitedMs|at|instanceId|sessionId|tabId|windowId)$/i;

function normalize(value, keyHint = '', home = '', extraVolatile = null) {
  if (value === null || typeof value !== 'object') {
    if (typeof value === 'string') {
      let out = value;
      if (home) out = out.split(home).join('<BB_HOME>');
      out = out.split(ROOT).join('<repo>').replace(/\\\\/g, '/').split(path.sep).join('/');
      out = out.replace(/127\.0\.0\.1:\d+/g, '127.0.0.1:<port>');
      out = out.replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z?/g, '<timestamp>');
      return out;
    }
    return value;
  }
  if (Array.isArray(value)) return value.map((v) => normalize(v, keyHint, home, extraVolatile));
  const out = {};
  for (const k of Object.keys(value)) {
    if (VOLATILE_KEY.test(k) || (extraVolatile && extraVolatile.test(k))) {
      out[k] = `<${k}>`;
      continue;
    }
    out[k] = normalize(value[k], k, home, extraVolatile);
  }
  return out;
}

function diffValues(a, b, pointer = '', out = []) {
  const ta = a === null ? 'null' : Array.isArray(a) ? 'array' : typeof a;
  const tb = b === null ? 'null' : Array.isArray(b) ? 'array' : typeof b;
  if (ta !== tb) {
    out.push({ pointer: pointer || '/', kind: 'type', node: ta, rust: tb });
    return out;
  }
  if (ta === 'object') {
    for (const k of Object.keys(a)) {
      if (!(k in b)) out.push({ pointer: `${pointer}/${k}`, kind: 'missing-in-rust', node: String(JSON.stringify(a[k])).slice(0, 160) });
      else diffValues(a[k], b[k], `${pointer}/${k}`, out);
    }
    for (const k of Object.keys(b)) {
      if (!(k in a)) out.push({ pointer: `${pointer}/${k}`, kind: 'extra-in-rust', rust: String(JSON.stringify(b[k])).slice(0, 160) });
    }
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    for (let i = 0; i < Math.min(a.length, b.length); i += 1) diffValues(a[i], b[i], `${pointer}/${i}`, out);
    return out;
  }
  if (a !== b) out.push({ pointer: pointer || '/', kind: 'value', node: String(JSON.stringify(a)).slice(0, 160), rust: String(JSON.stringify(b)).slice(0, 160) });
  return out;
}

function readAudit(home) {
  const dir = path.join(home, 'audit');
  if (!fs.existsSync(dir)) return [];
  const files = fs.readdirSync(dir).filter((f) => f.endsWith('.jsonl')).sort();
  const events = [];
  for (const f of files) {
    for (const line of fs.readFileSync(path.join(dir, f), 'utf8').split(/\r?\n/)) {
      const t = line.trim();
      if (!t) continue;
      try {
        events.push(JSON.parse(t));
      } catch {
        events.push({ unparsable: t.slice(0, 120) });
      }
    }
  }
  return events;
}

// ---------------------------------------------------------------------------
// 用例（按顺序发给两边）
// ---------------------------------------------------------------------------
const CASES = [
  { id: 'health', kind: 'http', method: 'GET', path: '/health' },
  { id: 'status', kind: 'rpc', body: { method: 'status', params: {} } },
  { id: 'session-list', kind: 'rpc', body: { method: 'session.list', params: {} } },
  { id: 'unknown-method', kind: 'rpc', body: { method: 'no.such.method', params: {} } },
  { id: 'no-token', kind: 'rpc-no-token', body: { method: 'status', params: {} } },
].filter((c) => !only || c.id === only);

async function runCase(d, c) {
  if (c.kind === 'http') return httpCall({ port: d.port, method: c.method, path: c.path });
  if (c.kind === 'rpc') return httpCall({ port: d.port, method: 'POST', path: '/rpc', token: d.token, body: c.body });
  return httpCall({ port: d.port, method: 'POST', path: '/rpc', body: c.body });
}

async function main() {
  const report = {
    schema: 'bridge.diff-daemon/1',
    generatedAt: new Date().toISOString(),
    mode: selfCheck ? 'self-check(node-vs-node)' : 'node-vs-rust',
    rustBinary: { path: path.relative(ROOT, RUST_DAEMON), exists: fs.existsSync(RUST_DAEMON) },
    daemons: null,
    cases: [],
    audit: null,
    summary: null,
  };

  if (!selfCheck && !fs.existsSync(RUST_DAEMON)) {
    report.summary = { verdict: 'SKIP', reason: `Rust daemon 二进制不存在：${path.relative(ROOT, RUST_DAEMON)}` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  // 注意：必须落在**仓库内**。本机沙箱只允许子进程写工作区，写到 %TEMP% 会被拒（os error 5）——
  // Node daemon 恰好没触发该限制，Rust daemon 一写就暴露；属环境约束，不是 daemon 缺陷。
  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const tmpRoot = fs.mkdtempSync(path.join(tmpBase, 'daemon-diff-'));
  const nodeHome = path.join(tmpRoot, 'node-home');
  const rustHome = path.join(tmpRoot, 'rust-home');
  fs.mkdirSync(nodeHome, { recursive: true });
  fs.mkdirSync(rustHome, { recursive: true });
  const nodePort = await freePort();
  const rustPort = await freePort();

  let nodeD = null;
  let rustD = null;
  try {
    nodeD = await startDaemon('node', nodeHome, nodePort);
    rustD = selfCheck ? await startDaemon('node', rustHome, rustPort) : await startDaemon('rust', rustHome, rustPort);
    report.daemons = {
      node: { port: nodePort, healthy: nodeD.healthy, tokenPresent: Boolean(nodeD.token) },
      rust: { port: rustPort, healthy: rustD.healthy, tokenPresent: Boolean(rustD.token), stderrTail: rustD.stderrTail },
    };
    if (!nodeD.healthy || !rustD.healthy) {
      report.summary = { verdict: 'SKIP', reason: `daemon 未就绪（node=${nodeD.healthy} rust=${rustD.healthy}）` };
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }

    for (const c of CASES) {
      const nodeRes = await runCase(nodeD, c);
      const rustRes = await runCase(rustD, c);
      const entry = {
        id: c.id,
        node: { status: nodeRes.status, bytes: nodeRes.text.length },
        rust: { status: rustRes.status, bytes: rustRes.text.length },
        diffs: [],
        verdict: 'match',
      };
      if (nodeRes.status !== rustRes.status) {
        entry.diffs.push({ pointer: '/httpStatus', kind: 'value', node: nodeRes.status, rust: rustRes.status });
      }
      // 负向测试：故意改坏 Rust 侧响应，必须被抓到（证明比较器没有把差异吃掉）。
      if (injectDiff && c.id === 'status' && rustRes.json && typeof rustRes.json === 'object') {
        rustRes.json = { ...rustRes.json, __injected: 'diff-probe' };
      }
      if (nodeRes.json && rustRes.json) {
        entry.diffs.push(...diffValues(normalize(nodeRes.json, '', nodeD.home), normalize(rustRes.json, '', rustD.home)));
      } else if (nodeRes.json !== rustRes.json) {
        entry.diffs.push({
          pointer: '/body',
          kind: 'not-json',
          node: nodeRes.json ? 'json-ok' : nodeRes.text.slice(0, 160),
          rust: rustRes.json ? 'json-ok' : rustRes.text.slice(0, 160),
        });
      }
      entry.verdict = entry.diffs.length ? 'diff' : 'match';
      report.cases.push(entry);
    }

    // 审计事件序列（若两边都有 audit/）
    const nodeAudit = readAudit(nodeD.home);
    const rustAudit = readAudit(rustD.home);
    if (nodeAudit.length || rustAudit.length) {
      // 审计事件带随机 id 与毫秒时间戳：比对事件**类型/方法/结论**，不比 id/ts。
      // 用 extraVolatile 限定作用域，避免把 RPC 响应里语义化的 id 也一起吃掉。
      const AUDIT_VOLATILE = /^(id|ts|seq|commandId|requestId|operationId)$/i;
      const norm = (events, home) => events.map((e) => normalize(e, '', home, AUDIT_VOLATILE));
      const auditDiffs = diffValues({ count: nodeAudit.length, events: norm(nodeAudit, nodeD.home) }, { count: rustAudit.length, events: norm(rustAudit, rustD.home) });
      report.audit = { nodeCount: nodeAudit.length, rustCount: rustAudit.length, diffs: auditDiffs };
    }
  } finally {
    if (nodeD) {
      const a = await stopDaemon(nodeD);
      report.daemons = { ...(report.daemons || {}), nodeStop: a };
    }
    if (rustD) {
      const b = await stopDaemon(rustD);
      report.daemons = { ...(report.daemons || {}), rustStop: b };
    }
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  // allowlist
  let allowEntries = [];
  const allowInfo = { path: path.relative(ROOT, ALLOWLIST_PATH), entries: 0, stale: [] };
  if (!argv.includes('--no-allowlist') && fs.existsSync(ALLOWLIST_PATH)) {
    try {
      const raw = JSON.parse(fs.readFileSync(ALLOWLIST_PATH, 'utf8'));
      allowEntries = Array.isArray(raw.entries) ? raw.entries : [];
      allowInfo.entries = allowEntries.length;
    } catch (err) {
      allowInfo.error = String((err && err.message) || err);
    }
  }
  const usedAllow = new Set();
  for (const entry of report.cases) {
    const remaining = [];
    const allowed = [];
    for (const d of entry.diffs) {
      const idx = allowEntries.findIndex((e, i) => !usedAllow.has(i) && e.case === entry.id && e.pointer === d.pointer);
      if (idx >= 0) {
        usedAllow.add(idx);
        allowed.push({ ...d, allowStatus: allowEntries[idx].status || 'accepted' });
      } else {
        remaining.push(d);
      }
    }
    entry.diffs = remaining;
    if (allowed.length) entry.allowedDiffs = allowed;
    entry.verdict = entry.diffs.length ? 'diff' : allowed.length ? 'match-with-allowlist' : 'match';
  }
  allowInfo.stale = allowEntries
    .map((e, i) => ({ i, e }))
    .filter(({ i }) => !usedAllow.has(i))
    .map(({ e }) => ({ case: e.case, pointer: e.pointer }));
  report.allowlist = allowInfo;

  // 审计事件也走同一套 allowlist（伪用例名 "audit"）：否则"Rust 还没有审计"会被算成未声明差异。
  if (report.audit && report.audit.diffs.length) {
    const remaining = [];
    const allowed = [];
    for (const d of report.audit.diffs) {
      const idx = allowEntries.findIndex((e, i) => !usedAllow.has(i) && e.case === 'audit' && e.pointer === d.pointer);
      if (idx >= 0) {
        usedAllow.add(idx);
        allowed.push({ ...d, allowStatus: allowEntries[idx].status || 'accepted' });
      } else {
        remaining.push(d);
      }
    }
    report.audit.diffs = remaining;
    if (allowed.length) report.audit.allowedDiffs = allowed;
    // 重算 stale（审计条目可能在上面才被消费）
    report.allowlist.stale = allowEntries
      .map((e, i) => ({ i, e }))
      .filter(({ i }) => !usedAllow.has(i))
      .map(({ e }) => ({ case: e.case, pointer: e.pointer }));
  }

  const diffs = report.cases.filter((c) => c.diffs.length);
  const withAllow = report.cases.filter((c) => (c.allowedDiffs || []).length);
  report.summary = {
    total: report.cases.length,
    match: report.cases.filter((c) => c.verdict === 'match').length,
    matchWithAllowlist: withAllow.length,
    diff: diffs.length,
    auditDiff: report.audit ? report.audit.diffs.length : 0,
    verdict: diffs.length || (report.audit && report.audit.diffs.length) ? 'DIFF' : withAllow.length ? 'MATCH-WITH-ALLOWLIST' : 'MATCH',
  };
  process.exitCode = report.summary.verdict === 'DIFF' ? 1 : 0;

  try {
    fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
    fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');
    report.reportPath = path.relative(ROOT, REPORT_PATH);
  } catch (err) {
    report.reportWriteError = String((err && err.message) || err);
  }

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  console.log(`daemon 影子差分（${report.mode}）：${report.summary.verdict}`);
  console.log('');
  console.log('用例'.padEnd(18) + '判定'.padEnd(22) + '差异数'.padStart(7) + '  http(node/rust)');
  for (const c of report.cases) {
    console.log(String(c.id).padEnd(18) + String(c.verdict).padEnd(22) + String(c.diffs.length).padStart(7) + `  ${c.node.status}/${c.rust.status}`);
  }
  for (const c of diffs) {
    console.log('');
    console.log(`[${c.id}] ${c.diffs.length} 处差异`);
    for (const d of c.diffs.slice(0, 12)) console.log(`    ${d.pointer} (${d.kind})  node=${d.node ?? '-'}  rust=${d.rust ?? '-'}`);
  }
  if (report.audit) console.log(`\n审计事件：node=${report.audit.nodeCount} rust=${report.audit.rustCount} 差异=${report.audit.diffs.length}`);
  console.log(`\n清理：${JSON.stringify({ node: report.daemons.nodeStop, rust: report.daemons.rustStop })}`);
  console.log(`报告：${report.reportPath || '(未写入)'}`);
}

main().catch((err) => {
  process.stderr.write(`[diff-daemon] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
