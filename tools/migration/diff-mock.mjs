// tools/migration/diff-mock.mjs —— 用 mock daemon 做 read/click 的成功路径差分。
//
// 为什么需要它：
//   `diff-replay.mjs` 连的是**真实 Node daemon**，没有浏览器扩展时 read/click 只能走错误路径，
//   渲染逻辑（表格、掩码、截断、字段 flags）根本没被执行，等于没验。
//   mock daemon 用固定载荷回答 /rpc，两个 CLI 面对**同一份数据**，于是可以把
//   "成功路径的文本与 JSON 输出"逐字节/逐字段比对——不需要浏览器。
//
// 用法
//   node tools/migration/diff-mock.mjs            # 人读摘要
//   node tools/migration/diff-mock.mjs --json     # 写 reports/phase1/diff-mock.json
//   node tools/migration/diff-mock.mjs --only=read
//
// 退出码：0 全部一致；1 有差异；2 Rust 二进制缺失或 mock 起不来（SKIP，不算通过）。
//
// 安全：mock 只监听 127.0.0.1 随机端口；token 是假的且不打印；不触碰真实 daemon。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', 'bb-cli.exe');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase1', 'diff-mock.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const onlyFilter = (argv.find((a) => a.startsWith('--only=')) || '').slice('--only='.length) || null;

function log(m) {
  if (!asJson) process.stderr.write(`[diff-mock] ${m}\n`);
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

// ---------------------------------------------------------------------------
// mock 载荷：刻意覆盖掩码（password）、截断（超长 name）、selectedOptions、files、flags
// ---------------------------------------------------------------------------
const READ_FIELDS = [
  { ref: '@e1', tag: 'input', type: 'text', name: 'user', value: 'alice' },
  { ref: '@e2', tag: 'input', type: 'password', name: 'pwd', value: 'hunter2-should-be-masked' },
  { ref: '@e3', tag: 'input', type: 'text', name: 'a-very-long-field-name-exceeding-twenty-chars', value: 'x' },
  {
    ref: '@e4',
    tag: 'select',
    type: 'select-one',
    name: 'city',
    value: '',
    selectedOptions: [
      { label: '上海', value: 'sh' },
      { label: '北京', value: 'bj' },
    ],
  },
  { ref: '@e5', tag: 'input', type: 'checkbox', name: 'agree', value: 'on', checked: true, disabled: true, required: true },
  { ref: '@e6', tag: 'input', type: 'file', name: 'upload', value: '', files: ['a.pdf', 'b.png'] },
];

function envelopeFor(method, params) {
  switch (method) {
    case 'read':
      if (params && params.ref === '@missing') {
        return {
          ok: false,
          error: { code: 'E_NO_SESSION', message: '没有活动会话（mock）', hint: '先运行 bridge session start', retry: 'after-action' },
        };
      }
      return { ok: true, result: { fields: READ_FIELDS } };
    case 'click':
      return { ok: true, result: { ref: (params && params.ref) || '@e1', tag: 'button' } };
    case 'status':
      return {
        ok: true,
        result: {
          service: 'browser-bridge',
          version: '0.4.5',
          protocol: '2.0',
          pid: 4242,
          port: 1,
          uptimeMs: 0,
          browsers: [],
          sessions: [],
          inflight: [],
        },
      };
    default:
      return { ok: false, error: { code: 'E_INTERNAL', message: `mock 未定义方法：${method}` } };
  }
}

async function startMock() {
  const port = await freePort();
  const seen = [];
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      const raw = Buffer.concat(chunks).toString('utf8');
      if (req.method === 'GET' && req.url.startsWith('/health')) {
        res.writeHead(200, { 'content-type': 'application/json', connection: 'close' });
        res.end(JSON.stringify({ ok: true, service: 'browser-bridge', version: '0.4.5', protocol: '2.0' }));
        return;
      }
      let body = {};
      try {
        body = raw ? JSON.parse(raw) : {};
      } catch {
        body = {};
      }
      const method = body.method || body.op || body.action || '';
      const params = body.params || {};
      seen.push({ method, paramKeys: Object.keys(params) });
      const payload = envelopeFor(method, params);
      // 显式 Connection: close + Content-Length：避免 keep-alive 让 server.close() 永远等不到
      // 连接释放（首次实现就踩了这个坑：脚本挂住不退）。
      const text = JSON.stringify(payload);
      res.writeHead(200, {
        'content-type': 'application/json',
        'content-length': Buffer.byteLength(text),
        connection: 'close',
      });
      res.end(text);
    });
  });
  await new Promise((resolve) => server.listen(port, '127.0.0.1', resolve));
  return { server, port, seen };
}

// 必须用**异步** spawn：mock server 就活在本进程的事件循环里，
// spawnSync 会把事件循环卡住，mock 永远应答不了，子进程只能等到超时（本脚本首版就死在这）。
function runOnce(exe, args, env) {
  return new Promise((resolve) => {
    const started = process.hrtime.bigint();
    const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (d) => {
      stdout += d;
    });
    child.stderr.on('data', (d) => {
      stderr += d;
    });
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }, 60_000);
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({
        status: code,
        stdout,
        stderr,
        wallMs: Number(Number(process.hrtime.bigint() - started) / 1e6).toFixed(3),
      });
    });
  });
}

function parseJson(text) {
  const t = String(text || '').trim();
  if (!t) return null;
  try {
    return JSON.parse(t);
  } catch {
    return null;
  }
}

function diffJson(a, b, pointer = '', out = []) {
  const ta = a === null ? 'null' : Array.isArray(a) ? 'array' : typeof a;
  const tb = b === null ? 'null' : Array.isArray(b) ? 'array' : typeof b;
  if (ta !== tb) {
    out.push({ pointer: pointer || '/', kind: 'type', node: ta, rust: tb });
    return out;
  }
  if (ta === 'object') {
    for (const k of Object.keys(a)) {
      if (!(k in b)) out.push({ pointer: `${pointer}/${k}`, kind: 'missing-in-rust', node: JSON.stringify(a[k]).slice(0, 160) });
      else diffJson(a[k], b[k], `${pointer}/${k}`, out);
    }
    for (const k of Object.keys(b)) {
      if (!(k in a)) out.push({ pointer: `${pointer}/${k}`, kind: 'extra-in-rust', rust: JSON.stringify(b[k]).slice(0, 160) });
    }
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    for (let i = 0; i < Math.min(a.length, b.length); i += 1) diffJson(a[i], b[i], `${pointer}/${i}`, out);
    return out;
  }
  if (a !== b) out.push({ pointer: pointer || '/', kind: 'value', node: JSON.stringify(a), rust: JSON.stringify(b) });
  return out;
}

function diffText(a, b) {
  const al = String(a).trimEnd().split('\n');
  const bl = String(b).trimEnd().split('\n');
  const out = [];
  for (let i = 0; i < Math.max(al.length, bl.length); i += 1) {
    if (al[i] === bl[i]) continue;
    out.push({
      pointer: `/line/${i + 1}`,
      kind: 'value',
      node: al[i] === undefined ? '<absent>' : al[i].slice(0, 200),
      rust: bl[i] === undefined ? '<absent>' : bl[i].slice(0, 200),
    });
    if (out.length >= 30) break;
  }
  return out;
}

const CASES = [
  { id: 'read-json', args: ['read', '--json'], comparator: 'json' },
  { id: 'read-text', args: ['read'], comparator: 'text' },
  { id: 'read-target-json', args: ['read', '@e1', '--json'], comparator: 'json' },
  { id: 'read-error-json', args: ['read', '--ref', '@missing', '--json'], comparator: 'json' },
  { id: 'click-json', args: ['click', '@e1', '--json'], comparator: 'json' },
  { id: 'click-text', args: ['click', '@e1'], comparator: 'text' },
  { id: 'status-json', args: ['status', '--json'], comparator: 'json' },
].filter((c) => !onlyFilter || c.id.startsWith(onlyFilter));

async function main() {
  const report = {
    schema: 'bridge.diff-mock/1',
    generatedAt: new Date().toISOString(),
    mode: 'mock-daemon',
    rustCli: { path: path.relative(ROOT, RUST_CLI), exists: fs.existsSync(RUST_CLI) },
    mock: null,
    cases: [],
    summary: null,
  };

  if (!fs.existsSync(RUST_CLI)) {
    report.summary = { verdict: 'SKIP', reason: `Rust 二进制不存在：${path.relative(ROOT, RUST_CLI)}` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-mock-'));
  const home = path.join(tmpRoot, 'home');
  fs.mkdirSync(home, { recursive: true });

  const mock = await startMock();
  mock.server.unref();
  report.mock = { port: mock.port, canned: ['read', 'click', 'status'], note: 'mock 用固定载荷，两个 CLI 面对同一份数据' };

  // 写隔离 daemon.json，指向 mock；token 用假值且不进入任何输出
  fs.writeFileSync(
    path.join(home, 'daemon.json'),
    JSON.stringify({ pid: process.pid, port: mock.port, token: 'mock-token-not-a-secret', version: '0.4.5', startedAt: Date.now(), tls: false }),
    'utf8',
  );
  const env = {
    ...process.env,
    BB_HOME: home,
    BB_PORT: String(mock.port),
    BB_NO_PROBE: '1',
    BB_AUTO_START: '0',
    BB_DAEMON_TRACE: '0',
  };

  try {
    for (const c of CASES) {
      const nodeRes = await runOnce(NODE, [NODE_CLI, ...c.args], env);
      const rustRes = await runOnce(RUST_CLI, c.args, env);
      const entry = {
        id: c.id,
        args: c.args,
        comparator: c.comparator,
        node: { exitCode: nodeRes.status, stdout: nodeRes.stdout, stderrBytes: nodeRes.stderr.length },
        rust: { exitCode: rustRes.status, stdout: rustRes.stdout, stderrBytes: rustRes.stderr.length },
        diffs: [],
        verdict: 'match',
      };
      if (c.comparator === 'json') {
        const nj = parseJson(nodeRes.stdout);
        const rj = parseJson(rustRes.stdout);
        if (!nj || !rj) {
          entry.diffs.push({ pointer: '/', kind: 'not-json', node: nj ? 'json-ok' : nodeRes.stdout.slice(0, 200), rust: rj ? 'json-ok' : rustRes.stdout.slice(0, 200) });
        } else {
          entry.diffs.push(...diffJson(nj, rj));
        }
      } else {
        entry.diffs.push(...diffText(nodeRes.stdout, rustRes.stdout));
      }
      if (nodeRes.status !== rustRes.status) {
        entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.status, rust: rustRes.status });
      }
      // 输出里不应出现 token 明文
      if (String(nodeRes.stdout + nodeRes.stderr + rustRes.stdout + rustRes.stderr).includes('mock-token-not-a-secret')) {
        entry.diffs.push({ pointer: '/', kind: 'token-leak', node: 'redacted-expected' });
      }
      entry.verdict = entry.diffs.length ? 'diff' : 'match';
      report.cases.push(entry);
    }
  } finally {
    if (typeof mock.server.closeAllConnections === 'function') mock.server.closeAllConnections();
    mock.server.close();
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  const diffs = report.cases.filter((c) => c.diffs.length);
  report.mock.requestLog = mock.seen;
  report.summary = {
    total: report.cases.length,
    match: report.cases.filter((c) => c.verdict === 'match').length,
    diff: diffs.length,
    verdict: diffs.length ? 'DIFF' : 'MATCH',
  };
  process.exitCode = diffs.length ? 1 : 0;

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
  console.log(`mock 差分（read/click/status 成功路径）：${report.summary.verdict}`);
  console.log('');
  console.log('用例'.padEnd(20) + '判定'.padEnd(10) + '差异数'.padStart(7) + '  exit(node/rust)');
  for (const c of report.cases) {
    console.log(String(c.id).padEnd(20) + String(c.verdict).padEnd(10) + String(c.diffs.length).padStart(7) + `  ${c.node.exitCode}/${c.rust.exitCode}`);
  }
  for (const c of diffs) {
    console.log('');
    console.log(`[${c.id}] ${c.diffs.length} 处差异`);
    for (const d of c.diffs.slice(0, 15)) console.log(`    ${d.pointer} (${d.kind})  node=${d.node ?? '-'}  rust=${d.rust ?? '-'}`);
  }
  console.log('');
  console.log(`mock 收到请求：${JSON.stringify(mock.seen.map((s) => s.method))}`);
  console.log(`报告：${report.reportPath || '(未写入)'}`);
}

main().catch((err) => {
  process.stderr.write(`[diff-mock] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
