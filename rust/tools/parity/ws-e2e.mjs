// tools/migration/ws-e2e.mjs —— Rust daemon `/ws` 扩展端点 + **命令转发**端到端验证。
//
// 为什么需要：`diff-daemon-matrix` 只覆盖"没有扩展连接时"的错误路径。
// WS 握手、hello/hello-ack、ping/pong、连接注册/注销，以及**RPC → call → call-res → RPC**
// 的真实往返，必须有端到端证据，否则"扩展桥已实现"就是空话。
//
// 做法（不依赖第三方库，用标准库 socket 手写客户端帧）：
//   1. 原始 TCP 完成 RFC 6455 握手，校验 `Sec-WebSocket-Accept`（独立实现计算）；
//   2. 发 `hello`，期望 `hello-ack`；
//   3. `/rpc browsers` 看到该实例（=1）；
//   4. 发 `ping`，期望 `pong`；
//   5. **命令转发**：`/rpc session.start` 由 daemon 本地编排（扩展开窗）→ 后续带 session 的方法
//      由 daemon 注入 tabId 后发 `cmd` 帧 → 扩展回 `{type:"res"}`（0.4.5 方言）→ RPC 得到结果；
//      再 `/rpc click --session` → 同样往返；
//   6. close 后 `/rpc browsers` 回到 0（注销生效，且该会话被清理）。
//
// 用法：node rust/tools/parity/ws-e2e.mjs [--json] [--bin=PATH] [--role=__daemon]
// 退出码：0 全部通过；1 有断言失败；2 缺二进制。
// 默认被测：单文件 `bridge.exe __daemon`；独立 daemon 用 `--bin=...bb-daemon.exe --role=`。

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..', '..');
function argValue(name, fallback) {
  const hit = process.argv.find((value) => value.startsWith('--' + name + '='));
  return hit ? hit.slice(name.length + 3) : fallback;
}
const DAEMON = path.resolve(
  ROOT,
  argValue(
    'bin',
    process.env.RUST_BRIDGE_BIN ||
      path.join('rust', 'app', 'target', 'release', process.platform === 'win32' ? 'bridge.exe' : 'bridge'),
  ),
);
const ROLE = argValue('role', '__daemon');
const ROLE_ARGS = ROLE ? [ROLE] : [];
const asJson = process.argv.includes('--json');
const checks = [];
const record = (id, ok, detail) => {
  checks.push({ id, ok, detail });
  if (!asJson) console.log(`${ok ? 'PASS' : 'FAIL'}  ${id}${detail ? `  (${detail})` : ''}`);
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.log(JSON.stringify({ schema: 'bridge.ws-e2e/1', verdict: 'SKIP', reason: '缺 bb-daemon' }));
  process.exit(2);
}

const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'ws-e2e-'));
const port = await new Promise((resolve, reject) => {
  const server = net.createServer();
  server.on('error', reject);
  server.listen(0, '127.0.0.1', () => {
    const { port } = server.address();
    server.close(() => resolve(port));
  });
});
const proc = spawn(DAEMON, [...ROLE_ARGS, '--port', String(port)], {
  cwd: ROOT,
  env: { ...process.env, BB_HOME_RS: home },
  stdio: ['ignore', 'ignore', 'pipe'],
});
let daemonErr = '';
proc.stderr.on('data', (chunk) => {
  daemonErr += String(chunk);
});

let token = null;
for (let i = 0; i < 100 && !token; i += 1) {
  await sleep(100);
  try {
    token = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')).token;
  } catch {
    /* 还没起来 */
  }
}

function rpc(method, params = {}) {
  return new Promise((resolve) => {
    const payload = JSON.stringify({ method, params });
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        method: 'POST',
        path: '/rpc',
        timeout: 15000,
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
            resolve({ error: { code: 'BAD_JSON', message: text.slice(0, 120) } });
          }
        });
      },
    );
    req.on('error', (error) => resolve({ error: { code: 'CLIENT', message: String(error.message) } }));
    req.write(payload);
    req.end();
  });
}

/** 客户端帧（必须带掩码，RFC 6455 §5.3）。 */
function clientFrame(opcode, payload) {
  const mask = crypto.randomBytes(4);
  const body = Buffer.from(payload);
  const header = [0x80 | opcode];
  if (body.length < 126) header.push(0x80 | body.length);
  else {
    // 126 表示后随 16 位长度；注意此时头部是 4 字节，掩码/负载偏移不同于短帧。
    header.push(0x80 | 126, (body.length >> 8) & 0xff, body.length & 0xff);
  }
  const head = Buffer.from(header);
  const out = Buffer.concat([head, mask, Buffer.alloc(body.length)]);
  const payloadOffset = head.length + 4;
  for (let index = 0; index < body.length; index += 1) {
    out[payloadOffset + index] = body[index] ^ mask[index % 4];
  }
  return out;
}

function decodeServerFrames(buffer) {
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

/** 只完成握手、不发 hello 的连接（用于验证 4008 hello 超时）。 */
async function silentWs(targetPort) {
  const silent = net.connect(targetPort, '127.0.0.1');
  let buffer = Buffer.alloc(0);
  silent.on('data', (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
  });
  silent.on('error', () => {});
  await new Promise((resolve) => silent.on('connect', resolve));
  const key = crypto.randomBytes(16).toString('base64');
  silent.write(
    `GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${targetPort}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
  );
  return { socket: silent, received: () => buffer };
}
const socket = net.connect(port, '127.0.0.1');
let handshakeOk = false;
let acceptHeader = '';
let rest = Buffer.alloc(0);
const pendingFrames = [];
const waiters = [];
/** 模拟扩展收到的命令记录，便于断言参数。 */
const receivedCalls = [];

function respondToCall(message) {
  receivedCalls.push(message);
  if (process.env.WS_E2E_DEBUG) console.error(`[mock] call method=${message.method} id=${message.id}`);
  const id = String(message.id); // 真实扩展的 normalizeId 会把 id 转成字符串回传
  // 0.4.5 产品扩展方言：响应帧是 {type:'res'}；daemon 的 session.start 是本地编排，
  // 对扩展发的是 window.newAgent（不是 session.start）。
  if (message.method === 'window.newAgent') {
    socket.write(
      clientFrame(
        0x1,
        JSON.stringify({ type: 'res', id, ok: true, result: { tabId: 7, windowId: 1, url: 'about:blank', title: 'mock' } }),
      ),
    );
    return;
  }
  if (message.method === 'click') {
    socket.write(clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: true, result: { ok: true, points: 1 } })));
    return;
  }
  if (message.method === 'observe') {
    // 结果透传：把 daemon 送来的 params 原样带回，证明参数往返无损
    socket.write(
      clientFrame(
        0x1,
        JSON.stringify({ type: 'res', id, ok: true, result: { text: 'mock-observation', refs: 3, echo: message.params } }),
      ),
    );
    return;
  }
  if (message.method === 'tab.list') {
    // 兼容方言：TS 扩展回 call-res；daemon 必须也认
    socket.write(
      clientFrame(
        0x1,
        JSON.stringify({ type: 'call-res', id, ok: true, result: { tabs: [{ tabId: 7, active: true }] } }),
      ),
    );
    return;
  }
  if (message.method === 'extract') {
    // 错误透传：扩展返回的业务错误码必须原样回到 RPC 层
    socket.write(
      clientFrame(
        0x1,
        JSON.stringify({ type: 'res', id, ok: false, error: { code: 'E_NOT_FOUND', message: 'mock: 没有可提取的表格' } }),
      ),
    );
    return;
  }
  if (message.method === 'network.list') {
    // 不回应：用于验证 daemon 的超时路径（timeoutMs 生效）
    return;
  }
  socket.write(
    clientFrame(0x1, JSON.stringify({ type: 'res', id, ok: false, error: { code: 'E_INTERNAL', message: 'mock 未实现' } })),
  );
}

socket.on('data', (chunk) => {
  if (!handshakeOk) {
    const text = chunk.toString('latin1');
    const end = text.indexOf('\r\n\r\n');
    if (end < 0) return;
    const head = text.slice(0, end);
    acceptHeader = (head.match(/sec-websocket-accept:\s*(\S+)/i) || [])[1] || '';
    handshakeOk = true;
    rest = chunk.slice(Buffer.byteLength(text.slice(0, end + 4), 'latin1'));
  } else {
    rest = Buffer.concat([rest, chunk]);
  }
  const decoded = decodeServerFrames(rest);
  rest = decoded.rest;
  for (const frame of decoded.frames) {
    if (frame.opcode === 0x1) {
      try {
        const message = JSON.parse(frame.payload.toString('utf8'));
        if (message.type === 'cmd') {
          respondToCall(message);
          continue;
        }
      } catch {
        /* 非 JSON 帧忽略 */
      }
    }
    pendingFrames.push(frame);
    while (waiters.length && pendingFrames.length) waiters.shift()(pendingFrames.shift());
  }
});

const nextFrame = (timeoutMs = 5000) =>
  new Promise((resolve, reject) => {
    if (pendingFrames.length) return resolve(pendingFrames.shift());
    const timer = setTimeout(() => reject(new Error('等待帧超时')), timeoutMs);
    waiters.push((frame) => {
      clearTimeout(timer);
      resolve(frame);
    });
  });

try {
  await new Promise((resolve) => socket.on('connect', resolve));
  const key = crypto.randomBytes(16).toString('base64');
  socket.write(
    `GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
  );
  const deadline = Date.now() + 5000;
  while (!handshakeOk && Date.now() < deadline) await sleep(50);

  const expectedAccept = crypto
    .createHash('sha1')
    .update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11')
    .digest('base64');
  record('ws-handshake', handshakeOk && acceptHeader === expectedAccept, `accept=${acceptHeader.slice(0, 10)}…`);

  socket.write(clientFrame(0x1, JSON.stringify({ type: 'hello', protocol: '2.0', browserId: 'ws-e2e', browser: 'chrome' })));
  const ack = JSON.parse((await nextFrame()).payload.toString('utf8'));
  record('hello-ack', ack.type === 'hello-ack' && ack.instanceId === 'ws-e2e' && ack.protocol === '2.0', ack.type);

  const browsersOpen = await rpc('browsers');
  record('browsers-lists-instance', (browsersOpen.result?.browsers?.length ?? 0) === 1);

  socket.write(clientFrame(0x1, JSON.stringify({ type: 'ping' })));
  const pong = JSON.parse((await nextFrame()).payload.toString('utf8'));
  record('ping-pong', pong.type === 'pong');

  // session.start：daemon 本地编排（扩展开窗），不发 session.start 给扩展
  const started = await rpc('session.start', {});
  const sessionId = started.result?.sessionId;
  record(
    'forward-session-start',
    started.ok === true
      && typeof sessionId === 'string'
      && receivedCalls.some((call) => call.method === 'window.newAgent')
      && !receivedCalls.some((call) => call.method === 'session.start'),
    `sessionId=${sessionId ?? started.error?.code}`,
  );

  // 带会话的 click：daemon 必须把 session 解析成 tabId 注入后再转发
  const clicked = await rpc('click', { ref: '@e1', session: sessionId });
  record(
    'forward-click-with-session',
    clicked.ok === true
      && receivedCalls.some((call) => call.method === 'click' && call.params?.session === sessionId && call.params?.tabId === 7),
    clicked.error?.code ?? 'ok',
  );

  // 未知会话 → E_NO_SESSION（不落到扩展）
  const unknown = await rpc('click', { ref: '@e1', session: 's-unknown' });
  record('unknown-session-rejected', unknown.error?.code === 'E_NO_SESSION', unknown.error?.code);

  // 结果 + 参数往返：observe 带回 echo（daemon 送来的 params 原样返回）
  const observed = await rpc('observe', { session: sessionId, probeHover: true });
  record(
    'forward-result-roundtrip',
    observed.ok === true
      && observed.result?.text === 'mock-observation'
      && observed.result?.echo?.session === sessionId
      && observed.result?.echo?.tabId === 7
      && observed.result?.echo?.probeHover === true,
    `refs=${observed.result?.refs ?? observed.error?.code}`,
  );

  // instance 归属（无 session）：路由到任一实例
  const tabs = await rpc('tab.list', {});
  record('forward-instance-scope', tabs.ok === true && Array.isArray(tabs.result?.tabs), tabs.error?.code ?? 'ok');

  // 扩展业务错误透传：E_NOT_FOUND 必须原样回到 RPC 层
  const extracted = await rpc('extract', { session: sessionId });
  record('forward-error-passthrough', extracted.error?.code === 'E_NOT_FOUND', extracted.error?.code);

  // 超时：mock 故意不回 network.list，daemon 按 timeoutMs 返回 E_TIMEOUT
  const timedOut = await rpc('network.list', { session: sessionId, timeoutMs: 400 });
  record('forward-timeout', timedOut.error?.code === 'E_TIMEOUT', timedOut.error?.code);

  // hello 超时：连接后不发 hello，5s 内应收到 4008 close（与 Node 一致）
  {
    const silent = await silentWs(port);
    await sleep(150);
    const started = Date.now();
    let code = null;
    while (Date.now() - started < 8000) {
      const text = silent.received().toString('latin1');
      const bodyStart = text.indexOf('\r\n\r\n');
      if (bodyStart >= 0) {
        const frame = silent.received().slice(bodyStart + 4);
        if (frame.length >= 4 && (frame[0] & 0x0f) === 0x8) {
          code = frame.readUInt16BE(2);
          break;
        }
      }
      await sleep(100);
    }
    record('hello-timeout-close', code === 4008, `close=${code}`);
    silent.socket.destroy();
  }

  socket.write(clientFrame(0x8, Buffer.from([0x03, 0xe9])));
  await sleep(300);
  const browsersClosed = await rpc('browsers');
  record('unregister-on-close', (browsersClosed.result?.browsers?.length ?? 0) === 0);
} catch (error) {
  record('ws-e2e', false, String(error && error.message));
} finally {
  try {
    await rpc('daemon.stop');
  } catch {
    /* 忽略 */
  }
  await sleep(300);
  if (proc.exitCode === null) proc.kill();
  socket.destroy();
  fs.rmSync(home, { recursive: true, force: true });
}

const failed = checks.filter((check) => !check.ok);
const report = {
  schema: 'bridge.ws-e2e/1',
  verdict: failed.length ? 'FAIL' : 'PASS',
  total: checks.length,
  passed: checks.length - failed.length,
  checks,
  daemonStderrTail: daemonErr.slice(-300),
};
if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
else console.log(`\nRESULT: ${report.verdict}（PASS ${report.passed}/${report.total}）`);
process.exitCode = failed.length ? 1 : 0;
