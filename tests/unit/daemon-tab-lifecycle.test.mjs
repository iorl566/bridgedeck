// tests/unit/daemon-tab-lifecycle.test.mjs —— 真实 daemon 的标签生命周期回归（A#11a / A#11b，BSK 0.7）。
//
// 真 spawn `daemon/server.mjs`，假扩展经 WS 发 tab-replaced / tab-removed 事件，断言：
// - tab-replaced：session.tabId / runLog 步骤 / IntentLedger UNKNOWN 冻结 / 队列派发目标都迁到新 tab；
//   旧 tab 上的未知动作在新 tab 继续拦截（E_LEDGER_PENDING），resolve 后新命令带新 tabId 派发；
// - tab-removed：会话被移除（session.list 为空），daemon 仍健康可用。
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
    } catch { return; }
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

function connectFakeExtension(port, { instanceId = 'tab00001', tabId = 401, windowId = 9 } = {}) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('fake extension hello timeout')), 8000);
    (async () => {
      const conn = await connectWs('ws://127.0.0.1:' + port + '/ws?role=extension', { timeoutMs: 8000 });
      const state = { commands: [], clickCount: 0, clickParams: [], hangClick: false };
      const results = {
        'window.newAgent': { tabId, windowId, url: 'https://tab.test/', title: 'Tab' },
        'dialog.arm': { ok: true, armed: true },
        'control-hint': { ok: true },
        observe: { observation: 'tab page', refs: 0, url: 'https://tab.test/', title: 'Tab' },
        click: { ok: true, clicked: true },
      };
      conn.on('message', (raw) => {
        let msg;
        try { msg = JSON.parse(String(raw)); } catch { return; }
        if (msg.type === 'hello-ack') {
          clearTimeout(timer);
          resolve({ conn, state });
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
            state.clickParams.push(msg.params || {});
            if (state.hangClick) return;
          }
          const result = results[msg.method] !== undefined ? results[msg.method] : { ok: true };
          try { conn.sendJson({ type: 'res', id: msg.id, ok: true, result }); } catch { /* 忽略 */ }
        }
      });
      conn.sendJson({
        type: 'hello', protocol: '2.0', browser: 'edge', browserVersion: '157.0.0.0',
        extVersion: 'tab-lifecycle-test', instanceId, label: 'tab-lifecycle',
        capabilities: CURRENT_CAPS, settings: {},
      });
    })().catch((error) => {
      clearTimeout(timer);
      reject(error);
    });
  });
}

test('真实 daemon：tab-replaced 迁移 session.tabId/runLog/IntentLedger 冻结并继续拦截，tab-removed 清理会话', { timeout: 90000 }, async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-daemon-tab-life-'));
  const port = await freePort();
  const child = startDaemon(home, port);
  let ext = null;
  try {
    await waitHealth(port);
    const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
    ext = await connectFakeExtension(port);
    const started = await rpc(port, info.token, 'session.start', { controller: { name: 'tab-lifecycle' } });
    assert.equal(started.ok, true, JSON.stringify(started));
    const sessionId = started.result.sessionId;
    assert.equal(started.result.tabId, 401);

    // 先在旧 tab 上成功 click 一次：产生一个 runLog 步骤（tabId=401）与 done 账本条目。
    const first = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e1' }, 4000);
    assert.equal(first.ok, true, JSON.stringify(first));
    assert.equal(ext.state.clickCount, 1);
    assert.equal(ext.state.clickParams[0].tabId, 401);

    // 再制造一个 UNKNOWN：扩展不回复这条 click，RPC 超时。
    ext.state.hangClick = true;
    const timedOutClick = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e2' }, 400);
    assert.equal(timedOutClick.ok, false, JSON.stringify(timedOutClick));
    assert.equal(timedOutClick.error.code, 'E_TIMEOUT');
    assert.equal(timedOutClick.error.data.effect_state, 'unknown');
    assert.equal(ext.state.clickCount, 2);
    assert.equal(ext.state.clickParams[1].tabId, 401);

    const statusBefore = await rpc(port, info.token, 'ledger.status', {}, 3000);
    const unknownBefore = statusBefore.result.pending.find((entry) => entry.state === 'unknown' && entry.tabId === 401);
    assert.ok(unknownBefore, '旧 tab 上应留下 unknown 冻结');
    assert.equal(unknownBefore.method, 'click');

    // Chrome 替换 tab 401 → 417（扩展发出 tab-replaced，daemon 按连接实例 owner 解析会话）。
    ext.conn.sendJson({
      type: 'event',
      event: 'tab-replaced',
      params: { removedTabId: 401, addedTabId: 417, windowId: 9, url: 'https://tab.test/new', title: 'Tab New' },
    });
    // 轮询 session.list 直到 tabId 迁移完成。
    let session = null;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      const listed = await rpc(port, info.token, 'session.list', {}, 3000);
      session = listed.result.sessions.find((item) => item.sessionId === sessionId) || null;
      if (session && session.tabId === 417) break;
      await sleep(30);
    }
    assert.ok(session, '替换后会话仍应存在');
    assert.equal(session.tabId, 417, 'session.tabId 应迁到新 tab');
    assert.equal(session.windowId, 9);
    assert.equal(session.url, 'https://tab.test/new');

    // runLog：旧 tab 上的已记录步骤迁到新 tabId。
    const runLog = await rpc(port, info.token, 'session.run_log', { session: sessionId }, 3000);
    assert.equal(runLog.ok, true, JSON.stringify(runLog));
    assert.equal(runLog.result.steps.length, 1, '只有成功结算的 click 进入 runLog');
    assert.equal(runLog.result.steps[0].tabId, 417, 'runLog 步骤 tabId 应迁到新 tab');
    assert.equal(runLog.result.steps[0].method, 'click');

    // 账本：旧 tab 的 done/unknown 条目都迁到新 tab；旧 tab 不再冻结，新 tab 继续冻结。
    const statusAfter = await rpc(port, info.token, 'ledger.status', {}, 3000);
    assert.equal(statusAfter.result.pending.some((entry) => entry.tabId === 401), false, '旧 tab 不应残留 pending');
    const unknownAfter = statusAfter.result.pending.find((entry) => entry.state === 'unknown');
    assert.ok(unknownAfter, 'UNKNOWN 冻结必须迁到新 tab');
    assert.equal(unknownAfter.tabId, 417);
    assert.equal(unknownAfter.id, unknownBefore.id);
    assert.equal(unknownAfter.sessionId, sessionId);

    // 替换后第一次 click：命中迁移后的 UNKNOWN 冻结，返回 E_LEDGER_PENDING，扩展收不到命令。
    ext.state.hangClick = false;
    const blocked = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e3' }, 4000);
    assert.equal(blocked.ok, false, JSON.stringify(blocked));
    assert.equal(blocked.error.code, 'E_LEDGER_PENDING', JSON.stringify(blocked.error));
    assert.equal(ext.state.clickCount, 2, '冻结期间扩展不得收到 click');

    // resolve 后新命令带新 tabId=417 派发成功，runLog 新步骤也记 417。
    const resolved = await rpc(port, info.token, 'ledger.resolve', { id: unknownBefore.id, outcome: 'not-applied' }, 3000);
    assert.equal(resolved.ok, true, JSON.stringify(resolved));
    const afterResolve = await rpc(port, info.token, 'click', { session: sessionId, ref: '@e3' }, 4000);
    assert.equal(afterResolve.ok, true, JSON.stringify(afterResolve));
    assert.equal(ext.state.clickCount, 3);
    assert.equal(ext.state.clickParams[2].tabId, 417, '替换后的命令必须派发到新 tabId');
    const runLogAfter = await rpc(port, info.token, 'session.run_log', { session: sessionId }, 3000);
    assert.deepEqual(runLogAfter.result.steps.map((step) => step.tabId), [417, 417]);

    // tab-removed：会话被清理（单 tab 会话模型：关闭会话 tab 即结束会话），daemon 仍健康。
    ext.conn.sendJson({ type: 'event', event: 'tab-removed', params: { tabId: 417, windowId: 9, isWindowClosing: false } });
    let remaining = null;
    for (let attempt = 0; attempt < 100; attempt += 1) {
      const listed = await rpc(port, info.token, 'session.list', {}, 3000);
      remaining = listed.result.sessions.find((item) => item.sessionId === sessionId) || null;
      if (!remaining) break;
      await sleep(30);
    }
    assert.equal(remaining, null, '会话 tab 关闭后会话应被移除');
    const health = await fetch('http://127.0.0.1:' + port + '/health');
    assert.equal(health.ok, true, '清理后 daemon 仍健康');
  } finally {
    try { if (ext && ext.conn) ext.conn.close(); } catch { /* 忽略 */ }
    await stopDaemon(child, port);
    fs.rmSync(home, { recursive: true, force: true });
  }
});
