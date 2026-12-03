// tests/unit/win-nat-hint.test.mjs —— R9/A23：默认端口候选全失败时的 WinNAT/Hyper-V 归因。
//
// 背景（reports/gap/global.json: A23，P2）：候选端口 52900–52909 全被占时只回 OS 错误，
// 用户看不出是 WinNAT/Hyper-V 动态保留端口段。R9 决策：只有“默认候选全失败且 win32”才追加
// 归因 + netsh 排查命令 + `daemon start --foreground --port <port>` 建议；显式 --port 保持原错误。
//
// 触发方式：BB_BIND 指向 RFC 5737 的 TEST-NET-3 地址（203.0.113.1，本机不可绑定），
// 让候选端口逐个以 EADDRNOTAVAIL 失败，不需要真的占满 52900–52909（避免影响同机其它测试/daemon）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const SERVER = path.join(ROOT, 'daemon', 'server.mjs');
const UNBINDABLE_ADDRESS = '203.0.113.1';

function cleanEnv(extra = {}) {
  const env = { ...process.env };
  for (const key of ['BB_HOME', 'BB_PORT', 'BB_BIND', 'BB_TLS', 'BB_NO_PROBE', 'BB_AUTO_START']) delete env[key];
  return { ...env, ...extra };
}

/** 跑一次注定绑定失败的 daemon 前台启动，返回退出码与合并输出（stdout+stderr）。 */
function runDaemonFailure(args, timeoutMs = 20000) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-winnat-'));
  const child = spawn(process.execPath, [SERVER, '--foreground', ...args], {
    cwd: ROOT,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: cleanEnv({ BB_HOME: home, BB_BIND: UNBINDABLE_ADDRESS, BB_TLS: '0' }),
  });
  let output = '';
  child.stdout.on('data', (chunk) => { output += chunk; });
  child.stderr.on('data', (chunk) => { output += chunk; });
  const timer = setTimeout(() => { try { child.kill('SIGKILL'); } catch { /* 忽略 */ } }, timeoutMs);
  return new Promise((resolve) => {
    child.on('close', (code, signal) => {
      clearTimeout(timer);
      try { fs.rmSync(home, { recursive: true, force: true }); } catch { /* 忽略 */ }
      resolve({ code, signal, output });
    });
  });
}

test('默认端口候选全失败（win32）：报错带 WinNAT/Hyper-V 归因、netsh 排查与显式端口建议', { skip: process.platform !== 'win32' }, async () => {
  const result = await runDaemonFailure([]);
  assert.equal(result.signal, null, '绑定失败应立即退出，而不是挂住被 kill');
  assert.equal(result.code, 1, '绑定失败退出码应为 1；输出=' + result.output);
  assert.match(result.output, /无法监听 127\.0\.0\.1/, '保留原始 E_LISTEN 文案');
  assert.match(result.output, /已尝试 52900, 52901, 52902, 52903, 52904, 52905, 52906, 52907, 52908, 52909/, '默认候选应逐个试完');
  assert.match(result.output, /WinNAT\/Hyper-V/, '应指出 WinNAT/Hyper-V 可能保留端口');
  assert.match(result.output, /netsh int ipv4 show excludedportrange protocol=tcp/, '应给出 netsh 排查命令');
  assert.match(result.output, /daemon start --foreground --port/, '应给出显式端口启动建议');
});

test('显式 --port 失败保持原错误：不追加 WinNAT 归因', async () => {
  const result = await runDaemonFailure(['--port', '52999']);
  assert.equal(result.signal, null);
  assert.equal(result.code, 1, '显式端口失败退出码应为 1；输出=' + result.output);
  assert.match(result.output, /无法监听 127\.0\.0\.1/, '保留原始 E_LISTEN 文案');
  assert.match(result.output, /已尝试 52999/, '显式 --port 只试它，不偷偷换端口');
  assert.doesNotMatch(result.output, /WinNAT/, '显式端口不应被归因为 WinNAT');
  assert.doesNotMatch(result.output, /netsh int ipv4 show excludedportrange/);
  assert.doesNotMatch(result.output, /daemon start --foreground --port/, '显式端口不应再建议换端口');
});
