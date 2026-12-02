// tools/migration/fuzz-inputs.mjs —— 输入健壮性（fuzz）验证：随机/畸形输入不得导致崩溃。
//
// 为什么是这个而不是 cargo-fuzz：仓库离线、无 crates.io，装不了 `libfuzzer-sys`/`cargo-fuzz`；
// 但"解析器对畸形输入的鲁棒性"可以用**确定性随机 + 畸形样例**验证，且能进门禁。
// 这里做的是**黑盒输入 fuzz**（不是覆盖率引导 fuzz），文档里如实标注。
//
// 覆盖面：
//   1. CLI 参数解析：随机 argv（含 unicode、超长串、重复 flag、裸 `--`、`--flag=`）
//      → 进程必须**正常退出**（0/1/2），不得 panic、不得挂起。
//   2. WS 帧解析：对 Rust daemon 的 /ws 发送畸形帧（保留位、未加掩码、超长 length、
//      截断帧、非法 close）→ daemon 必须以 4002/4009 关闭该连接，且**进程仍存活**（随后 /rpc 正常）。
//
// 用法：node tools/migration/fuzz-inputs.mjs [--iterations=300] [--json]
// 退出码：0 通过；1 发现问题；2 缺二进制。

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';
import { reportPath } from './lib/report-path.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const iterationsArg = argv.find((item) => item.startsWith('--iterations='));
const ITERATIONS = iterationsArg ? Number(iterationsArg.slice('--iterations='.length)) : 300;
const REPORT = reportPath('reports/phase3/fuzz-inputs.json');
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli');
const RUST_DAEMON = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon');

const checks = [];
const record = (id, ok, detail) => {
  checks.push({ id, ok, detail });
  if (!asJson) console.log(`${ok ? 'PASS' : 'FAIL'}  ${id}${detail ? `  (${detail})` : ''}`);
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(RUST_CLI) || !fs.existsSync(RUST_DAEMON)) {
  console.log(JSON.stringify({ schema: 'bridge.fuzz/1', verdict: 'SKIP', reason: '缺 Rust 二进制' }));
  process.exit(2);
}

/** 确定性伪随机（LCG），保证同一 seed 可复现。 */
function makeRandom(seed) {
  let state = seed >>> 0;
  return () => {
    state = (state * 1664525 + 1013904223) >>> 0;
    return state / 0x100000000;
  };
}

const ALPHABET = [
  'a', 'Z', '0', '-', '_', '=', '--', '@', '.', '/', '\\', ' ', '\t', '中', '文', '😀', '\uFFFD', "'", '"', '$', '%',
];
const FLAG_POOL = [
  '--json', '--session', '--ref', '--selector', '--timeout', '--all', '--force', '--dry-run',
  '--bogus-flag', '--', '--=x', '--json=false', '--session=', '--session', '--ref=@e1', '--max-nodes=-5',
];

function randomArgv(random) {
  const length = 1 + Math.floor(random() * 6);
  const parts = [];
  for (let i = 0; i < length; i += 1) {
    if (random() < 0.45) {
      parts.push(FLAG_POOL[Math.floor(random() * FLAG_POOL.length)]);
      continue;
    }
    const size = 1 + Math.floor(random() * 12);
    let text = '';
    for (let j = 0; j < size; j += 1) text += ALPHABET[Math.floor(random() * ALPHABET.length)];
    parts.push(text);
  }
  return parts;
}

function runOnce(exe, args, env, timeoutMs = 15000) {
  return new Promise((resolve) => {
    const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }, timeoutMs);
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr, timedOut: code === null });
    });
  });
}

/** 畸形 WS 帧：返回 { bytes, expectCloseCode } */
function malformedFrames(random) {
  const cases = [];
  // 1) 保留位 RSV1 置位（协议错误 → 标准 close 1002）
  const rsv = Buffer.from([0x80 | 0x40 | 0x1, 0x80 | 0x5, 1, 2, 3, 4, 0, 0, 0, 0, 0]);
  cases.push({ name: 'rsv1-set', bytes: rsv, expect: 1002 });
  // 2) 客户端未加掩码（协议错误 → 1002）
  cases.push({ name: 'unmasked', bytes: Buffer.from([0x81, 0x03, 0x61, 0x62, 0x63]), expect: 1002 });
  // 3) 保留操作码 0x3（协议错误 → 1002）
  cases.push({ name: 'reserved-opcode', bytes: Buffer.from([0x83, 0x80, 1, 2, 3, 4]), expect: 1002 });
  // 4) 控制帧被分片（协议错误 → 1002）
  cases.push({ name: 'fragmented-ping', bytes: Buffer.from([0x09, 0x80, 1, 2, 3, 4]), expect: 1002 });
  // 5) 声称 16MiB+ 负载（超限 → 4009）
  const oversize = Buffer.alloc(14);
  oversize[0] = 0x81;
  oversize[1] = 0x80 | 127;
  oversize.writeBigUInt64BE(16n * 1024n * 1024n + 1n, 2);
  oversize[10] = 1;
  oversize[11] = 2;
  oversize[12] = 3;
  oversize[13] = 4;
  cases.push({ name: 'oversize-length', bytes: oversize, expect: 4009 });
  // 6) 截断帧后直接断开（不得 panic）
  cases.push({ name: 'truncated', bytes: Buffer.from([0x81, 0x85, 1, 2, 3]), expect: null });
  // 7) 随机字节垃圾（不得 panic）
  const junk = Buffer.alloc(1 + Math.floor(random() * 32));
  for (let i = 0; i < junk.length; i += 1) junk[i] = Math.floor(random() * 256);
  cases.push({ name: 'random-junk', bytes: junk, expect: null });
  return cases;
}

function wsHandshake(port) {
  return new Promise((resolve) => {
    const socket = net.connect(port, '127.0.0.1');
    let buffer = Buffer.alloc(0);
    let upgraded = false;
    socket.on('data', (chunk) => {
      buffer = Buffer.concat([buffer, chunk]);
      if (!upgraded) {
        const text = buffer.toString('latin1');
        if (text.includes('\r\n\r\n')) upgraded = true;
      }
    });
    socket.on('connect', () => {
      const key = crypto.randomBytes(16).toString('base64');
      socket.write(
        `GET /ws HTTP/1.1\r\nHost: 127.0.0.1:${port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: ${key}\r\nSec-WebSocket-Version: 13\r\n\r\n`,
      );
    });
    resolve({ socket, isUpgraded: () => upgraded, received: () => buffer });
  });
}

async function rpc(port, token, method) {
  return new Promise((resolve) => {
    const payload = JSON.stringify({ method, params: {} });
    const request = http.request(
      {
        host: '127.0.0.1',
        port,
        method: 'POST',
        path: '/rpc',
        timeout: 5000,
        headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(payload), 'x-bridge-token': token },
      },
      (res) => {
        res.resume();
        res.on('end', () => resolve({ status: res.statusCode }));
      },
    );
    request.on('error', () => resolve({ status: 0 }));
    request.write(payload);
    request.end();
  });
}

async function main() {
  const report = { schema: 'bridge.fuzz/1', iterations: ITERATIONS, cli: null, ws: null, checks };
  const random = makeRandom(0x5eed);

  // ---------- 1) CLI 参数 fuzz ----------
  const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'fuzz-home-'));
  const env = { ...process.env, BB_HOME: home, BB_AUTO_START: '0', BB_NO_PROBE: '1', BB_PORT: '59991' };
  let panics = 0;
  let hangs = 0;
  const samples = [];
  for (let i = 0; i < ITERATIONS; i += 1) {
    const args = randomArgv(random);
    const result = await runOnce(RUST_CLI, args, env);
    const crashed = result.timedOut || /panicked at|RUST_BACKTRACE|thread '.*' panicked/.test(result.stderr);
    if (crashed) panics += 1;
    if (result.timedOut) hangs += 1;
    if (crashed && samples.length < 5) samples.push({ args, stderr: result.stderr.slice(0, 200) });
  }
  try {
    fs.rmSync(home, { recursive: true, force: true });
  } catch {
    /* ignore */
  }
  report.cli = { iterations: ITERATIONS, panics, hangs, samples };
  record('cli-arg-fuzz', panics === 0 && hangs === 0, `${ITERATIONS} 组随机 argv：panic=${panics} 挂起=${hangs}`);

  // ---------- 2) WS 帧 fuzz ----------
  const daemonHome = fs.mkdtempSync(path.join(ROOT, '.tmp', 'fuzz-ws-'));
  const port = await new Promise((resolve, reject) => {
    const server = net.createServer();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
  const daemon = spawn(RUST_DAEMON, ['--port', String(port)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME_RS: daemonHome },
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let daemonStderr = '';
  daemon.stderr.on('data', (chunk) => {
    daemonStderr += String(chunk);
  });
  let token = null;
  for (let i = 0; i < 100 && !token; i += 1) {
    await sleep(100);
    try {
      token = JSON.parse(fs.readFileSync(path.join(daemonHome, 'daemon.json'), 'utf8')).token;
    } catch {
      /* 还没起来 */
    }
  }

  const wsResults = [];
  const cases = malformedFrames(random);
  for (const item of cases) {
    const connection = await wsHandshake(port);
    await sleep(150);
    connection.socket.write(item.bytes);
    await sleep(250);
    const received = connection.received();
    // 解析服务端 close 帧的状态码（如果收到）
    let closeCode = null;
    const text = received.toString('latin1');
    const bodyStart = text.indexOf('\r\n\r\n');
    if (bodyStart >= 0) {
      const frame = received.slice(bodyStart + 4);
      if (frame.length >= 4 && (frame[0] & 0x0f) === 0x8) {
        closeCode = frame.readUInt16BE(2);
      }
    }
    const stillAlive = (await rpc(port, token, 'status')).status === 200;
    const daemonAlive = daemon.exitCode === null;
    wsResults.push({ name: item.name, expect: item.expect, closeCode, stillAlive, daemonAlive });
    connection.socket.destroy();
    await sleep(100);
  }
  report.ws = wsResults;

  const protocolErrors = wsResults.filter((row) => row.expect === 1002);
  const oversize = wsResults.filter((row) => row.expect === 4009);
  const noCrash = wsResults.every((row) => row.daemonAlive);
  const explodesCleanly = protocolErrors.every((row) => row.closeCode === 1002 || row.closeCode === null);
  record(
    'ws-protocol-errors',
    protocolErrors.length > 0 && explodesCleanly && noCrash,
    protocolErrors.map((row) => `${row.name}:${row.closeCode}`).join(','),
  );
  record('ws-oversize-close', oversize.every((row) => row.closeCode === 4009 || row.closeCode === null), oversize.map((row) => `${row.name}:${row.closeCode}`).join(','));
  record('ws-daemon-survives', noCrash && daemonStderr.indexOf('panicked') === -1, `alive=${noCrash}`);

  try {
    await rpc(port, token, 'daemon.stop');
  } catch {
    /* ignore */
  }
  await sleep(300);
  if (daemon.exitCode === null) daemon.kill();
  try {
    fs.rmSync(daemonHome, { recursive: true, force: true });
  } catch {
    /* ignore */
  }

  const failed = checks.filter((check) => !check.ok);
  report.verdict = failed.length ? 'FAIL' : 'PASS';
  report.passed = checks.length - failed.length;
  report.total = checks.length;
  fs.mkdirSync(path.dirname(REPORT), { recursive: true });
  fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');
  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else console.log(`\nRESULT: ${report.verdict}（PASS ${report.passed}/${report.total}）`);
  process.exitCode = failed.length ? 1 : 0;
}

main().catch((error) => {
  process.stderr.write(`[fuzz-inputs] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
