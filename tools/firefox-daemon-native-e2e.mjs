#!/usr/bin/env node
// tools/firefox-daemon-native-e2e.mjs —— Rust 单文件 daemon 内建 Enhanced BiDi 证据（无外部 helper / 无 Node helper）。
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const arg = (name, fallback = '') => {
  const index = argv.indexOf('--' + name);
  return index >= 0 && argv[index + 1] ? argv[index + 1] : fallback;
};
const node = process.execPath;
const bridge = path.resolve(arg('bridge', path.join(ROOT, 'rust', 'app', 'target', 'debug', 'bridge.exe')));
const esbuild = arg('esbuild') || process.env.ESBUILD || 'esbuild';
const outPath = arg('out', '');
const stamp = Date.now();
const daemonPort = Number(arg('daemon-port', String(53550 + Math.floor(Math.random() * 200))));
const biDiPort = Number(arg('bidi-port', String(9450 + Math.floor(Math.random() * 100))));
const proxyPort = Number(arg('proxy-port', String(9600 + Math.floor(Math.random() * 100))));
const home = path.join(os.tmpdir(), 'bd-ff-daemon-native-' + stamp);
fs.mkdirSync(home, { recursive: true });
const xpi = path.join(home, 'bridge-firefox-daemon.xpi');
const nodeCli = path.join(ROOT, 'cli', 'bridge.mjs');
const env = { ...process.env, BB_HOME: home, BB_PORT: String(daemonPort), BB_NO_PROBE: '1', BB_AUTO_START: '0' };
const results = [];
const record = (name, ok, detail = '') => { results.push({ name, ok: Boolean(ok), detail: String(detail || '').slice(0, 300) }); console.log((ok ? 'PASS' : 'FAIL') + '  ' + name + (detail ? ' — ' + String(detail).slice(0, 200) : '')); };
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function cli(command, args, timeout = 60000) {
  return new Promise((resolve) => {
    const child = spawn(command, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', (c) => { out += String(c); });
    child.stderr.on('data', (c) => { out += String(c); });
    const timer = setTimeout(() => { try { child.kill(); } catch { /* ignore */ } }, timeout);
    child.on('close', (code) => { clearTimeout(timer); let body = null; try { body = JSON.parse(out.trim().split(/\r?\n/).filter((l) => l.trim().startsWith('{')).pop()); } catch { body = null; } resolve({ code, out, body }); });
  });
}
const rust = (args, timeout = 90000) => cli(bridge, args, timeout);
const product = (args, timeout = 60000) => cli(node, [nodeCli, ...args, '--json'], timeout);

const built = spawnSync(node, [path.join(ROOT, 'tools', 'build-firefox-extension.mjs'), '--out', xpi, '--port', String(daemonPort), '--bidi-port', String(proxyPort), '--esbuild', esbuild, '--force'], { encoding: 'utf8' });
record('xpi-build', built.status === 0 && fs.existsSync(xpi), String(built.stderr || built.stdout || '').slice(-160));
const daemon = spawn(bridge, ['__daemon', '--port', String(daemonPort), '--foreground'], { env, stdio: ['ignore', 'ignore', 'pipe'] });
let daemonErr = '';
daemon.stderr.on('data', (chunk) => { daemonErr += String(chunk); });
let daemonReady = false;
for (let i = 0; i < 50 && !daemonReady; i += 1) {
  daemonReady = fs.existsSync(path.join(home, 'daemon.json'));
  if (!daemonReady) await sleep(200);
}
record('daemon-start', daemonReady, 'port=' + daemonPort);

let helperReport = null;
let browsersReport = null;
let evaluateReport = null;
let restoreReport = null;
try {
  const enhance = await rust(['browser', 'enhance', '--wait', '--headless', '--xpi', xpi, '--port', String(biDiPort), '--bidi-port', String(biDiPort), '--proxy-port', String(proxyPort), '--daemon-port', String(daemonPort), '--json']);
  helperReport = enhance.body?.result || {};
  record('browser-enhance-daemon', enhance.code === 0 && helperReport.mode === 'enhanced' && helperReport.helper === 'daemon', JSON.stringify(helperReport).slice(0, 220));
  await sleep(7000);
  const browsers = await product(['browsers']);
  browsersReport = browsers.body?.result?.browsers || [];
  record('extension-connected', browsersReport.some((b) => b && b.browser === 'firefox'), 'browsers=' + browsersReport.length);
  const opened = await product(['open', 'about:blank', '--observe']);
  const sessionId = opened.body?.result?.sessionId || '';
  record('open', opened.code === 0 && Boolean(sessionId), 'session=' + sessionId);
  const evaluated = await product(['evaluate', '1+1', '--session', sessionId]);
  evaluateReport = evaluated.body?.result || {};
  record('bidi-evaluate', evaluated.code === 0 && evaluateReport.value === 2 && evaluateReport.via === 'bidi', JSON.stringify(evaluateReport).slice(0, 180));
  const restored = await rust(['browser', 'restore-normal', '--json']);
  restoreReport = restored.body?.result || {};
  record('restore-normal', restored.code === 0 && restoreReport.restored === true, JSON.stringify(restoreReport).slice(0, 160));
  await sleep(1000);
  const status = await rust(['browser', 'status', '--json']);
  record('status-normal', status.code === 0 && status.body?.result?.mode === 'normal', JSON.stringify(status.body?.result || {}).slice(0, 180));
} catch (error) {
  record('fatal', false, String((error && error.message) || error));
} finally {
  try { await rust(['daemon', 'stop'], 10000); } catch { /* ignore */ }
  try { daemon.kill(); } catch { /* ignore */ }
}
const report = {
  schema: 'bridge.firefox-daemon-native/1',
  at: new Date().toISOString(),
  bridge,
  daemonPort,
  biDiPort,
  proxyPort,
  passed: results.filter((r) => r.ok).length,
  failed: results.filter((r) => !r.ok).length,
  results,
  helper: helperReport,
  browsers: browsersReport,
  evaluate: evaluateReport,
  restore: restoreReport,
  daemonTail: daemonErr.slice(-400),
};
if (outPath) { fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true }); fs.writeFileSync(path.resolve(outPath), JSON.stringify(report, null, 2) + '\n'); }
process.exit(report.failed === 0 ? 0 : 1);
