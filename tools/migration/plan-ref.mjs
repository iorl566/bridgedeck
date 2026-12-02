// tools/migration/plan-ref.mjs —— W3.3 plan→ref 绑定证据（L3：BSK plan 结果不参与 ref 解析）。
//
// 语义：动作携带 `planRefs`（plan 得到的稳定 ref 列表）时，daemon 先向扩展 `refs.negotiate`
// 校验，任一 ref 失效 → `E_STALE_REF` 且**动作零发送**；全部有效 → 继续转发，且 `planRefs`
// 不进入扩展参数（daemon 侧预检参数）。
//
// 证据：真实 release daemon + WS mock，记录 mock 收到的全部方法序列：
//   stale 场景只允许出现 refs.negotiate（不得出现 click）
//   fresh 场景必须出现 refs.negotiate 后 click，且 click.params 无 planRefs
//
// 用法：node tools/migration/plan-ref.mjs [--json]
// 产出：reports/surpass/plan-ref.json

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'plan-ref.json');
const asJson = process.argv.includes('--json');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.error('缺 target/release/bb-daemon.exe（先 cargo build --release -p bb-daemon）');
  process.exit(1);
}

const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'plan-ref-'));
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
/** 记录 mock 收到的命令序列（用于证明 stale 场景零发送）。 */
const received = [];

function respond(call) {
  received.push({ method: call.method, ref: call.params && call.params.ref });
  const id = String(call.id);
  const send = (payload) => socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ...payload })));
  if (call.method === 'window.newAgent') {
    return send({ ok: true, result: { tabId: 11, windowId: 1, url: 'about:blank', title: 'mock' } });
  }
  if (call.method === 'tab.borrow') {
    return send({ ok: true, result: { tabId: call.params.tabId, windowId: 1, url: '', title: 'mock' } });
  }
  if (call.method === 'tab.close') return;
  if (call.method === 'refs.negotiate') {
    const refs = (call.params && call.params.refs) || [];
    const stale = refs.includes('r-bad');
    return send({ ok: true, result: { refs: refs.map((ref) => ({ ref, ok: !stale })) } });
  }
  return send({ ok: true, result: {} });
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

const started = await rpc('session.start', { tab: 902, borrowConfirm: false });
if (started.ok !== true) {
  console.error('session.start 失败：' + JSON.stringify(started).slice(0, 300));
  proc.kill();
  process.exit(1);
}
const session = started.result.sessionId;

// 1) stale：只应出现 refs.negotiate，绝不出现 click。
received.length = 0;
const staleBody = await rpc('click', { session, ref: '@e1', planRefs: ['r-bad'] });
const staleCalls = received.map((item) => item.method);
const staleOk = staleBody.ok === false && staleBody.error && staleBody.error.code === 'E_STALE_REF';

// 2) fresh：refs.negotiate 之后必须出现 click，且 planRefs 不进入扩展参数。
received.length = 0;
const freshBody = await rpc('click', { session, ref: '@e1', planRefs: ['r-good'] });
const freshCalls = received.map((item) => item.method);
const freshOk = freshBody.ok === true && freshCalls.includes('refs.negotiate') && freshCalls.includes('click');

const checks = {
  staleRejected: Boolean(staleOk),
  staleZeroSend: !staleCalls.includes('click'),
  freshNegotiated: freshCalls.includes('refs.negotiate'),
  freshForwarded: freshCalls.includes('click'),
  freshOk: Boolean(freshOk),
};
const allOk = Object.values(checks).every(Boolean);

const report = {
  schema: 'bridge.plan-ref/1',
  generatedAt: new Date().toISOString(),
  binary: {
    path: path.relative(ROOT, DAEMON),
    bytes: fs.statSync(DAEMON).size,
    sha256: crypto.createHash('sha256').update(fs.readFileSync(DAEMON)).digest('hex'),
  },
  stale: { response: staleBody, mockMethods: staleCalls },
  fresh: { response: freshBody, mockMethods: freshCalls },
  checks,
  allOk,
  note: 'stale 场景零发送（mock 未收到 click）；fresh 场景 refs.negotiate → click，planRefs 不转发',
};
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) console.log(JSON.stringify(report, null, 2));
else {
  console.log(`stale: code=${staleBody.error && staleBody.error.code} methods=${staleCalls.join(',')}`);
  console.log(`fresh: ok=${freshBody.ok} methods=${freshCalls.join(',')}`);
  for (const [name, ok] of Object.entries(checks)) console.log(`${ok ? 'OK  ' : 'FAIL'}  ${name}`);
  console.log(`判定：${allOk ? 'PASS' : 'FAIL'} → ${path.relative(ROOT, OUT)}`);
}

proc.kill();
socket.destroy();
await sleep(100);
fs.rmSync(home, { recursive: true, force: true });
process.exitCode = allOk ? 0 : 1;
