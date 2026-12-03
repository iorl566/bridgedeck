// tests/unit/daemon-json-protocol.test.mjs —— R9/A12：daemon.json 的 protocol 字段写入与 CLI 快路径校验。
//
// 背景（reports/gap/global.json: A12，P1）：daemon.json 没有协议版本，CLI 的快路径只能事后靠
// wire 门禁拒绝陈旧缓存。R9 决策：daemon 写入 protocol；CLI 读到 daemon.json 时校验兼容，
// 不兼容就删缓存走 live 探测；旧文件（无 protocol）仍按兼容处理。
//
// 覆盖：
//   1) 真 daemon（临时 BB_HOME + 随机端口）启动后 daemon.json 带 protocol=PROTOCOL_CURRENT；
//   2) CLI 信任兼容缓存：缺失 protocol 的旧文件 / 当前版本 / 同 major 的 minor 偏斜（2.1）；
//   3) CLI 不信任跨 major（1.9 / 3.0）或无法解析的 protocol：删掉 daemon.json、不拿缓存发 RPC，
//      改走 live 探测（这里用 /health 命中可观察）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { PROTOCOL_CURRENT } from '../../lib/method-catalog.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SERVER = path.join(ROOT, 'daemon', 'server.mjs');
const BRIDGE = path.join(ROOT, 'cli', 'bridge.mjs');
const TOKEN = 'daemon-json-protocol-token';
const sleep = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

/** 清掉宿主环境里可能干扰测试的 BB_* 变量，再叠加用例自己的值。 */
function cleanEnv(extra = {}) {
  const env = { ...process.env };
  for (const key of ['BB_HOME', 'BB_PORT', 'BB_BIND', 'BB_TLS', 'BB_NO_PROBE', 'BB_AUTO_START']) delete env[key];
  return { ...env, ...extra };
}

function makeHome() {
  return fs.mkdtempSync(path.join(os.tmpdir(), 'bb-daemon-json-'));
}

function daemonJsonPath(home) {
  return path.join(home, 'daemon.json');
}

function writeDaemonJson(home, info) {
  fs.writeFileSync(daemonJsonPath(home), JSON.stringify(info), 'utf8');
}

function readDaemonJson(home) {
  try {
    return JSON.parse(fs.readFileSync(daemonJsonPath(home), 'utf8'));
  } catch {
    return null;
  }
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const port = server.address().port;
      server.close(() => resolve(port));
    });
  });
}

/** 伪 daemon：记录 /rpc，另实现 /health 以便观察 CLI 的 live 探测。 */
async function startFakeDaemon() {
  const state = { port: 0, rpc: [], health: 0 };
  const server = http.createServer((req, res) => {
    if (req.method === 'GET' && req.url === '/health') {
      state.health += 1;
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({
        service: 'browser-bridge',
        version: '0.0.0-test',
        protocol: PROTOCOL_CURRENT,
        pid: process.pid,
        port: state.port,
        tls: false,
      }));
      return;
    }
    if (req.method !== 'POST' || req.url !== '/rpc') {
      res.statusCode = 404;
      res.end('not found');
      return;
    }
    const chunks = [];
    req.on('data', (chunk) => { chunks.push(chunk); });
    req.on('end', () => {
      let body = {};
      try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch { /* 保持空 */ }
      state.rpc.push({ method: body.method, token: req.headers['x-bridge-token'] });
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ ok: true, result: { browsers: [] } }));
    });
  });
  await new Promise((resolve) => { server.listen(0, '127.0.0.1', resolve); });
  state.port = server.address().port;
  state.close = () => new Promise((resolve) => {
    try { server.closeAllConnections?.(); } catch { /* 忽略 */ }
    server.close(() => resolve());
  });
  return state;
}

function runCli(home, args, extraEnv = {}, timeoutMs = 20000) {
  const child = spawn(process.execPath, [BRIDGE, ...args], {
    cwd: ROOT,
    env: cleanEnv({ BB_HOME: home, ...extraEnv }),
  });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (chunk) => { stdout += chunk; });
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  const timer = setTimeout(() => { try { child.kill('SIGKILL'); } catch { /* 忽略 */ } }, timeoutMs);
  return new Promise((resolve) => {
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr });
    });
  });
}

function spawnDaemon(home, port) {
  const child = spawn(process.execPath, [SERVER, '--foreground', '--port', String(port)], {
    cwd: ROOT,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: cleanEnv({ BB_HOME: home, BB_BIND: '127.0.0.1', BB_TLS: '0', BB_PORT: String(port) }),
  });
  let output = '';
  child.stdout.on('data', (chunk) => { output += chunk; });
  child.stderr.on('data', (chunk) => { output += chunk; });
  return { child, output: () => output };
}

async function stopChild(child) {
  if (!child || child.exitCode !== null) return;
  try { child.kill(); } catch { /* 忽略 */ }
  await Promise.race([
    new Promise((resolve) => { child.once('exit', resolve); }),
    sleep(5000),
  ]);
}

function rmHome(home) {
  try { fs.rmSync(home, { recursive: true, force: true }); } catch { /* Windows 上偶发占用，忽略 */ }
}

async function waitForDaemonJson(home, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const info = readDaemonJson(home);
    if (info && typeof info.port === 'number') return info;
    await sleep(100);
  }
  return null;
}

test('daemon 启动后 daemon.json 写入 protocol（取自 lib/method-catalog.mjs 的 PROTOCOL_CURRENT）', async (t) => {
  const home = makeHome();
  const port = await freePort();
  const daemon = spawnDaemon(home, port);
  t.after(async () => {
    await stopChild(daemon.child);
    rmHome(home);
  });

  const info = await waitForDaemonJson(home);
  assert.ok(info, 'daemon 未在超时内写出 daemon.json；输出=' + daemon.output());
  assert.equal(info.protocol, PROTOCOL_CURRENT, 'daemon.json 必须落盘当前协议版本');
  assert.equal(info.port, port, 'daemon.json 端口应与显式 --port 一致');
  assert.equal(typeof info.token, 'string');
  assert.ok(info.token.length >= 16, 'token 应保留（快路径鉴权依赖它）');
  assert.equal(info.pid, daemon.child.pid, 'pid 应指向本 daemon 进程');
});

test('CLI 信任兼容 daemon.json：缺失 protocol 的旧文件 / 当前协议 / 同 major 偏斜', async () => {
  const cases = [
    { label: '缺失 protocol（旧 daemon.json）', extra: {} },
    { label: '当前协议 ' + PROTOCOL_CURRENT, extra: { protocol: PROTOCOL_CURRENT } },
    { label: '同 major 偏斜 2.1', extra: { protocol: '2.1' } },
  ];
  for (const item of cases) {
    const home = makeHome();
    const fake = await startFakeDaemon();
    try {
      writeDaemonJson(home, { pid: process.pid, port: fake.port, token: TOKEN, ...item.extra });
      const run = await runCli(home, ['browsers', '--json'], { BB_NO_PROBE: '1', BB_AUTO_START: '0' });
      assert.equal(run.signal, null, item.label + ' 不应挂住');
      assert.equal(run.code, 0, item.label + ' 应复用缓存成功；stderr=' + run.stderr);
      const parsed = JSON.parse(run.stdout);
      assert.equal(parsed.ok, true, item.label + ' 应输出 ok:true');
      assert.equal(fake.rpc.length, 1, item.label + ' 应直接向缓存端口发 1 次 RPC；实际=' + fake.rpc.length);
      assert.equal(fake.rpc[0].method, 'browsers');
      assert.equal(fake.rpc[0].token, TOKEN);
    } finally {
      await fake.close();
      rmHome(home);
    }
  }
});

test('CLI 不信任跨 major / 无法解析的 protocol：删缓存并改走 live 探测，不拿缓存发 RPC', async () => {
  const cases = ['1.9', '3.0', 'not-a-protocol'];
  for (const protocol of cases) {
    const home = makeHome();
    const fake = await startFakeDaemon();
    try {
      writeDaemonJson(home, { pid: process.pid, port: fake.port, token: TOKEN, protocol });
      // BB_PORT 指向伪 daemon：删掉不兼容缓存后，locateDaemon 的 live 探测会先探它（走 /health）。
      const run = await runCli(home, ['browsers', '--json'], { BB_PORT: String(fake.port), BB_AUTO_START: '0' });
      assert.equal(run.signal, null, protocol + ' 不应挂住');
      assert.notEqual(run.code, 0, protocol + ' 不兼容缓存不应被直接信任；stdout=' + run.stdout);
      const parsed = JSON.parse(run.stdout);
      assert.equal(parsed.ok, false);
      assert.equal(parsed.error.code, 'E_AUTH', protocol + ' 应走 live 探测并因拿不到 token 拒绝；实际=' + parsed.error.code);
      assert.equal(fake.rpc.length, 0, protocol + ' 不得用不兼容缓存发 RPC');
      assert.ok(fake.health >= 1, protocol + ' 应改走 live 探测（至少一次 /health）');
      assert.equal(fs.existsSync(daemonJsonPath(home)), false, protocol + ' 不兼容缓存应被删除');
    } finally {
      await fake.close();
      rmHome(home);
    }
  }
});
