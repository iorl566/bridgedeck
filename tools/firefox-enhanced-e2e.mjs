#!/usr/bin/env node
// tools/firefox-enhanced-e2e.mjs — Firefox Enhanced Mode（本地 BiDi 代理）真实冒烟。
// 覆盖：可信点击 isTrusted、默认点击走 BiDi、emulate（viewport/DPR/UA）与 reset。
// 夹具 HTTP 服务在本进程，CLI 必须异步 spawn（spawnSync 会堵死事件循环）。
import http from 'node:http';
import path from 'node:path';
import fs from 'node:fs';
import { spawn, spawnSync } from 'node:child_process';

const ROOT = path.resolve(import.meta.dirname, '..');
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const i = argv.indexOf('--' + name);
  return i >= 0 && argv[i + 1] ? argv[i + 1] : fallback;
};
const outPath = arg('out', '');
const esbuild = arg('esbuild') || process.env.ESBUILD || 'esbuild';
const node = process.execPath;
const cliPath = path.join(ROOT, 'cli', 'bridge.mjs');
const helperPath = path.join(ROOT, 'tools', 'firefox-enhance.mjs');
const stamp = Date.now();
const daemonPort = Number(arg('port', String(53200 + Math.floor(Math.random() * 400))));
const biDiPort = Number(arg('bidi-port', String(9350 + Math.floor(Math.random() * 200))));
const proxyPort = Number(arg('proxy-port', String(9360 + Math.floor(Math.random() * 200))));
const tmpRoot = arg('tmp', path.join(process.env.TEMP || process.env.TMP || '.', 'bd-ff-enhanced-' + stamp));
fs.mkdirSync(tmpRoot, { recursive: true });
const home = path.join(tmpRoot, 'home');
fs.mkdirSync(home, { recursive: true });
const xpi = path.join(tmpRoot, 'bridge-firefox-enhanced.xpi');
const env = { ...process.env, BB_HOME: home, BB_PORT: String(daemonPort), BB_NO_PROBE: '1', BB_SESSION_IDLE: '3600000' };
const results = [];
const record = (name, ok, detail = '') => {
  results.push({ name, ok: Boolean(ok), detail: String(detail || '').slice(0, 300) });
  console.log((ok ? 'PASS' : 'FAIL') + '  ' + name + (detail ? ' — ' + String(detail).slice(0, 200) : ''));
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function cli(args, timeout = 60000) {
  return new Promise((resolve) => {
    const child = spawn(node, [cliPath, ...args, '--json'], { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', (c) => { out += String(c); });
    child.stderr.on('data', (c) => { out += String(c); });
    const timer = setTimeout(() => { try { child.kill(); } catch { /* ignore */ } }, timeout);
    child.on('close', (code) => {
      clearTimeout(timer);
      let body = null;
      try { body = JSON.parse(out.trim().split(/\r?\n/).filter((l) => l.trim().startsWith('{')).pop()); } catch { /* ignore */ }
      resolve({ code, out, body });
    });
  });
}

const html = '<!doctype html><title>Enhanced Fixture</title><button id="b">Trusted</button><div id="out">idle</div><script>document.getElementById("b").addEventListener("click", (e) => { document.getElementById("out").textContent = "trusted:" + e.isTrusted; });</script>';
const server = http.createServer((req, res) => { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(html); });
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const pageUrl = 'http://127.0.0.1:' + server.address().port + '/';
let helper = null;
let sessionId = '';
try {
  const st = await cli(['status']);
  record('daemon', st.code === 0 && st.body?.ok === true, 'port=' + daemonPort);

  helper = spawn(node, [helperPath, '--xpi', xpi, '--headless', '--port', String(biDiPort), '--proxy-port', String(proxyPort), '--daemon-port', String(daemonPort), '--esbuild', esbuild, '--tmp', tmpRoot], { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let helperOut = '';
  helper.stdout.on('data', (c) => { helperOut += String(c); });
  helper.stderr.on('data', (c) => { helperOut += String(c); });
  for (let i = 0; i < 120 && !helperOut.includes('"enhanced": true'); i += 1) await sleep(500);
  record('helper-ready', helperOut.includes('"enhanced": true'), helperOut.slice(0, 120).replace(/\s+/g, ' '));
  await sleep(6000);

  const opened = await cli(['open', pageUrl, '--observe', '--full']);
  sessionId = opened.body?.result?.sessionId || '';
  record('open', opened.code === 0 && Boolean(sessionId), 'session=' + sessionId);
  const browsers = await cli(['browsers']);
  record('extension-connected', (browsers.body?.result?.browsers || []).length >= 1, 'browsers=' + (browsers.body?.result?.browsers || []).length);

  const clickTrusted = await cli(['click', '#b', '--trusted', '--session', sessionId]);
  record('trusted-click', clickTrusted.code === 0 && clickTrusted.body?.result?.via === 'bidi' && clickTrusted.body?.result?.input_fidelity === 'trusted', clickTrusted.out.slice(0, 160));
  const read1 = await cli(['evaluate', 'document.getElementById("out").textContent', '--session', sessionId]);
  record('isTrusted-true', read1.body?.result?.value === 'trusted:true', String(read1.body?.result?.value));

  const clickDefault = await cli(['click', '#b', '--session', sessionId]);
  record('default-click-bidi', clickDefault.code === 0 && clickDefault.body?.result?.via === 'bidi', clickDefault.out.slice(0, 160));
  const read2 = await cli(['evaluate', 'document.getElementById("out").textContent', '--session', sessionId]);
  record('default-click-trusted', read2.body?.result?.value === 'trusted:true', String(read2.body?.result?.value));

  await cli(['evaluate', "console.log('enh-browser-log')", '--session', sessionId]);
  await sleep(600);
  const con = await cli(['console', '--include-browser', '--session', sessionId]);
  const conEntries = con.body?.result?.entries || [];
  record('console-include-browser', con.code === 0 && conEntries.some((e) => String(e.text || '').includes('enh-browser-log')) && con.body?.result?.browser?.enabled === true, con.out.slice(0, 180));

  const em = await cli(['emulate', '--width', '390', '--height', '844', '--dpr', '2', '--ua', 'EnhancedUA/1.0', '--session', sessionId]);
  record('emulate', em.code === 0 && em.body?.result?.applied?.viewport?.width === 390 && em.body?.result?.applied?.userAgent === 'EnhancedUA/1.0', em.out.slice(0, 180));
  const probe = await cli(['evaluate', 'JSON.stringify({ua:navigator.userAgent,innerWidth:innerWidth,innerHeight:innerHeight,dpr:devicePixelRatio})', '--session', sessionId]);
  let metrics = {};
  try { metrics = JSON.parse(String(probe.body?.result?.value || '{}')); } catch { metrics = {}; }
  record('emulate-applied', metrics.ua === 'EnhancedUA/1.0' && metrics.innerWidth === 390 && metrics.dpr === 2, JSON.stringify(metrics));

  const emReset = await cli(['emulate', '--reset', '--session', sessionId]);
  const probe2 = await cli(['evaluate', 'JSON.stringify({innerWidth:innerWidth,dpr:devicePixelRatio})', '--session', sessionId]);
  let metrics2 = {};
  try { metrics2 = JSON.parse(String(probe2.body?.result?.value || '{}')); } catch { metrics2 = {}; }
  record('emulate-reset', emReset.code === 0 && metrics2.innerWidth >= 1000 && metrics2.dpr === 1, JSON.stringify(metrics2));
} catch (error) {
  record('fatal', false, String((error && error.stack) || error).slice(0, 240));
} finally {
  try { if (sessionId) await cli(['session', 'stop', '--session', sessionId]); } catch { /* ignore */ }
  try { if (helper) spawnSync('taskkill', ['/PID', String(helper.pid), '/T', '/F'], { stdio: 'ignore' }); } catch { /* ignore */ }
  try { await cli(['daemon', 'stop']); } catch { /* ignore */ }
  server.close();
}
const failed = results.filter((r) => !r.ok).length;
console.log('\n结果：' + (results.length - failed) + '/' + results.length + ' 通过，' + failed + ' 失败');
if (outPath) {
  const resolved = path.resolve(outPath);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });
  fs.writeFileSync(resolved, JSON.stringify({ schema: 'bridge.firefox-enhanced-e2e/1', capturedAt: new Date().toISOString(), passed: results.length - failed, failed, total: results.length, results }, null, 2) + '\n', 'utf8');
}
setTimeout(() => process.exit(failed ? 1 : 0), 300);
