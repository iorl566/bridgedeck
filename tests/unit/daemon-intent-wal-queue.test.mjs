// tests/unit/daemon-intent-wal-queue.test.mjs —— 真实 daemon 的 C#12 回归（BSK 0.7 对齐）。
//
// 真 spawn `daemon/server.mjs`（临时 BB_HOME + 随机端口），WebSocket 冒充扩展，经 HTTP /rpc 发命令：
//   1) ledger.wal 不可写（被目录占位）→ click 回 E_LEDGER_WAL_IO + data.effect_state=none/
//      dispatched=false，扩展**收不到** click；只读 observe 仍成功；WAL 恢复后 click 成功；
//   2) 第一条 click 超时成 UNKNOWN 后，并发/排队的第二条 click 只能得到 E_LEDGER_PENDING，
//      扩展只收到第一条（不存在“队列释放早于 UNKNOWN 落账”的绕过窗口）；resolve 后下一次放行。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { connectWs } from '../../lib/ws.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SERVER = path.join(ROOT, 'daemon', 'server.mjs');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const CURRENT_CAPS = ['observe', 'frames', 'dialog', 'screenshot', 'network', 'rules', 'unverified', 'dom-read', 'recording', 'pairing', 'tls'];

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

function startDaemon(home, port) {
  return spawn(process.execPath, [SERVER, '--foreground', '--port', String(port)], {
    cwd: ROOT,
    stdio: 'ignore',
    env: { ...process.env, BB_HOME: home, BB_BIND: '127.0.0.1', BB_TLS: '0', BB_PORT: String(port), BB_DAEMON_TRACE: '0' },
  });
}

async function waitHealth(port, timeoutMs = 10000) {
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

async function rpc(port, token, method, params = {}, timeoutMs = 8000) {
  const res = await fetch('http://127.0.0.1:' + port + '/rpc', {
    method: 'POST',
    headers: { 'x-bridge-token': token, 'content-type': 'application/json' },
    body: JSON.stringify({ method, params, timeoutMs }),
  });
  return res.json();
}

/** 伪造扩展：hello 握手 + 记录命令；click 可按 hangClick 挂起不回包（制造 UNKNOWN）。 */
function connectFakeExtension(port, { instanceId = 'wal00001', tabId = 201, windowId = 7 } = {}) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('fake extension hello timeout')), 8000);
    (async () => {
      const conn = await connectWs('ws://127.0.0.1:' + port + '/ws?role=extension', { timeoutMs: 8000 });
      const state = {
        commands: [],
        clickCount: 0,
        clickRefs: [],
        hangClick: false,
      };
      const results = {
        'window.newAgent': { tabId, windowId, url: 'https://wal.test/', title: 'WAL' },
        'dialog.arm': { ok: true, armed: true },
        'control-hint': { ok: true },
        observe: { observation: 'WAL page', refs: 0, url: 'https://wal.test/', title: 'WAL' },
        click: { ok: true, clicked: true },
        fill: { ok: true, filled: true },
      };
      conn.on('message', (raw) => {
        let msg;
        try { msg = JSON.parse(String(raw)); } catch { return; }
        if (msg.type === 'hello-ack') {
          clearTimeout(timer);
          resolve({ conn, state, ack: msg });
          return;
        }
        if (msg.type === 'hello-error') {
          clearTimeout(timer);
          reject(new Error('hello-error: ' + msg.code));
          return;
        }
        if (msg.type === 'ping') {
          try { conn.sendJson({ type: 'pong' }); } catch { /* 忽略 */ }
          return;
        }
        if (msg.type === 'cmd') {
          state.commands.push({ method: msg.method, params: msg.params || {} });
          if (msg.method === 'click') {
            state.clickCount += 1;
            state.clickRefs.push(msg.params && msg.params.ref);
            if (state.hangClick) return; // 不回包：让 daemon 侧超时成 UNKNOWN
          }
          const result = results[msg.method] !== undefined ? results[msg.method] : { ok: true };
          try { conn.sendJson({ type: 'res', id: msg.id, ok: true, result }); } catch { /* 忽略 */ }
        }
      });
      conn.sendJson({
        type: 'hello',
        protocol: '2.0',
        browser: 'edge',
        browserVersion: '157.0.0.0',
        extVersion: 'wal-queue-test',
        instanceId,
        label: 'wal-queue',
        capabilities: CURRENT_CAPS,
        settings: {},
      });
    })().catch((error) => {
      clearTimeout(timer);
      reject(error);
    });
  });
}

async function waitFor(predicate, timeoutMs, label) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await sleep(20);
  }
  throw new Error('timeout waiting for ' + label);
}

test('真实 daemon：WAL 写失败 fail-closed（click E_LEDGER_WAL_IO 不派发、observe 可用、恢复后可写）', { timeout: 90000 }, async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-daemon-wal-'));
  const port = await freePort();
  const child = startDaemon(home, port);
  let ext = null;
  try {
    await waitHealth(port);
    const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
    assert.equal(typeof info.token, 'string');
    ext = await connectFakeExtension(port);

    const started = await rpc(port, info.token, 'session.start', { controller: { name: 'wal-queue-test' } });
    assert.equal(started.ok, true, JSON.stringify(started));
    const sessionId = started.result.sessionId;
    assert.equal(started.result.tabId, 201);

    // 让 ledger.wal 不可写：删文件后用目录占位（与 BSK 集成测试同法）。
    await sleep(80);
    const walPath = path.join(home, 'ledger.wal');
    fs.rmSync(walPath, { force: true, recursive: true });
    fs.mkdirSync(walPath, { recursive: true });

    const click1 = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e1' }, 3000);
    assert.equal(click1.ok, false, 'WAL 不可写时变更动作必须失败关闭');
    assert.equal(click1.error.code, 'E_LEDGER_WAL_IO', JSON.stringify(click1));
    assert.equal(click1.error.data.reason, 'intent_wal_write_failed');
    assert.equal(click1.error.data.effect_state, 'none');
    assert.equal(click1.error.data.dispatched, false);
    assert.equal(click1.error.data.method, 'click');
    assert.equal(click1.error.data.tabId, 201);
    assert.equal(click1.error.data.sessionId, sessionId);
    assert.equal(ext.state.clickCount, 0, 'WAL 预写失败时扩展不得收到 click');

    // 本地变异方法（session.start）同样 fail-closed：WAL 不可写时不建窗、不创建会话。
    const newAgentBefore = ext.state.commands.filter((cmd) => cmd.method === 'window.newAgent').length;
    const blockedStart = await rpc(port, info.token, 'session.start', { controller: { name: 'blocked-start' } }, 3000);
    assert.equal(blockedStart.ok, false, JSON.stringify(blockedStart));
    assert.equal(blockedStart.error.code, 'E_LEDGER_WAL_IO');
    assert.equal(blockedStart.error.data.effect_state, 'none');
    assert.equal(blockedStart.error.data.dispatched, false);
    assert.equal(ext.state.commands.filter((cmd) => cmd.method === 'window.newAgent').length, newAgentBefore, 'WAL 不可写时不得调用 window.newAgent');
    const listedAfterBlocked = await rpc(port, info.token, 'session.list', {}, 3000);
    assert.equal(listedAfterBlocked.result.sessions.length, 1, '失败的 session.start 不得残留会话');

    // 只读命令不受 WAL 不可写影响。
    const observed = await rpc(port, info.token, 'observe', { session: sessionId }, 3000);
    assert.equal(observed.ok, true, JSON.stringify(observed));
    assert.equal(observed.result.observation, 'WAL page');

    const statusBad = await rpc(port, info.token, 'ledger.status', {}, 3000);
    assert.equal(statusBad.ok, true);
    assert.equal(statusBad.result.pending.length, 0, 'begin 失败必须回滚，不留下 active/unknown');
    assert.equal(statusBad.result.durability.degraded, true, '写失败必须留 degraded 证据');
    // 底层 IO 错误码（EISDIR/EACCES/EPERM…）保留在 lastError 里作证据；对外错误码统一为 E_LEDGER_WAL_IO。
    assert.match(statusBad.result.durability.lastError.code, /^(EISDIR|EACCES|EPERM|EROFS|E_LEDGER_WAL_IO)$/);
    assert.equal(typeof click1.error.data.walError.code, 'string');
    assert.equal(typeof click1.error.data.walError.message, 'string');

    // 恢复 WAL 路径后同一会话可正常派发并落账。
    fs.rmdirSync(walPath);
    const click2 = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e2' }, 3000);
    assert.equal(click2.ok, true, JSON.stringify(click2));
    assert.equal(ext.state.clickCount, 1);
    assert.equal(ext.state.clickRefs[0], '@e2');
    await sleep(80);
    const statusGood = await rpc(port, info.token, 'ledger.status', {}, 3000);
    assert.equal(statusGood.ok, true);
    assert.equal(statusGood.result.pending.length, 0);
    const doneClick = statusGood.result.recent.find((entry) => entry.method === 'click' && entry.tabId === 201);
    assert.ok(doneClick, '恢复后 click 应有账本记录');
    assert.equal(doneClick.state, 'done');
    assert.equal(fs.existsSync(walPath), true);
    assert.equal(fs.statSync(walPath).isFile(), true);
  } finally {
    try { if (ext && ext.conn) ext.conn.close(); } catch { /* 忽略 */ }
    await stopDaemon(child, port);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('真实 daemon：A 超时成 UNKNOWN 后，排队的 B 得到 E_LEDGER_PENDING 且不派发（settle 先于队列释放）', { timeout: 90000 }, async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-daemon-wal-queue-'));
  const port = await freePort();
  const child = startDaemon(home, port);
  let ext = null;
  try {
    await waitHealth(port);
    const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
    ext = await connectFakeExtension(port, { instanceId: 'wal00002', tabId: 301, windowId: 8 });
    const started = await rpc(port, info.token, 'session.start', { controller: { name: 'wal-queue-race' } });
    assert.equal(started.ok, true, JSON.stringify(started));
    const sessionId = started.result.sessionId;
    assert.equal(started.result.tabId, 301);
    ext.state.hangClick = true;

    // A：click 发出后扩展不回包；RPC 超时预算 400ms（daemon 内部 +500ms grace）→ UNKNOWN。
    const firstPromise = rpc(port, info.token, 'click', { session: sessionId, ref: '@e1' }, 400);
    await waitFor(() => ext.state.clickCount === 1, 4000, 'first click dispatch');

    // B：在 A 等待期间并发提交（同 session 队列，排在 A 后面）。
    const secondPromise = rpc(port, info.token, 'click', { session: sessionId, ref: '@e2' }, 5000);

    const first = await firstPromise;
    assert.equal(first.ok, false, JSON.stringify(first));
    assert.equal(first.error.code, 'E_TIMEOUT');
    assert.equal(first.error.data.effect_state, 'unknown');

    const second = await secondPromise;
    assert.equal(second.ok, false, 'A 成 UNKNOWN 后 B 不得绕过冻结直接派发');
    assert.equal(second.error.code, 'E_LEDGER_PENDING', JSON.stringify(second.error));
    assert.equal(second.error.data.effect_state, 'none');
    assert.equal(ext.state.clickCount, 1, '扩展只应收到 A 的一次 click');
    assert.deepEqual(ext.state.clickRefs, ['@e1']);

    // UNKNOWN 已落账并在 ledger.status 可见；同一 tab 上的写操作被冻结，只读仍放行。
    const status = await rpc(port, info.token, 'ledger.status', {}, 3000);
    assert.equal(status.ok, true);
    const unknown = status.result.pending.find((entry) => entry.state === 'unknown' && entry.tabId === 301);
    assert.ok(unknown, 'A 超时后必须留下 unknown 条目');
    assert.equal(unknown.method, 'click');
    assert.equal(unknown.sessionId, sessionId);
    assert.equal(status.result.durability.degraded, false);

    // 人工 resolve 后下一次 click 才放行；扩展收到第 2 次 click（@e3）。
    const resolved = await rpc(port, info.token, 'ledger.resolve', { id: unknown.id, outcome: 'not-applied' }, 3000);
    assert.equal(resolved.ok, true, JSON.stringify(resolved));
    ext.state.hangClick = false;
    const third = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e3' }, 4000);
    assert.equal(third.ok, true, JSON.stringify(third));
    assert.equal(ext.state.clickCount, 2);
    assert.deepEqual(ext.state.clickRefs, ['@e1', '@e3']);
    await sleep(60);
    const after = await rpc(port, info.token, 'ledger.status', {}, 3000);
    assert.equal(after.result.pending.length, 0, 'resolve 且新动作完成后不应再有 pending');
  } finally {
    try { if (ext && ext.conn) ext.conn.close(); } catch { /* 忽略 */ }
    await stopDaemon(child, port);
    fs.rmSync(home, { recursive: true, force: true });
  }
});
