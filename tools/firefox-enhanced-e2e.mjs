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

const html = '<!doctype html><title>Enhanced Fixture</title><button id="b">Trusted</button><input id="file" type="file"><button id="pick" onclick="document.getElementById(&quot;file&quot;).click()">pick</button><input id="name" oninput="window.__inputTrusted=event.isTrusted" onkeydown="window.__keyTrusted=event.isTrusted"><div id="h5src" draggable="true" style="width:60px;height:30px;background:#ddd">h5</div><div id="h5dst" style="width:100px;height:60px;background:#eef;margin-top:10px">drop</div><div id="dragsrc" style="width:60px;height:30px;background:#ccc">src</div><div id="dragdst" style="width:100px;height:60px;background:#eee;margin-top:10px">dst</div><button id="alert-btn" onclick="alert(&quot;enh-alert&quot;)">Alert</button><a id="leave" href="/next">leave</a><div id="out">idle</div><div id="tall" style="height:1600px">tall</div><script>document.getElementById("b").addEventListener("click", (e) => { document.getElementById("out").textContent = "trusted:" + e.isTrusted; }); document.addEventListener("pointerdown", (e) => { if (e.target && e.target.id === "dragsrc") { window.__dragDown = e.isTrusted; window.__dragCtrl = e.ctrlKey; } }); document.addEventListener("pointerup", (e) => { if (window.__dragDown !== undefined) window.__dragUp = e.isTrusted; }); window.addEventListener("beforeunload", (e) => { e.preventDefault(); e.returnValue = ""; }); window.addEventListener("wheel", (e) => { window.__wheelTrusted = e.isTrusted; }, { passive: true }); document.getElementById("h5src").addEventListener("dragstart", (e) => { window.__h5Drag = true; try { e.dataTransfer.setData("text/plain", "h5"); } catch {} }); document.getElementById("h5dst").addEventListener("dragover", (e) => { e.preventDefault(); }); document.getElementById("h5dst").addEventListener("drop", (e) => { e.preventDefault(); window.__h5Drop = true; }); </script>';
const server = http.createServer((req, res) => { res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' }); res.end(html); });
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const pageUrl = 'http://127.0.0.1:' + server.address().port + '/';
let sessionId = '';
try {
  const st = await cli(['status']);
  record('daemon', st.code === 0 && st.body?.ok === true, 'port=' + daemonPort);

  const enhance = await cli(['browser', 'enhance', '--wait', '--headless', '--esbuild', esbuild, '--xpi', xpi, '--port', String(daemonPort), '--proxy-port', String(proxyPort), '--bidi-port', String(biDiPort), '--daemon-port', String(daemonPort)]);
  record('browser-enhance', enhance.code === 0 && enhance.body?.result?.mode === 'enhanced', enhance.out.slice(0, 160));
  await sleep(6000);

  const opened = await cli(['open', pageUrl, '--observe', '--full']);
  sessionId = opened.body?.result?.sessionId || '';
  record('open', opened.code === 0 && Boolean(sessionId), 'session=' + sessionId);
  const browsers = await cli(['browsers']);
  record('extension-connected', (browsers.body?.result?.browsers || []).length >= 1, 'browsers=' + (browsers.body?.result?.browsers || []).length);

  const wheelTrusted = await cli(['wheel', '--delta-y', '500', '--trusted', '--session', sessionId]);
  record('trusted-wheel', wheelTrusted.code === 0 && wheelTrusted.body?.result?.via === 'bidi' && wheelTrusted.body?.result?.input_fidelity === 'trusted', wheelTrusted.out.slice(0, 220));
  const scrollProbe = await cli(['evaluate', 'window.scrollY', '--session', sessionId]);
  record('trusted-wheel-scrolled', Number(scrollProbe.body?.result?.value || 0) > 0, String(scrollProbe.body?.result?.value));
  const wheelProbe = await cli(['evaluate', 'String(window.__wheelTrusted)', '--session', sessionId]);
  record('trusted-wheel-isTrusted', wheelProbe.body?.result?.value === 'true', String(wheelProbe.body?.result?.value));
  await cli(['evaluate', 'window.scrollTo(0,0)', '--session', sessionId]);

  const clickTrusted = await cli(['click', '#b', '--trusted', '--session', sessionId]);
  record('trusted-click', clickTrusted.code === 0 && clickTrusted.body?.result?.via === 'bidi' && clickTrusted.body?.result?.input_fidelity === 'trusted', clickTrusted.out.slice(0, 160));
  const read1 = await cli(['evaluate', 'document.getElementById("out").textContent', '--session', sessionId]);
  record('isTrusted-true', read1.body?.result?.value === 'trusted:true', String(read1.body?.result?.value));

  const fillTrusted = await cli(['fill', '#name', '--value', 'Enhanced', '--trusted', '--session', sessionId]);
  record('trusted-fill', fillTrusted.code === 0 && fillTrusted.body?.result?.via === 'bidi' && fillTrusted.body?.result?.input_fidelity === 'trusted' && fillTrusted.body?.result?.actual_value === 'Enhanced', fillTrusted.out.slice(0, 200));
  const inputProbe = await cli(['evaluate', 'String(window.__inputTrusted)+":"+document.getElementById("name").value', '--session', sessionId]);
  record('trusted-fill-isTrusted', inputProbe.body?.result?.value === 'true:Enhanced', String(inputProbe.body?.result?.value));

  const pressTrusted = await cli(['press', 'x', '#name', '--trusted', '--session', sessionId]);
  record('trusted-press', pressTrusted.code === 0 && pressTrusted.body?.result?.via === 'bidi' && pressTrusted.body?.result?.input_fidelity === 'trusted', pressTrusted.out.slice(0, 160));
  const pressProbe = await cli(['evaluate', 'String(window.__keyTrusted)+":"+document.getElementById("name").value', '--session', sessionId]);
  record('trusted-press-isTrusted', pressProbe.body?.result?.value === 'true:Enhancedx', String(pressProbe.body?.result?.value));

  const dragTrusted = await cli(['drag', '#dragsrc', '--to', '#dragdst', '--trusted', '--duration', '100ms', '--session', sessionId]);
  record('trusted-drag', dragTrusted.code === 0 && dragTrusted.body?.result?.via === 'bidi' && dragTrusted.body?.result?.input_fidelity === 'trusted', dragTrusted.out.slice(0, 200));
  const dragProbe = await cli(['evaluate', 'String(window.__dragDown)+":"+String(window.__dragUp)', '--session', sessionId]);
  record('trusted-drag-isTrusted', dragProbe.body?.result?.value === 'true:true', String(dragProbe.body?.result?.value));
  await cli(['evaluate', 'window.__dragCtrl = undefined', '--session', sessionId]);
  const dragCtrl = await cli(['drag', '#dragsrc', '--to', '#dragdst', '--trusted', '--modifiers', 'ctrl', '--session', sessionId]);
  await sleep(200);
  const ctrlProbe = await cli(['evaluate', 'String(Boolean(window.__dragCtrl))', '--session', sessionId]);
  record('trusted-drag-modifiers', dragCtrl.code === 0 && dragCtrl.body?.result?.via === 'bidi' && ctrlProbe.body?.result?.value === 'true', String(ctrlProbe.body?.result?.value) + ' ' + dragCtrl.out.slice(0, 100));
  const h5drag = await cli(['drag', '#h5src', '--to', '#h5dst', '--trusted', '--session', sessionId]);
  await sleep(400);
  const h5Probe = await cli(['evaluate', 'String(Boolean(window.__h5Drag))+":"+String(Boolean(window.__h5Drop))', '--session', sessionId]);
  record('drag-html5-fallback', h5drag.code === 0 && h5Probe.body?.result?.value === 'true:true', String(h5Probe.body?.result?.value) + ' ' + h5drag.out.slice(0, 120));


  const clickDefault = await cli(['click', '#b', '--session', sessionId]);
  record('default-click-bidi', clickDefault.code === 0 && clickDefault.body?.result?.via === 'bidi', clickDefault.out.slice(0, 160));
  const read2 = await cli(['evaluate', 'document.getElementById("out").textContent', '--session', sessionId]);
  record('default-click-trusted', read2.body?.result?.value === 'trusted:true', String(read2.body?.result?.value));

  await cli(['evaluate', "console.log('enh-browser-log')", '--session', sessionId]);
  await sleep(600);
  const con = await cli(['console', '--include-browser', '--session', sessionId]);
  const conEntries = con.body?.result?.entries || [];
  record('console-include-browser', con.code === 0 && conEntries.some((e) => String(e.text || '').includes('enh-browser-log')) && con.body?.result?.browser?.enabled === true, con.out.slice(0, 180));

  const alertClick = await cli(['click', '#alert-btn', '--session', sessionId]);
  await sleep(600);
  const alertDialogs = await cli(['dialog', 'list', '--session', sessionId]);
  const alertEntries = alertDialogs.body?.result?.dialogs || [];
  const alertEntry = alertEntries.filter((d) => d.type === 'alert' && d.message === 'enh-alert').slice(-1)[0] || {};
  record('native-alert-dialog', alertClick.code === 0 && alertEntry.action === 'dismiss' && alertEntry.auto === true && alertDialogs.body?.result?.mode === 'bidi', JSON.stringify({ action: alertEntry.action, auto: alertEntry.auto, mode: alertDialogs.body?.result?.mode, error: alertEntry.error || null }));

  const leaveClick = await cli(['click', '#leave', '--session', sessionId]);
  await sleep(900);
  const dialogs = await cli(['dialog', 'list', '--session', sessionId]);
  const dialogEntries = dialogs.body?.result?.dialogs || [];
  const bu = dialogEntries.filter((d) => d.type === 'beforeUnload').slice(-1)[0] || {};
  record('beforeunload-bidi-dialog', leaveClick.code === 0 && Boolean(bu.id) && bu.action === 'dismiss', JSON.stringify({ action: bu.action, error: bu.error || null, auto: bu.auto }));
  const stillHere = await cli(['evaluate', 'location.pathname', '--session', sessionId]);
  record('beforeunload-stayed', stillHere.body?.result?.value === '/', String(stillHere.body?.result?.value));

  const em = await cli(['emulate', '--width', '390', '--height', '844', '--dpr', '2', '--ua', 'EnhancedUA/1.0', '--locale', 'de-DE', '--timezone', 'Asia/Tokyo', '--geolocation', '35.68,139.76', '--session', sessionId]);
  record('emulate', em.code === 0 && em.body?.result?.applied?.viewport?.width === 390 && em.body?.result?.applied?.userAgent === 'EnhancedUA/1.0', em.out.slice(0, 240));
  const probe = await cli(['evaluate', 'JSON.stringify({ua:navigator.userAgent,innerWidth:innerWidth,innerHeight:innerHeight,dpr:devicePixelRatio,lang:navigator.language,tz:Intl.DateTimeFormat().resolvedOptions().timeZone,offset:new Date().getTimezoneOffset()})', '--session', sessionId]);
  let metrics = {};
  try { metrics = JSON.parse(String(probe.body?.result?.value || '{}')); } catch { metrics = {}; }
  record('emulate-applied', metrics.ua === 'EnhancedUA/1.0' && metrics.innerWidth === 390 && metrics.dpr === 2, JSON.stringify(metrics));
  record('emulate-locale', metrics.lang === 'de-DE', String(metrics.lang));
  record('emulate-timezone', metrics.tz === 'Asia/Tokyo' && metrics.offset === -540, JSON.stringify({ tz: metrics.tz, offset: metrics.offset }));
  await cli(['evaluate', 'navigator.geolocation.getCurrentPosition((p) => { window.__geo = JSON.stringify({ lat: p.coords.latitude, lon: p.coords.longitude }); }, () => { window.__geo = "err"; })', '--session', sessionId]);
  await sleep(250);
  const geoProbe = await cli(['evaluate', 'window.__geo || ""', '--session', sessionId]);
  let geo = {};
  try { geo = JSON.parse(String(geoProbe.body?.result?.value || '{}')); } catch { geo = {}; }
  record('emulate-geolocation', geo.lat === 35.68 && geo.lon === 139.76, JSON.stringify(geo));

  const emReset = await cli(['emulate', '--reset', '--session', sessionId]);
  const probe2 = await cli(['evaluate', 'JSON.stringify({innerWidth:innerWidth,dpr:devicePixelRatio,lang:navigator.language,tz:Intl.DateTimeFormat().resolvedOptions().timeZone})', '--session', sessionId]);
  let metrics2 = {};
  try { metrics2 = JSON.parse(String(probe2.body?.result?.value || '{}')); } catch { metrics2 = {}; }
  record('emulate-reset', emReset.code === 0 && metrics2.innerWidth >= 1000 && metrics2.dpr === 1 && metrics2.lang !== 'de-DE' && metrics2.tz !== 'Asia/Tokyo', JSON.stringify(metrics2));

  const uploadFile = path.join(tmpRoot, 'bd-ff-enhanced-upload-' + stamp + '.txt');
  fs.writeFileSync(uploadFile, 'enhanced upload', 'utf8');
  const uploadDirect = await cli(['upload', '#file', '--file', uploadFile, '--session', sessionId]);
  record('upload', uploadDirect.code === 0 && (uploadDirect.body?.result?.names || []).includes(path.basename(uploadFile)), uploadDirect.out.slice(0, 160));
  const uploadChooser = await cli(['upload', '#pick', '--file', uploadFile, '--session', sessionId]);
  record('upload-chooser', uploadChooser.code === 0 && (uploadChooser.body?.result?.names || []).includes(path.basename(uploadFile)), uploadChooser.out.slice(0, 180));

  const vStart = await cli(['video', 'start', '--duration', '10s', '--session', sessionId]);
  const vStarted = vStart.body?.result || {};
  record('video-start-native', vStart.code === 0 && vStarted.mode === 'bidi-native' && vStarted.degraded !== true, vStart.out.slice(0, 180));
  await sleep(1800);
  const vStop = await cli(['video', 'stop', '--session', sessionId]);
  const vStopBody = vStop.body?.result || {};
  const vId = vStopBody.recordingId || '';
  record('video-stop-native', vStop.code === 0 && Boolean(vId) && vStopBody.mime === 'video/webm', vStop.out.slice(0, 160));
  const vPath = path.join(tmpRoot, 'bd-ff-native-video-' + stamp + '.webm');
  let vSave = { code: 1, out: '' };
  if (vId) vSave = await cli(['video', 'save', vId, '--out', vPath, '--overwrite', '--session', sessionId]);
  record('video-save-native', vSave.code === 0 && fs.existsSync(vPath) && fs.statSync(vPath).size > 1000, vSave.out.slice(0, 160));
} catch (error) {
  record('fatal', false, String((error && error.stack) || error).slice(0, 240));
} finally {
  try { if (sessionId) await cli(['session', 'stop', '--session', sessionId]); } catch { /* ignore */ }
  try { await cli(['browser', 'restore-normal']); } catch { /* ignore */ }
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
