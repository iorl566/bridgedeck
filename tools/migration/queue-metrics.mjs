// tools/migration/queue-metrics.mjs —— W2.3 队列可观测性证据（L3：BSK 无 priority/fairness/metrics）。
//
// 做法：真实 release daemon + WS 扩展 mock（每次 click 延迟 30ms 回包），同一会话并发提交
// N 条不同优先级命令（daemon 侧串行 + 优先级调度），随后调用 `queue.metrics` 读取：
//   waitP50Ms / waitP95Ms / maxWaitMs / servedByPriority / rejected / totalServed
// 判定：totalServed ≥ N；rejected=0；waitP95 ≤ 5s（饥饿上界）；至少两个优先级被服务。
//
// 用法：node tools/migration/queue-metrics.mjs [--ops=24] [--delay=30] [--json]
// 产出：reports/surpass/queue-metrics.json

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'queue-metrics.json');
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const opsArg = argv.find((item) => item.startsWith('--ops='));
const delayArg = argv.find((item) => item.startsWith('--delay='));
const OPS = opsArg ? Math.max(4, Number.parseInt(opsArg.slice(6), 10) || 24) : 24;
const DELAY_MS = delayArg ? Math.max(1, Number.parseInt(delayArg.slice(8), 10) || 30) : 30;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.error('缺 target/release/bb-daemon.exe（先 cargo build --release -p bb-daemon）');
  process.exit(1);
}

const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'queue-metrics-'));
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

function rpc(method, params = {}, timeoutMs = 30000) {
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
  const send = (result) => socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: true, result })));
  if (call.method === 'window.newAgent') return send({ tabId: 7, windowId: 1, url: 'about:blank', title: 'mock' });
  if (call.method === 'tab.borrow') return send({ tabId: call.params.tabId, windowId: 1, url: '', title: 'mock' });
  if (call.method === 'tab.close') return;
  // 关键：制造服务耗时，让同会话并发命令真正排队。
  setTimeout(() => send({ ok: true, points: 1 }), DELAY_MS);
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
      /* 忽略非 JSON */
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
socket.write(
  clientFrame(0x1, JSON.stringify({ type: 'hello', role: 'extension', protocol: '2.0', browser: 'edge', authChallenge: true })),
);
await sleep(150);

const started = await rpc('session.start', { tab: 900, borrowConfirm: false });
if (started.ok !== true) {
  console.error('session.start 失败：' + JSON.stringify(started).slice(0, 300));
  proc.kill();
  process.exit(1);
}
const session = started.result.sessionId;

// 先跑一条热身，确保队列已建立。
await rpc('click', { session, ref: '@e0' });

const startedAt = Date.now();
const priorities = [];
const pending = [];
for (let index = 0; index < OPS; index += 1) {
  const priority = index % 10;
  priorities.push(priority);
  pending.push(rpc('click', { session, ref: `@e${index}`, priority }));
}
const responses = await Promise.all(pending);
const wallMs = Date.now() - startedAt;
const okCount = responses.filter((body) => body.ok === true).length;

const metricsBody = await rpc('queue.metrics', {});
const queues = (metricsBody.ok === true && metricsBody.result && metricsBody.result.queues) || [];
const row = queues.find((item) => item.session === session) || queues[0] || null;
const metrics = row ? row.metrics : null;

const binary = {
  path: path.relative(ROOT, DAEMON),
  bytes: fs.statSync(DAEMON).size,
  sha256: crypto.createHash('sha256').update(fs.readFileSync(DAEMON)).digest('hex'),
};

const checks = {
  opsCompleted: okCount === OPS,
  metricsExposed: Boolean(metrics),
  servedCount: Boolean(metrics && metrics.totalServed >= OPS),
  noBackpressure: Boolean(metrics && metrics.rejected === 0),
  starvationBound: Boolean(metrics && metrics.waitP95Ms <= 5000),
  priorityCoverage: Boolean(metrics && (metrics.servedByPriority || []).length >= 2),
};
const allOk = Object.values(checks).every(Boolean);

const report = {
  schema: 'bridge.queue-metrics/1',
  generatedAt: new Date().toISOString(),
  binary,
  ops: OPS,
  serviceDelayMs: DELAY_MS,
  wallMs,
  okResponses: okCount,
  metrics,
  checks,
  thresholds: { waitP95MaxMs: 5000, starvationBound: '(ops-1) * serviceDelay + scheduling' },
  allOk,
  note: 'BSK 命令队列无 priority/fairness/metrics（能力探针 0 命中）；本证据为超越项',
};
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) console.log(JSON.stringify(report, null, 2));
else {
  console.log(`队列指标：${OPS} ops / ${wallMs}ms / ok=${okCount}`);
  console.log(JSON.stringify(metrics));
  for (const [name, ok] of Object.entries(checks)) console.log(`${ok ? 'OK  ' : 'FAIL'}  ${name}`);
  console.log(`判定：${allOk ? 'PASS' : 'FAIL'} → ${path.relative(ROOT, OUT)}`);
}

proc.kill();
socket.destroy();
await sleep(100);
fs.rmSync(home, { recursive: true, force: true });
process.exitCode = allOk ? 0 : 1;
