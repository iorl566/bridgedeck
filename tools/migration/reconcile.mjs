// tools/migration/reconcile.mjs —— W2.4 三链对账证据（L3：审计行↔WAL 意图↔运行日志）。
//
// 做法：真实 release daemon + WS 扩展 mock，跑成功/失败动作与读命令，然后调用
// `ledger.reconcile`：按「方法 + 时间窗 + ok/错误码」把审计行、WAL 意图、run_log 条目互相对上，
// 输出孤儿清单与审计指纹。判定：allOk 且三类孤儿为空、unknown 为 0。
//
// 用法：node tools/migration/reconcile.mjs [--json]
// 产出：reports/surpass/reconcile.json

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'reconcile.json');
const asJson = process.argv.includes('--json');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.error('缺 target/release/bb-daemon.exe（先 cargo build --release -p bb-daemon）');
  process.exit(1);
}

const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'reconcile-'));
const port = await new Promise((resolve, reject) => {
  const server = net.createServer();
  server.on('error', reject);
  server.listen(0, '127.0.0.1', () => {
    const { port: free } = server.address();
    server.close(() => resolve(free));
  });
});
const proc = spawn(DAEMON, ['--port', String(port)], {
  cwd: ROOT,
  env: { ...process.env, BB_HOME_RS: home },
  stdio: ['ignore', 'ignore', 'pipe'],
});
let daemonErr = '';
proc.stderr.on('data', (chunk) => {
  daemonErr += String(chunk);
});
let token = null;
for (let i = 0; i < 150 && !token; i += 1) {
  await sleep(50);
  try {
    token = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')).token;
  } catch {
    /* 还没起来 */
  }
}
if (!token) {
  console.error('daemon 未就绪：' + daemonErr.slice(0, 200));
  process.exit(1);
}

function rpc(method, params = {}, timeoutMs = 15000) {
  return new Promise((resolve) => {
    const payload = JSON.stringify({ method, params });
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        method: 'POST',
        path: '/rpc',
        timeout: timeoutMs,
        headers: {
          'content-type': 'application/json',
          'content-length': Buffer.byteLength(payload),
          'x-bridge-token': token,
        },
      },
      (res) => {
        let text = '';
        res.on('data', (chunk) => {
          text += chunk;
        });
        res.on('end', () => {
          try {
            resolve(JSON.parse(text));
          } catch {
            resolve({ ok: false, error: { code: 'BAD_JSON', message: text.slice(0, 120) } });
          }
        });
      },
    );
    req.on('error', (error) => resolve({ ok: false, error: { code: 'CLIENT', message: String(error.message) } }));
    req.write(payload);
    req.end();
  });
}

function clientFrame(opcode, payload) {
  const mask = crypto.randomBytes(4);
  const body = Buffer.from(payload);
  const header = [0x80 | opcode];
  if (body.length < 126) header.push(0x80 | body.length);
  else header.push(0x80 | 126, (body.length >> 8) & 0xff, body.length & 0xff);
  const head = Buffer.from(header);
  const out = Buffer.concat([head, mask, Buffer.alloc(body.length)]);
  const offset = head.length + 4;
  for (let index = 0; index < body.length; index += 1) out[offset + index] = body[index] ^ mask[index % 4];
  return out;
}

function decodeFrames(buffer) {
  const frames = [];
  let offset = 0;
  while (offset + 2 <= buffer.length) {
    const first = buffer[offset];
    const second = buffer[offset + 1];
    let length = second & 0x7f;
    let cursor = offset + 2;
    if (length === 126) {
      length = (buffer[cursor] << 8) | buffer[cursor + 1];
      cursor += 2;
    } else if (length === 127) {
      length = Number(buffer.readBigUInt64BE(cursor));
      cursor += 8;
    }
    if (cursor + length > buffer.length) break;
    frames.push({ opcode: first & 0x0f, payload: buffer.slice(cursor, cursor + length) });
    offset = cursor + length;
  }
  return { frames, rest: buffer.slice(offset) };
}

const socket = net.connect(port, '127.0.0.1');
let handshakeOk = false;
let rest = Buffer.alloc(0);
let mockCalls = 0;

function respond(call) {
  mockCalls += 1;
  const id = String(call.id);
  if (call.method === 'window.newAgent') {
    socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: true, result: { tabId: 9, windowId: 1, url: 'about:blank', title: 'mock' } })));
    return;
  }
  if (call.method === 'tab.borrow') {
    socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: true, result: { tabId: call.params.tabId, windowId: 1, url: '', title: 'mock' } })));
    return;
  }
  if (call.method === 'tab.close') return;
  if (call.params && call.params.ref === '@fail') {
    socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: false, error: { code: 'E_TIMEOUT', message: 'mock: 故意失败' } })));
    return;
  }
  const result = call.method === 'observe' ? { text: 'mock', refs: 1 } : { ok: true };
  socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: true, result })));
}

socket.on('data', (chunk) => {
  if (!handshakeOk) {
    const text = chunk.toString('latin1');
    const end = text.indexOf('\r\n\r\n');
    if (end < 0) return;
    handshakeOk = true;
    rest = chunk.slice(Buffer.byteLength(text.slice(0, end + 4), 'latin1'));
  } else {
    rest = Buffer.concat([rest, chunk]);
  }
  const decoded = decodeFrames(rest);
  rest = decoded.rest;
  for (const frame of decoded.frames) {
    if (frame.opcode !== 0x1) continue;
    try {
      const message = JSON.parse(frame.payload.toString('utf8'));
      if (message.type === 'cmd') respond(message);
    } catch {
      /* 忽略 */
    }
  }
});

await new Promise((resolve) => socket.on('connect', resolve));
socket.write(
  `GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${crypto
    .randomBytes(16)
    .toString('base64')}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
);
await sleep(120);
socket.write(clientFrame(0x1, JSON.stringify({ type: 'hello', role: 'extension', protocol: '2.0', browser: 'edge', authChallenge: true })));
await sleep(150);

const started = await rpc('session.start', { tab: 901, borrowConfirm: false });
if (started.ok !== true) {
  console.error('session.start 失败：' + JSON.stringify(started).slice(0, 300));
  proc.kill();
  process.exit(1);
}
const session = started.result.sessionId;

const results = [];
for (const ref of ['@ok1', '@ok2', '@ok3', '@fail']) {
  const body = await rpc('click', { session, ref });
  results.push({ method: 'click', ref, ok: body.ok === true, code: (body.error && body.error.code) || null });
}
const observed = await rpc('observe', { session });
results.push({ method: 'observe', ok: observed.ok === true });
await sleep(200);

const reconciled = await rpc('ledger.reconcile', {});
const report = (reconciled && reconciled.result) || null;

const checks = {
  responseOk: Boolean(reconciled && reconciled.ok === true && report),
  auditRows: Boolean(report && report.counts && report.counts.auditRows >= 5),
  walIntents: Boolean(report && report.counts && report.counts.walIntents >= 4),
  runLogEntries: Boolean(report && report.counts && report.counts.runLogEntries >= 4),
  noOrphans: Boolean(
    report &&
      report.walWithoutAudit &&
      report.walWithoutAudit.length === 0 &&
      report.auditWithoutWal &&
      report.auditWithoutWal.length === 0 &&
      report.runLogWithoutAudit &&
      report.runLogWithoutAudit.length === 0,
  ),
  noUnknown: Boolean(report && report.counts && report.counts.unknown === 0),
  auditHashPresent: Boolean(report && /^[0-9a-f]{64}$/.test(String(report.auditHash || ''))),
};
const allOk = Object.values(checks).every(Boolean);

const out = {
  schema: 'bridge.reconcile/1',
  generatedAt: new Date().toISOString(),
  binary: {
    path: path.relative(ROOT, DAEMON),
    bytes: fs.statSync(DAEMON).size,
    sha256: crypto.createHash('sha256').update(fs.readFileSync(DAEMON)).digest('hex'),
  },
  commands: results,
  mockCalls,
  report,
  checks,
  allOk,
  note: '审计行↔WAL 意图↔run_log 三链对账；孤儿为空 + unknown=0 才算通过',
};
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(out, null, 2) + '\n', 'utf8');

if (asJson) console.log(JSON.stringify(out, null, 2));
else {
  console.log('三链对账：' + JSON.stringify(report && report.counts));
  for (const [name, ok] of Object.entries(checks)) console.log(`${ok ? 'OK  ' : 'FAIL'}  ${name}`);
  if (report && !report.allOk) {
    console.log(JSON.stringify({ walWithoutAudit: report.walWithoutAudit, auditWithoutWal: report.auditWithoutWal, runLogWithoutAudit: report.runLogWithoutAudit }, null, 2));
  }
  console.log(`判定：${allOk ? 'PASS' : 'FAIL'} → ${path.relative(ROOT, OUT)}`);
}

proc.kill();
socket.destroy();
await sleep(100);
fs.rmSync(home, { recursive: true, force: true });
process.exitCode = allOk ? 0 : 1;
