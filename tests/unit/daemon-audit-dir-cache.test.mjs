// tests/unit/daemon-audit-dir-cache.test.mjs —— audit 目录缓存（R14 auditperf）。
//
// 真 spawn `daemon/server.mjs`（临时 BB_HOME + 随机端口），用 `--import` 预加载注入
// 统计 fs.mkdirSync 对 `<BB_HOME>/audit` 的调用次数（不改产品代码），断言：
//   1) 连续两次 /rpc 只 mkdir 一次（目录缓存生效）；
//   2) audit 目录被外部删除后，下一次 /rpc 的审计自愈重建并继续写入；
//   3) BB_AUDIT=0 既不 mkdir 也不写审计文件（早退语义不变）；
//   4) 源码守护：BB_AUDIT 早退仍在 mkdir 之前，且保持 appendFileSync / 行格式。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SERVER = path.join(ROOT, 'daemon', 'server.mjs');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// 注入脚本：只统计目标路径以 /audit 结尾的 mkdirSync（在成功后记账，失败不记）。
const INSTRUMENT = `import fs from 'node:fs';
const logPath = process.env.BB_TEST_MKDIR_LOG;
const original = fs.mkdirSync;
fs.mkdirSync = function mkdirSyncSpy(target, options) {
  const result = original.call(fs, target, options);
  if (logPath && /[\\\\/]audit$/i.test(String(target))) {
    try { fs.appendFileSync(logPath, String(target) + '\\n'); } catch { /* 忽略 */ }
  }
  return result;
};
`;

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

function startDaemon(home, port, env) {
  const instrument = path.join(home, 'mkdir-spy.mjs');
  fs.writeFileSync(instrument, INSTRUMENT);
  // Windows 下 --import 只接受 file:/data:/node: URL，绝对盘符路径会被当成未知协议。
  const instrumentUrl = pathToFileURL(instrument).href;
  return spawn(process.execPath, ['--import', instrumentUrl, SERVER, '--foreground', '--port', String(port)], {
    cwd: ROOT,
    stdio: 'ignore',
    env: {
      ...process.env,
      BB_HOME: home,
      BB_BIND: '127.0.0.1',
      BB_TLS: '0',
      BB_PORT: String(port),
      BB_DAEMON_TRACE: '0',
      BB_NO_PROBE: '1',
      BB_TEST_MKDIR_LOG: path.join(home, 'mkdir-audit.log'),
      ...env,
    },
  });
}

async function waitHealth(port, timeoutMs = 15000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch('http://127.0.0.1:' + port + '/health');
      if (res.ok) return await res.json();
    } catch { /* 继续等 */ }
    await sleep(100);
  }
  throw new Error('daemon health timeout');
}

async function stopDaemon(child, port) {
  try { child.kill(); } catch { /* 忽略 */ }
  const deadline = Date.now() + 5000;
  while (Date.now() < deadline) {
    try {
      await fetch('http://127.0.0.1:' + port + '/health');
      await sleep(100);
    } catch {
      return;
    }
  }
}

function readToken(home) {
  return JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')).token;
}

async function rpc(port, token, method = 'status') {
  const res = await fetch('http://127.0.0.1:' + port + '/rpc', {
    method: 'POST',
    headers: { 'x-bridge-token': token, 'content-type': 'application/json' },
    body: JSON.stringify({ method, params: {}, timeoutMs: 8000 }),
  });
  return res.json();
}

function auditDir(home) {
  return path.join(home, 'audit');
}

function auditLines(home) {
  const day = new Date().toISOString().slice(0, 10);
  const file = path.join(auditDir(home), day + '.jsonl');
  if (!fs.existsSync(file)) return null;
  return fs.readFileSync(file, 'utf8').split('\n').filter(Boolean);
}

function mkdirCalls(home) {
  const log = path.join(home, 'mkdir-audit.log');
  if (!fs.existsSync(log)) return 0;
  return fs.readFileSync(log, 'utf8').split('\n').filter(Boolean).length;
}

test('连续两次 /rpc 只 mkdir 一次；目录被删后 audit 自愈重建', async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-audit-cache-'));
  const port = await freePort();
  let child;
  try {
    child = startDaemon(home, port, { BB_AUDIT: '1' });
    await waitHealth(port);
    const token = readToken(home);

    await rpc(port, token);
    await rpc(port, token);
    assert.equal(auditLines(home)?.length, 2, '两次 /rpc 应各写一行审计');
    assert.equal(mkdirCalls(home), 1, '连续两次 audit 只允许 mkdir 一次');

    // 外部删除整个 audit 目录（连同当日 jsonl）：下一次 audit 必须自愈（重置标记 → 重建 → 重试写入）。
    fs.rmSync(auditDir(home), { recursive: true, force: true });
    await rpc(port, token);
    assert.equal(mkdirCalls(home), 2, '目录被删后应只重建一次');
    assert.equal(auditLines(home)?.length, 1, '自愈后应在新目录里继续追加审计行');
    const rows = auditLines(home).map((line) => JSON.parse(line));
    assert.ok(rows.every((row) => row.method === 'status' && typeof row.ts === 'number'));
    assert.ok(rows.every((row) => typeof row.id === 'string' && row.id.length > 0));
  } finally {
    if (child) await stopDaemon(child, port);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('BB_AUDIT=0 不写审计文件也不 mkdir（早退语义不变）', async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-audit-off-'));
  const port = await freePort();
  let child;
  try {
    child = startDaemon(home, port, { BB_AUDIT: '0' });
    await waitHealth(port);
    const token = readToken(home);
    await rpc(port, token);
    await rpc(port, token);
    assert.equal(fs.existsSync(auditDir(home)), false, 'BB_AUDIT=0 不应创建 audit 目录');
    assert.equal(auditLines(home), null, 'BB_AUDIT=0 不应写审计文件');
    assert.equal(mkdirCalls(home), 0, 'BB_AUDIT=0 不应调用 mkdirSync');
  } finally {
    if (child) await stopDaemon(child, port);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('源码守护：早退在 mkdir 之前，目录缓存 + ENOENT 重试 + 追加语义保留', () => {
  const source = fs.readFileSync(SERVER, 'utf8');
  const match = source.match(/function audit\([^)]*\) \{[\s\S]*?\n\}/);
  assert.ok(match, 'daemon/server.mjs 缺少 audit()');
  const body = match[0];
  const earlyExit = body.indexOf("process.env.BB_AUDIT === '0'");
  const firstMkdir = body.indexOf('fs.mkdirSync');
  assert.ok(earlyExit >= 0, 'audit() 必须保留 BB_AUDIT 早退');
  assert.ok(firstMkdir > earlyExit, 'BB_AUDIT 早退必须在 mkdir 之前');
  assert.match(body, /if \(!auditDirReady\) \{\s*fs\.mkdirSync\(dir, \{ recursive: true \}\);\s*auditDirReady = true;/);
  assert.match(body, /err\.code !== 'ENOENT'/);
  assert.match(body, /fs\.appendFileSync\(file, JSON\.stringify\(row\) \+ '\\n'\)/);
  assert.match(source, /^let auditDirReady = false;/m, 'audit 目录标记必须是模块级');
});
