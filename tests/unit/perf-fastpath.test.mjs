// tests/unit/perf-fastpath.test.mjs —— CLI 快路径的传输与退出契约。
//
// 覆盖 reports/gap/perf.json 的三条 P0/P1，以及 R7 的内联 net 快路径：
//   perf-fastpath-fetch-vs-http（node:http 取代 fetch）
//   perf-fastpath-no-explicit-exit（同步写完再 exit）
//   perf-fastpath-inline-net（不再动态 import rpc-http.mjs；Content-Length 收包；失败回退 main.mjs）
//   （warm 段由 tools/perf-0.4.5.mjs 自身的 finally 保证，见该文件）
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { pathToFileURL } from 'node:url';

import { postRpcJson } from '../../cli/lib/rpc-http.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const BRIDGE_PATH = path.join(ROOT, 'cli', 'bridge.mjs');
const BRIDGE_SOURCE = fs.readFileSync(BRIDGE_PATH, 'utf8');
const RPC_HTTP_PATH = path.join(ROOT, 'cli', 'lib', 'rpc-http.mjs');
const RPC_HTTP_URL = pathToFileURL(RPC_HTTP_PATH).href;
const TOKEN = 'perf-fastpath-token';

/**
 * 起一个伪 /rpc：校验 x-bridge-token，返回 { ok:true, result }；
 * 通过 method 触发超时 / 非 JSON / 500 / ok:false 分支。
 */
async function startFakeRpcServer() {
  const sockets = new Set();
  const server = http.createServer((req, res) => {
    if (req.method !== 'POST' || req.url !== '/rpc') {
      res.statusCode = 404;
      res.end('not found');
      return;
    }
    if (req.headers['x-bridge-token'] !== TOKEN) {
      res.statusCode = 401;
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({ ok: false, error: { code: 'E_AUTH', message: 'bad token' } }));
      return;
    }
    const chunks = [];
    req.on('data', (chunk) => { chunks.push(chunk); });
    req.on('end', () => {
      let body = {};
      try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch { /* 保持空 */ }
      if (body.method === 'slow') {
        // 故意不响应：等客户端超时后 destroy。
        return;
      }
      if (body.method === 'bad-json') {
        res.setHeader('content-type', 'text/plain');
        res.end('this is not json');
        return;
      }
      if (body.method === 'http-500') {
        res.statusCode = 500;
        res.setHeader('content-type', 'application/json');
        res.end(JSON.stringify({ ok: false, error: { code: 'E_BOOM' } }));
        return;
      }
      if (body.method === 'not-ok') {
        res.setHeader('content-type', 'application/json');
        res.end(JSON.stringify({ ok: false, error: { code: 'E_NOPE' } }));
        return;
      }
      res.setHeader('content-type', 'application/json');
      res.end(JSON.stringify({
        ok: true,
        result: { service: 'fake-bridge', method: body.method, params: body.params },
      }));
    });
  });
  server.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
  });
  await new Promise((resolve) => { server.listen(0, '127.0.0.1', resolve); });
  return {
    port: server.address().port,
    close: () => new Promise((resolve) => {
      for (const socket of sockets) socket.destroy();
      server.close(() => resolve());
    }),
  };
}

/**
 * 伪 daemon：记录每个 /rpc 请求（method/url/headers/body），响应由 handler 决定；
 * 这样能直接验证 bridge.mjs 快路径发出的报文，以及失败时是否回退 main.mjs。
 */
async function startFakeDaemon(handler) {
  const requests = [];
  const sockets = new Set();
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (chunk) => { chunks.push(chunk); });
    req.on('end', () => {
      const raw = Buffer.concat(chunks);
      let json = null;
      try { json = JSON.parse(raw.toString('utf8')); } catch { json = null; }
      const entry = { method: req.method, url: req.url, headers: req.headers, body: json, bytes: raw.length };
      requests.push(entry);
      try { handler({ req, res, entry }); } catch { /* 测试用伪服务器，忽略 */ }
    });
    req.on('error', () => { /* 客户端可能已 destroy */ });
    res.on('error', () => { /* 忽略 */ });
  });
  server.on('connection', (socket) => {
    sockets.add(socket);
    socket.on('close', () => sockets.delete(socket));
  });
  await new Promise((resolve) => { server.listen(0, '127.0.0.1', resolve); });
  return {
    port: server.address().port,
    requests,
    close: () => new Promise((resolve) => {
      for (const socket of sockets) socket.destroy();
      server.close(() => resolve());
    }),
  };
}

/** 造一个临时 BB_HOME 并写 daemon.json（pid 用本进程，保证 main.mjs 认为 daemon 存活）。 */
function makeHome(port, token = TOKEN, extra = {}) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-fastpath-'));
  fs.writeFileSync(path.join(home, 'daemon.json'), JSON.stringify({ pid: process.pid, port, token, ...extra }));
  return home;
}

/** 异步跑 bridge CLI（同步 spawnSync 会阻塞本进程，伪 daemon 就无法应答）。 */
function runBridge({ home, args = ['status', '--json'], env = {}, timeoutMs = 20000 }) {
  const child = spawn(process.execPath, [BRIDGE_PATH, ...args], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_AUTO_START: '0', ...env },
  });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (chunk) => { stdout += chunk; });
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  const timer = setTimeout(() => { child.kill('SIGKILL'); }, timeoutMs);
  return new Promise((resolve) => {
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      resolve({ code, signal, stdout, stderr });
    });
  });
}

const jsonResponse = (payload, status = 200) => {
  const body = Buffer.from(JSON.stringify(payload), 'utf8');
  return { body, status };
};

test('postRpcJson 成功：带 token POST /rpc 并返回解析后的信封', async (t) => {
  const server = await startFakeRpcServer();
  t.after(() => server.close());
  const body = await postRpcJson({
    port: server.port,
    token: TOKEN,
    method: 'status',
    params: { view: 'default' },
    timeoutMs: 3000,
  });
  assert.equal(body.ok, true);
  assert.deepEqual(body.result, { service: 'fake-bridge', method: 'status', params: { view: 'default' } });
});

test('postRpcJson 鉴权失败/非 2xx → reject（err.status 可见）', async (t) => {
  const server = await startFakeRpcServer();
  t.after(() => server.close());
  await assert.rejects(
    postRpcJson({ port: server.port, token: 'wrong-token', method: 'status', timeoutMs: 3000 }),
    (err) => {
      assert.equal(err.code, 'E_RPC');
      assert.equal(err.status, 401);
      return true;
    },
  );
  await assert.rejects(
    postRpcJson({ port: server.port, token: TOKEN, method: 'http-500', timeoutMs: 3000 }),
    (err) => {
      assert.equal(err.code, 'E_RPC');
      assert.equal(err.status, 500);
      return true;
    },
  );
});

test('postRpcJson ok:false 也照常返回信封（由调用方决定回退）', async (t) => {
  const server = await startFakeRpcServer();
  t.after(() => server.close());
  const body = await postRpcJson({ port: server.port, token: TOKEN, method: 'not-ok', timeoutMs: 3000 });
  assert.equal(body.ok, false);
  assert.equal(body.error.code, 'E_NOPE');
});

test('postRpcJson 超时 → destroy 并 reject E_DAEMON_TIMEOUT', async (t) => {
  const server = await startFakeRpcServer();
  t.after(() => server.close());
  const started = Date.now();
  await assert.rejects(
    postRpcJson({ port: server.port, token: TOKEN, method: 'slow', timeoutMs: 150 }),
    (err) => {
      assert.equal(err.code, 'E_DAEMON_TIMEOUT');
      return true;
    },
  );
  // 必须是“到点就 reject”，而不是等服务器（服务器永不应答）。
  assert.ok(Date.now() - started < 3000, '超时应在 timeoutMs 附近触发');
});

test('postRpcJson 非 JSON 响应 → reject E_BAD_JSON', async (t) => {
  const server = await startFakeRpcServer();
  t.after(() => server.close());
  await assert.rejects(
    postRpcJson({ port: server.port, token: TOKEN, method: 'bad-json', timeoutMs: 3000 }),
    (err) => {
      assert.equal(err.code, 'E_BAD_JSON');
      assert.equal(err.text, 'this is not json');
      return true;
    },
  );
});

test('postRpcJson 不保留 keep-alive：条目进程能自然退出', async (t) => {
  const server = await startFakeRpcServer();
  t.after(() => server.close());
  // 子进程只发一次 RPC、写输出后什么事都不做（不 process.exit），必须自然退出。
  // 注意：必须用异步 spawn + await close —— spawnSync 会阻塞本进程事件循环，伪服务器就无法应答。
  const code = [
    `import { postRpcJson } from ${JSON.stringify(RPC_HTTP_URL)};`,
    'const body = await postRpcJson({ port: Number(process.argv[1]), token: ' + JSON.stringify(TOKEN) + ', method: "status", timeoutMs: 3000 });',
    "process.stdout.write(body.ok === true ? 'NATURAL_EXIT_OK' : 'UNEXPECTED_BODY');",
  ].join('\n');
  const child = spawn(process.execPath, ['--input-type=module', '-e', code, String(server.port)], { cwd: ROOT });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (chunk) => { stdout += chunk; });
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  const timer = setTimeout(() => { child.kill('SIGKILL'); }, 10000);
  const { code: exitCode, signal } = await new Promise((resolve) => {
    child.on('close', (exitCodeValue, signalValue) => {
      clearTimeout(timer);
      resolve({ code: exitCodeValue, signal: signalValue });
    });
  });
  assert.equal(signal, null, '子进程不应因挂住被 kill');
  assert.equal(exitCode, 0, `退出码应为 0，stderr=${stderr}`);
  assert.equal(stdout, 'NATURAL_EXIT_OK');
});

// ---------------------------------------------------------------------------
// R7 内联 net 快路径（cli/bridge.mjs 不再 import cli/lib/rpc-http.mjs）
// ---------------------------------------------------------------------------

test('快路径：status --json 直连 daemon.json，报文只有一次 POST /rpc 且 token/content-length 正确', async (t) => {
  const expectedResult = { service: 'fake-bridge', version: '0.0.0-test', browsers: [], sessions: [] };
  const server = await startFakeDaemon(({ res }) => {
    const { body, status } = jsonResponse({ ok: true, result: expectedResult }, 200);
    res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': body.length });
    res.end(body);
  });
  t.after(() => server.close());
  const home = makeHome(server.port);
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));

  const run = await runBridge({ home });
  assert.equal(run.signal, null);
  assert.equal(run.code, 0, `stderr=${run.stderr}`);
  // 输出必须是单行信封，且与 daemon 的 result 完全一致（不多包一层、不丢字段）。
  assert.equal(run.stdout, JSON.stringify({ ok: true, result: expectedResult }) + '\n');
  // 命中快路径：只发一次请求，参数固定 {method:'status', params:{}}。
  assert.equal(server.requests.length, 1);
  const [request] = server.requests;
  assert.equal(request.method, 'POST');
  assert.equal(request.url, '/rpc');
  assert.equal(request.headers['x-bridge-token'], TOKEN);
  assert.equal(request.headers['content-type'], 'application/json');
  assert.equal(Number(request.headers['content-length']), request.bytes);
  assert.deepEqual(request.body, { method: 'status', params: {} });
});

test('快路径：大响应（~2MB）按 content-length 收全，不截断也不回退', async (t) => {
  const blob = 'x'.repeat(2 * 1024 * 1024);
  const expectedResult = { service: 'fake-bridge', blob };
  const server = await startFakeDaemon(({ res }) => {
    const { body, status } = jsonResponse({ ok: true, result: expectedResult }, 200);
    res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': body.length });
    res.end(body);
  });
  t.after(() => server.close());
  const home = makeHome(server.port);
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));

  const run = await runBridge({ home });
  assert.equal(run.code, 0, `stderr=${run.stderr}`);
  assert.ok(run.stdout.length > blob.length, '大响应输出不能小于原始响应体');
  assert.equal(server.requests.length, 1, '命中快路径时不应再发第二次请求');
  const parsed = JSON.parse(run.stdout);
  assert.equal(parsed.ok, true);
  assert.equal(parsed.result.service, 'fake-bridge');
  assert.equal(parsed.result.blob.length, blob.length);
  assert.equal(parsed.result.blob, blob);
});

test('快路径：读满 content-length 即结束（对端 keep-alive 不挂住进程）', async (t) => {
  const expectedResult = { service: 'fake-bridge', keepAlive: true };
  const server = await startFakeDaemon(({ res }) => {
    const body = Buffer.from(JSON.stringify({ ok: true, result: expectedResult }), 'utf8');
    res.writeHead(200, { 'content-type': 'application/json; charset=utf-8', 'content-length': body.length });
    // 只写不 end：连接保持打开。快路径必须按 content-length 收齐后立即收工，不能等对端关连接。
    res.write(body);
  });
  t.after(() => server.close());
  const home = makeHome(server.port);
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));

  const started = Date.now();
  const run = await runBridge({ home, timeoutMs: 10000 });
  assert.equal(run.signal, null, '不应因等待连接关闭被 kill');
  assert.equal(run.code, 0, `stderr=${run.stderr}`);
  assert.ok(Date.now() - started < 5000, '读完 content-length 就应退出，不等 keep-alive');
  assert.equal(run.stdout, JSON.stringify({ ok: true, result: expectedResult }) + '\n');
  assert.equal(server.requests.length, 1);
});

test('失败回退：chunked 响应 → main.mjs 接手，输出语义不变', async (t) => {
  const expectedResult = { service: 'fake-bridge', marker: 'chunked' };
  const server = await startFakeDaemon(({ res }) => {
    // 不写 content-length，node 会按 chunked 发送 —— 内联快路径不支持，必须回退 main.mjs。
    res.writeHead(200, { 'content-type': 'application/json; charset=utf-8' });
    const text = JSON.stringify({ ok: true, result: expectedResult });
    res.write(text.slice(0, 10));
    res.end(text.slice(10));
  });
  t.after(() => server.close());
  const home = makeHome(server.port);
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));

  const run = await runBridge({ home });
  assert.equal(run.code, 0, `stderr=${run.stderr}`);
  const parsed = JSON.parse(run.stdout);
  assert.equal(parsed.ok, true);
  assert.deepEqual(parsed.result, expectedResult);
  assert.ok(server.requests.length >= 2, '快路径拒绝后应回退 main.mjs 再发一次请求');
});

test('失败回退：token 不对（401）→ main.mjs 接手，E_AUTH 语义不变', async (t) => {
  const server = await startFakeDaemon(({ res }) => {
    const { body, status } = jsonResponse({ ok: false, error: { code: 'E_AUTH', message: 'invalid token' } }, 401);
    res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'content-length': body.length });
    res.end(body);
  });
  t.after(() => server.close());
  const home = makeHome(server.port, 'wrong-token');
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));

  const run = await runBridge({ home });
  assert.notEqual(run.code, 0, '鉴权失败必须是非 0 退出');
  const parsed = JSON.parse(run.stdout);
  assert.equal(parsed.ok, false);
  assert.equal(parsed.error.code, 'E_AUTH');
  assert.ok(server.requests.length >= 2, '快路径拒绝后应回退 main.mjs 再发一次请求');
});

test('失败回退：没有 daemon.json → main.mjs 报 E_DAEMON（不崩溃、不挂住）', async (t) => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-fastpath-empty-'));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const run = await runBridge({ home });
  assert.equal(run.signal, null);
  assert.notEqual(run.code, 0);
  const parsed = JSON.parse(run.stdout);
  assert.equal(parsed.ok, false);
  assert.equal(parsed.error.code, 'E_DAEMON');
});

test('cli/bridge.mjs 快路径：内联 net 客户端 + 同步写出 + 失败回退 main.mjs', () => {
  assert.equal(/fetch\s*\(/.test(BRIDGE_SOURCE), false, '快路径不应再出现 fetch(');
  assert.equal(/AbortSignal\s*\.\s*timeout/.test(BRIDGE_SOURCE), false, '快路径不应再用 AbortSignal.timeout');
  assert.match(BRIDGE_SOURCE, /fs\.writeSync\(1,/, 'Windows 管道必须用 fs.writeSync(1, ...) 同步写出');
  assert.match(BRIDGE_SOURCE, /process\.exit\(0\)/, '写出后必须显式 process.exit(0)');
  assert.match(BRIDGE_SOURCE, /--version/, '--version 分支应保留');
  // 不再动态 import cli/lib/rpc-http.mjs（那会异步加载 node:http，实测约 +20–25ms）。
  assert.equal(/import\s*\(\s*['"][^'"]*rpc-http|from\s+['"][^'"]*rpc-http/.test(BRIDGE_SOURCE), false, '快路径不应再 import cli/lib/rpc-http.mjs');
  assert.match(BRIDGE_SOURCE, /node:net/, '快路径应使用 node:net 内联客户端');
  assert.match(BRIDGE_SOURCE, /HTTP\/1\.1/, '内联客户端应显式构造 HTTP/1.1 请求');
  assert.match(BRIDGE_SOURCE, /x-bridge-token/, 'token 头必须保留，校验语义不变');
  assert.match(BRIDGE_SOURCE, /content-length/i, '必须按 content-length 收包');
  assert.equal(/'\/health'/.test(BRIDGE_SOURCE), false, '快路径不应做额外 /health 探测');
  assert.match(BRIDGE_SOURCE, /import\('\.\/main\.mjs'\)/, '任何失败都必须回退 main.mjs');
});

test('cli/lib/rpc-http.mjs 用 node:http 且 agent:false（不建连接池）', () => {
  const source = fs.readFileSync(RPC_HTTP_PATH, 'utf8');
  assert.match(source, /from 'node:http'/);
  assert.match(source, /agent:\s*false/);
  assert.equal(/from 'node:https'/.test(source), false);
});
