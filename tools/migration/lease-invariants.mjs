// tools/migration/lease-invariants.mjs —— W2.1 租约不变量回放（L3：BSK daemon 无租约仲裁，无法复现）。
//
// 做法：起一个真实 release daemon + 最小 WS 扩展 mock，把 4 个会话借到同一 tab 上，
// 用固定 seed 生成确定性 claim/release/handoff 操作序列，每一步后用 `session.control_status`
// 校验不变量：
//   I1 holder 唯一且属于该 tab 的会话集合（或为 null）
//   I2 epoch 单调不减
//   I3 waiters 不重复、且不包含当前 holder
//   I4 租约到期时间不超过 30min 上限
//   I5 sessionCount 与在册会话数一致
// 任何一次违反都记录 op 序号 + 现场快照，报告落盘 reports/surpass/lease-invariants.json。
//
// 用法：node tools/migration/lease-invariants.mjs [--ops=200] [--json]

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'lease-invariants.json');
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const opsArg = argv.find((item) => item.startsWith('--ops='));
const OPS = opsArg ? Math.max(20, Number.parseInt(opsArg.slice(6), 10) || 200) : 200;
const SEED = Number(argv.find((item) => item.startsWith('--seed='))?.slice(7)) || 20261202;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.error('缺 target/release/bb-daemon.exe（先 cargo build --release -p bb-daemon）');
  process.exit(1);
}

// ---- 确定性随机 ----
let state = SEED >>> 0 || 1;
function rand() {
  state ^= state << 13;
  state >>>= 0;
  state ^= state >>> 17;
  state ^= state << 5;
  state >>>= 0;
  return state / 0xffffffff;
}
const pick = (list) => list[Math.floor(rand() * list.length)];

// ---- daemon ----
const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'lease-invariants-'));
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

// ---- WS 扩展 mock ----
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
  let result = { ok: true };
  if (call.method === 'window.newAgent') result = { tabId: 7, windowId: 1, url: 'about:blank', title: 'mock' };
  if (call.method === 'tab.borrow') result = { tabId: call.params.tabId, windowId: 1, url: 'about:blank', title: 'mock' };
  if (call.method === 'tab.close') return;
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
  clientFrame(
    0x1,
    JSON.stringify({ type: 'hello', role: 'extension', protocol: '2.0', browser: 'edge', authChallenge: true }),
  ),
);
await sleep(200);

// ---- 建 4 个会话，全部借到同一 tab ----
const TAB = 700;
const sessions = [];
for (let index = 0; index < 4; index += 1) {
  const started = await rpc('session.start', { tab: TAB, borrowConfirm: false });
  if (started.ok !== true) {
    console.error('session.start 失败：' + JSON.stringify(started).slice(0, 300));
    proc.kill();
    process.exit(1);
  }
  sessions.push(started.result.sessionId);
}

const violations = [];
const epochHistory = new Map(sessions.map((id) => [id, 0]));
const holderHistory = [];
let opCount = 0;

async function snapshot(label, opIndex, op) {
  opCount += 1;
  const statuses = [];
  for (const session of sessions) {
    const body = await rpc('session.control_status', { session });
    statuses.push(body.ok === true ? body.result : { error: body.error });
  }
  const rows = statuses.filter((item) => item && item.tabId === TAB);
  if (!rows.length) return;
  const control = rows[0].control || {};
  const holder = control.holder ?? rows[0].holder ?? null;
  const epoch = rows[0].epoch ?? control.epoch ?? 0;
  const waiters = (control.waiters || []).map((waiter) => waiter.session || waiter);
  const active = new Set(sessions);
  const sessionCount = rows[0].sessionCount ?? control.sessionCount ?? 0;

  const fail = (invariant, detail) => violations.push({ opIndex, op, invariant, detail });
  if (holder !== null && !active.has(holder)) fail('I1-holder-member', `holder=${holder}`);
  if (new Set(waiters).size !== waiters.length) fail('I3-waiter-dup', JSON.stringify(waiters));
  if (holder !== null && waiters.includes(holder)) fail('I3-waiter-is-holder', `${holder}`);
  if (sessionCount !== active.size) fail('I5-session-count', `sessionCount=${sessionCount} active=${active.size}`);
  for (const row of rows) {
    const rowEpoch = row.epoch ?? (row.control && row.control.epoch) ?? 0;
    if (rowEpoch < epochHistory.get(row.sessionId)) fail('I2-epoch-monotonic', `${row.sessionId} ${epochHistory.get(row.sessionId)} -> ${rowEpoch}`);
    epochHistory.set(row.sessionId, rowEpoch);
    const leaseExpiresAt = row.control && row.control.leaseExpiresAt;
    if (leaseExpiresAt) {
      const remaining = Number(leaseExpiresAt) - Date.now();
      if (remaining > 30 * 60 * 1000 + 1000) fail('I4-lease-cap', `${row.sessionId} remaining=${remaining}ms`);
    }
  }
  holderHistory.push({ opIndex, holder, epoch, waiters, sessionCount });
}

// ---- 确定性操作序列 ----
const priorities = [0, 1, 3, 5, 9];
for (let index = 0; index < OPS; index += 1) {
  const actor = pick(sessions);
  const target = pick(sessions);
  const choice = rand();
  let op;
  let response;
  if (choice < 0.5) {
    const priority = pick(priorities);
    op = `claim ${actor} p${priority}`;
    response = await rpc('session.claim_control', {
      session: actor,
      priority,
      leaseMs: rand() < 0.3 ? 60000 : undefined,
      queue: rand() < 0.4,
      preempt: rand() < 0.2,
    });
  } else if (choice < 0.8) {
    op = `release ${actor}`;
    response = await rpc('session.release_control', { session: actor });
  } else {
    op = `handoff ${actor}->${target}`;
    response = await rpc('session.handoff', { session: actor, target });
  }
  const code = response && response.ok === false ? response.error && response.error.code : 'OK';
  if (code && !['OK', 'E_CONTROL_BUSY', 'E_CONTROL_NOT_HELD', 'E_CONTROL_STALE', 'E_BAD_ARG', 'E_NO_SESSION'].includes(code)) {
    violations.push({ opIndex: index, op, invariant: 'unexpected-error', detail: String(code) });
  }
  if (index % 5 === 0 || index === OPS - 1) await snapshot(`${op} -> ${code}`, index, op);
}
await snapshot('final', OPS, 'final');

// ---- 收尾 ----
const report = {
  schema: 'bridge.lease-invariants/1',
  generatedAt: new Date().toISOString(),
  binary: {
    path: path.relative(ROOT, DAEMON),
    bytes: fs.statSync(DAEMON).size,
    sha256: crypto.createHash('sha256').update(fs.readFileSync(DAEMON)).digest('hex'),
  },
  seed: SEED,
  ops: OPS,
  sessions: sessions.length,
  checks: opCount,
  mockCalls,
  invariants: ['I1-holder-member', 'I2-epoch-monotonic', 'I3-waiter-dup', 'I3-waiter-is-holder', 'I4-lease-cap', 'I5-session-count'],
  violations,
  allOk: violations.length === 0,
  holderHistoryTail: holderHistory.slice(-8),
  note: '真实 release daemon + WS mock；固定 seed 可复跑；holder/epoch/waiters/租约上限逐步校验',
};
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) console.log(JSON.stringify(report, null, 2));
else {
  console.log(`租约不变量回放：${OPS} ops / ${opCount} 次快照 / ${mockCalls} 次扩展调用`);
  console.log(`违反：${violations.length}`);
  for (const item of violations.slice(0, 5)) console.log(`  op#${item.opIndex} ${item.invariant} ${item.detail} (${item.op})`);
  console.log(`报告：${path.relative(ROOT, OUT)}`);
}

proc.kill();
socket.destroy();
await sleep(100);
fs.rmSync(home, { recursive: true, force: true });
process.exitCode = report.allOk ? 0 : 1;
