// tools/migration/device-generation.mjs —— W2.5 设备代际事务证据（L3：BSK 无 stage/commit 崩溃矩阵）。
//
// 场景（真实 release daemon，跨进程崩溃）：
//   C1 stage 后崩溃：重启后 gen 仍为旧值、pendingGen 已持久化（不会静默跳代）；
//   C2 重启后 commit：gen 严格 +1、pendingGen 清空（旧 txn 重放幂等）；
//   C3 过期代际重试：expectedGen 不匹配 → 拒绝（E_PAIR_INVALID），不会覆盖当前代；
//   C4 stage 未提交时再次 renew：拒绝（避免覆盖 txn 让旧客户端永远 commit 失败）。
//
// 用法：node tools/migration/device-generation.mjs [--json]
// 产出：reports/surpass/device-generation.json

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'device-generation.json');
const asJson = process.argv.includes('--json');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.error('缺 target/release/bb-daemon.exe（先 cargo build --release -p bb-daemon）');
  process.exit(1);
}

const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'device-generation-'));
const port = await new Promise((resolve, reject) => {
  const server = net.createServer();
  server.on('error', reject);
  server.listen(0, '127.0.0.1', () => {
    const { port: free } = server.address();
    server.close(() => resolve(free));
  });
});

let token = null;
let child = null;

const hmac = (key, message) => crypto.createHmac('sha256', key).update(message).digest('hex');
const authKeyId = (value) => crypto.createHash('sha256').update(value).digest('hex').slice(0, 32);

async function startDaemon() {
  child = spawn(DAEMON, ['--port', String(port)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME_RS: home },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  child.stderr.on('data', () => {});
  for (let i = 0; i < 200; i += 1) {
    await sleep(50);
    try {
      token = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')).token;
      if (token) return;
    } catch {
      /* 还没起来 */
    }
  }
  throw new Error('daemon 未就绪');
}

async function stopDaemon() {
  try {
    await rpc('daemon.stop', {});
  } catch {
    /* ignore */
  }
  await sleep(300);
  try {
    child.kill();
  } catch {
    /* ignore */
  }
  await sleep(200);
  try {
    fs.rmSync(path.join(home, 'daemon.json'));
  } catch {
    /* ignore */
  }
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

function resultOf(body) {
  if (!body) return null;
  if (body.result && body.result.result) return body.result.result;
  return body.result || null;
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

/** 用新 token 完成 challenge-response + auth-commit，返回 hello-ack 序列。 */
async function commitHandshake(tokenValue, txn) {
  const socket = net.connect(port, '127.0.0.1');
  let handshakeOk = false;
  let rest = Buffer.alloc(0);
  const messages = [];
  const waiters = [];
  const push = (message) => {
    messages.push(message);
    while (waiters.length && messages.length) waiters.shift()(messages.shift());
  };
  const next = () =>
    new Promise((resolve, reject) => {
      if (messages.length) return resolve(messages.shift());
      const timer = setTimeout(() => reject(new Error('等待 WS 消息超时')), 5000);
      waiters.push((message) => {
        clearTimeout(timer);
        resolve(message);
      });
    });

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
        push(JSON.parse(frame.payload.toString('utf8')));
      } catch {
        /* ignore */
      }
    }
  });
  await new Promise((resolve) => socket.on('connect', resolve));
  socket.write(
    `GET /ws?role=extension HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${crypto
      .randomBytes(16)
      .toString('base64')}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
  );
  await sleep(120);
  socket.write(
    clientFrame(
      0x1,
      JSON.stringify({
        type: 'hello',
        protocol: '2.0',
        browserId: 'inst_device_gen',
        browser: 'edge',
        authChallenge: true,
        authKeyId: authKeyId(tokenValue),
      }),
    ),
  );
  const challengeMessage = await next();
  const challenge = challengeMessage.challenge;
  socket.write(
    clientFrame(
      0x1,
      JSON.stringify({
        type: 'auth-response',
        challenge,
        proof: hmac(tokenValue, `bridgedeck-auth-v1\n${challenge}`),
      }),
    ),
  );
  const ack = await next();
  socket.write(
    clientFrame(
      0x1,
      JSON.stringify({
        type: 'auth-commit',
        txn,
        proof: hmac(tokenValue, `bridgedeck-commit-v1\n${txn}`),
      }),
    ),
  );
  const committed = await next();
  socket.destroy();
  return { ack, committed };
}

const checks = [];
const record = (id, ok, detail) => {
  checks.push({ id, ok, detail });
  console.log(`${ok ? 'OK  ' : 'FAIL'}  ${id}  ${detail}`);
};

try {
  await startDaemon();
  const created = resultOf(await rpc('pair.create', { label: 'gen' }));
  const code = created && created.code;
  const redeemed = resultOf(await rpc('pair.redeem', { code }));
  const deviceId = redeemed && redeemed.deviceId;
  if (!code || !deviceId) throw new Error('配对流程失败');

  const before = resultOf(await rpc('pair.list', {}));
  const deviceBefore = (before.knownDevices || []).find((row) => row.deviceId === deviceId);
  record('C0-initial-gen0', Boolean(deviceBefore && deviceBefore.gen === 0 && deviceBefore.pendingGen == null), JSON.stringify(deviceBefore));

  // stage：expectedGen=0 → pendingGen=1（gen 不变）
  const renewed = resultOf(await rpc('pair.renew', { deviceId, expectedGen: 0 }));
  const token1 = renewed.token;
  const txn = renewed.txn;
  record('C1-stage-pending-gen', Boolean(renewed.gen === 0 && renewed.pendingGen === 1), JSON.stringify({ gen: renewed.gen, pendingGen: renewed.pendingGen }));

  // stage 未提交时再次 renew → 拒绝（不覆盖 txn）
  const double = await rpc('pair.renew', { deviceId, expectedGen: 1 });
  record('C4-double-stage-rejected', double.ok === false && double.error && double.error.code === 'E_PAIR_INVALID', JSON.stringify(double.error || {}));

  // 崩溃：stage 后直接杀 daemon
  await stopDaemon();
  await startDaemon();
  const afterCrash = resultOf(await rpc('pair.list', {}));
  const deviceAfterCrash = (afterCrash.knownDevices || []).find((row) => row.deviceId === deviceId);
  record(
    'C1-crash-keeps-old-gen',
    Boolean(deviceAfterCrash && deviceAfterCrash.gen === 0 && deviceAfterCrash.pendingGen === 1),
    JSON.stringify(deviceAfterCrash),
  );

  // 崩溃后 commit：gen 严格 +1
  const handshake = await commitHandshake(token1, txn);
  record(
    'C2-commit-after-restart',
    Boolean(handshake.committed && handshake.committed.type === 'hello-ack' && handshake.committed.localAuth && handshake.committed.localAuth.state === 'verified'),
    JSON.stringify(handshake.committed && handshake.committed.localAuth),
  );
  const afterCommit = resultOf(await rpc('pair.list', {}));
  const deviceAfterCommit = (afterCommit.knownDevices || []).find((row) => row.deviceId === deviceId);
  record(
    'C2-gen-strictly-plus-one',
    Boolean(deviceAfterCommit && deviceAfterCommit.gen === 1 && deviceAfterCommit.pendingGen == null),
    JSON.stringify(deviceAfterCommit),
  );

  // 过期代际：expectedGen=0 → 拒绝
  const stale = await rpc('pair.renew', { deviceId, expectedGen: 0 });
  record('C3-stale-generation-rejected', stale.ok === false && stale.error && stale.error.code === 'E_PAIR_INVALID', JSON.stringify(stale.error || {}));

  // 重新 stage 并再次 commit → gen=2（事务可重复、严格递增）
  const renewed2 = resultOf(await rpc('pair.renew', { deviceId, expectedGen: 1 }));
  const token2 = renewed2.token;
  const txn2 = renewed2.txn;
  const handshake2 = await commitHandshake(token2, txn2);
  const afterSecond = resultOf(await rpc('pair.list', {}));
  const deviceAfterSecond = (afterSecond.knownDevices || []).find((row) => row.deviceId === deviceId);
  record(
    'C2-gen-monotonic',
    Boolean(handshake2.committed && deviceAfterSecond && deviceAfterSecond.gen === 2),
    JSON.stringify(deviceAfterSecond),
  );
} finally {
  await stopDaemon();
}

const allOk = checks.every((item) => item.ok);
const report = {
  schema: 'bridge.device-generation/1',
  generatedAt: new Date().toISOString(),
  binary: {
    path: path.relative(ROOT, DAEMON),
    bytes: fs.statSync(DAEMON).size,
    sha256: crypto.createHash('sha256').update(fs.readFileSync(DAEMON)).digest('hex'),
  },
  checks,
  allOk,
  note: 'stage 后崩溃：gen 不跳代、pendingGen 持久化；重启 commit 后 gen 严格 +1；过期代际/重复 stage 被拒',
};
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');
console.log(`判定：${allOk ? 'PASS' : 'FAIL'} → ${path.relative(ROOT, OUT)}`);

fs.rmSync(home, { recursive: true, force: true });
process.exitCode = allOk ? 0 : 1;
