// tests/unit/daemon-idle-never.test.mjs —— 0.7.1 #3：`BB_DAEMON_IDLE=never` 与 `--daemon-idle`。
// - 真 spawn daemon：BB_DAEMON_IDLE=never 必须正常启动（修复前 parseDurationMs('never') 抛错 → 进程起不来）；
// - BB_DAEMON_IDLE=250 时无会话/扩展应在数秒内自动退出（确认数字语义未回归）；
// - CLI `daemon start --daemon-idle nonsense` 本地校验失败，不拉 daemon。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SERVER = path.join(ROOT, 'daemon', 'server.mjs');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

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

function startDaemon(home, port, extraEnv = {}) {
  return spawn(process.execPath, [SERVER, '--foreground', '--port', String(port)], {
    cwd: ROOT,
    stdio: 'ignore',
    env: { ...process.env, BB_HOME: home, BB_BIND: '127.0.0.1', BB_TLS: '0', BB_PORT: String(port), BB_AUDIT: '0', ...extraEnv },
  });
}

async function waitHealth(port, timeoutMs = 10000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const res = await fetch('http://127.0.0.1:' + port + '/health');
      if (res.ok) return await res.json();
    } catch { /* retry */ }
    await sleep(100);
  }
  throw new Error('daemon health timeout');
}

async function stopDaemon(child) {
  try { child.kill(); } catch { /* ignore */ }
  await sleep(150);
}

test('BB_DAEMON_IDLE=never：daemon 正常启动（不再因解析 never 崩溃）', async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-never-'));
  const port = await freePort();
  const child = startDaemon(home, port, { BB_DAEMON_IDLE: 'never' });
  try {
    const health = await waitHealth(port);
    assert.equal(health.pid > 0, true);
    await sleep(400);
    const again = await fetch('http://127.0.0.1:' + port + '/health').then((r) => r.json());
    assert.equal(again.pid, health.pid, 'never 模式下 daemon 不应退出');
  } finally {
    await stopDaemon(child);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('BB_DAEMON_IDLE=250：空闲 daemon 仍按数字超时退出（数字语义未回归）', async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-idle-'));
  const port = await freePort();
  // 空闲清理间隔 = clamp(SESSION_IDLE_MS/2, 1s, 30s)；用 BB_SESSION_IDLE=1000 让 sweeper 每秒跑，
  // 才能在单测时长内观察到 BB_DAEMON_IDLE=250 的数字语义。
  const child = startDaemon(home, port, { BB_DAEMON_IDLE: '250', BB_SESSION_IDLE: '1000' });
  try {
    await waitHealth(port);
    const deadline = Date.now() + 6000;
    let exited = false;
    while (Date.now() < deadline) {
      if (child.exitCode !== null) { exited = true; break; }
      await sleep(150);
    }
    assert.equal(exited, true, 'BB_DAEMON_IDLE=250 时 daemon 应在空闲后退出');
  } finally {
    await stopDaemon(child);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test('CLI：daemon start --daemon-idle 非法值本地报错（不拉 daemon）', () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-idle-cli-'));
  try {
    const result = spawnSync(process.execPath, [path.join(ROOT, 'cli', 'bridge.mjs'), 'daemon', 'start', '--daemon-idle', 'nonsense'], {
      cwd: ROOT,
      encoding: 'utf8',
      timeout: 20000,
      env: { ...process.env, BB_HOME: home, BB_AUTO_START: '0' },
    });
    const output = String(result.stderr || '') + String(result.stdout || '');
    assert.notEqual(result.status, 0, '非法 --daemon-idle 应失败');
    assert.match(output, /daemon-idle|never|时长/, '错误信息应提示 --daemon-idle 用法：' + output.slice(0, 300));
  } finally {
    fs.rmSync(home, { recursive: true, force: true });
  }
});
