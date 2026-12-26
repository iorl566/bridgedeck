#!/usr/bin/env node
// tools/firefox-e2e.mjs — Firefox 真实浏览器冒烟：BiDi 安装临时 XPI + daemon + CLI 全链路。
// 需要本机 Firefox（Firefox 153+）。
import crypto from 'node:crypto';
import fs from 'node:fs';
import http from 'node:http';
import os from 'node:os';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function arg(name, fallback = '') {
  const index = process.argv.indexOf('--' + name);
  return index >= 0 && process.argv[index + 1] ? process.argv[index + 1] : fallback;
}
function findBridge() {
  const candidates = [
    arg('bridge'),
    process.env.BB_BIN,
    path.join(ROOT, 'rust', 'app', 'target', 'debug', 'bridge.exe'),
    path.join(ROOT, 'rust', 'app', 'target', 'release', 'bridge.exe'),
    path.join(ROOT, 'dist', process.platform === 'win32' ? 'bridge.exe' : 'bridge'),
  ].filter(Boolean);
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  throw new Error('找不到 bridge 可执行文件，请用 --bridge <path> 或 BB_BIN 指定');
}
function findFirefox() {
  const candidates = [
    arg('firefox'),
    process.env.FIREFOX,
    'C:/Program Files/Mozilla Firefox/firefox.exe',
    'C:/Program Files (x86)/Mozilla Firefox/firefox.exe',
    '/usr/bin/firefox',
    '/usr/lib/firefox/firefox',
    '/Applications/Firefox.app/Contents/MacOS/firefox',
  ].filter(Boolean);
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate;
  }
  throw new Error('找不到 Firefox，请用 --firefox <path> 或 FIREFOX 指定');
}

const bridge = findBridge();
const firefoxBin = findFirefox();
const esbuild = arg('esbuild') || process.env.ESBUILD || '';
const port = Number(arg('port', String(53100 + Math.floor(Math.random() * 800))));
const debugPort = Number(arg('debug-port', String(9345 + Math.floor(Math.random() * 300))));
const outPath = arg('out');
const stamp = Date.now();
const tmpRoot = arg('tmp', os.tmpdir());
const daemonHome = path.join(tmpRoot, 'bd-ff-daemon-' + stamp);
const profile = path.join(tmpRoot, 'bd-ff-profile-' + stamp);
fs.mkdirSync(daemonHome, { recursive: true });
fs.mkdirSync(profile, { recursive: true });
fs.writeFileSync(
  path.join(profile, 'user.js'),
  [
    'user_pref("browser.shell.checkDefaultBrowser", false);',
    'user_pref("browser.startup.page", 0);',
    'user_pref("browser.startup.homepage", "about:blank");',
    'user_pref("browser.aboutwelcome.enabled", false);',
    'user_pref("datareporting.policy.dataSubmissionEnabled", false);',
    'user_pref("toolkit.telemetry.enabled", false);',
    'user_pref("app.update.enabled", false);',
    'user_pref("remote.prefs.recommended", false);',
    'user_pref("devtools.console.stdout.content", true);',
    'user_pref("devtools.console.stdout.chrome", true);',
    'user_pref("browser.dom.window.dump.enabled", true);',
  ].join('\n') + '\n',
);

const env = { ...process.env, BB_HOME: daemonHome, BB_HOME_RS: daemonHome, BB_PORT: String(port), BB_NO_PROBE: '1' };
const results = [];
function record(name, ok, detail, knownGap = false) {
  results.push({ name, ok: Boolean(ok), knownGap: Boolean(knownGap), detail: String(detail || '').slice(0, 300) });
}

const server = http.createServer((req, res) => {
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  res.end(
    '<!doctype html><html><head><title>Firefox Fixture</title></head><body>'
    + '<h1>Firefox Fixture</h1><label>Name <input id="name" name="name"></label>'
    + '<button id="go" onclick="document.getElementById(\'out\').textContent=\'clicked:\'+document.getElementById(\'name\').value">Go</button>'
    + '<div id="out">idle</div><button id="alert-btn" onclick="alert(\'ff-alert\')">Alert</button>'
    + '<input id="file" type="file"><button id="pick" onclick="document.getElementById(\'file\').click()">pick</button>'
    + '<button id="log-btn" onclick="console.log(&quot;ff-hello&quot;)">log</button>'
    + '<button id="probe-btn" onclick="fetch(&quot;/api/ff-probe&quot;).then((r) => r.text())">probe</button>'
    + '<button id="debug-btn" onclick="fetch(&quot;/api/ff-debug&quot;)">debug</button>'
    + '<button id="ping-btn" onclick="fetch(&quot;/api/ff-rule&quot;).then((r)=>r.text()).then((t)=>{document.getElementById(&quot;rule-out&quot;).textContent=t}).catch(()=>{document.getElementById(&quot;rule-out&quot;).textContent=&quot;error&quot;})">ping</button><div id="rule-out">idle</div>'
    + '<button id="ws-btn" onclick="(()=>{const ws=new WebSocket(&quot;ws://&quot;+location.host+&quot;/ws&quot;);ws.onmessage=(e)=>{document.getElementById(&quot;ws-out&quot;).textContent=String(e.data)};ws.onopen=()=>ws.send(&quot;hello&quot;)})()">ws</button><div id="ws-out">idle</div>'
    + '<table id="people"><thead><tr><th>Name</th><th>City</th></tr></thead><tbody><tr><td>Alice</td><td>Paris</td></tr><tr><td>Bob</td><td>Tokyo</td></tr></tbody></table>'
    + '<div id="tall" style="height:1600px">tall</div></body></html>',
  );
});
server.on('upgrade', (req, socket) => {
  try {
    const key = req.headers['sec-websocket-key'];
    const accept = crypto.createHash('sha1').update(String(key) + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + '\r\n\r\n');
    const sendText = (text) => {
      const payload = Buffer.from(text);
      const head = payload.length < 126 ? Buffer.from([0x81, payload.length]) : Buffer.from([0x81, 126, payload.length >> 8, payload.length & 0xff]);
      socket.write(Buffer.concat([head, payload]));
    };
    sendText('welcome');
    socket.on('data', (chunk) => {
      let offset = 2;
      let len = chunk[1] & 0x7f;
      if (len === 126) { len = chunk.readUInt16BE(2); offset = 4; }
      const mask = chunk.slice(offset, offset + 4);
      offset += 4;
      const payload = Buffer.from(chunk.slice(offset, offset + len));
      for (let i = 0; i < payload.length; i += 1) payload[i] ^= mask[i % 4];
      sendText('echo:' + payload.toString('utf8'));
    });
    socket.on('error', () => {});
  } catch { try { socket.destroy(); } catch { /* ignore */ } }
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const url = `http://127.0.0.1:${server.address().port}/`;

const daemon = spawn(bridge, ['__daemon', '--port', String(port), '--foreground'], {
  env,
  stdio: ['ignore', 'ignore', 'pipe'],
});
let daemonErr = '';
daemon.stderr.on('data', (chunk) => { daemonErr += String(chunk); });
let firefox = null;
let ws = null;
let xpi = arg('xpi');

function cli(args) {
  const r = spawnSync(bridge, args, { env, encoding: 'utf8', timeout: 60000 });
  return { code: r.status, out: String(r.stdout || ''), err: String(r.stderr || '') };
}
function cliAsync(args) {
  return new Promise((resolve) => {
    const child = spawn(bridge, args, { env });
    let out = '';
    let err = '';
    child.stdout.on('data', (chunk) => { out += String(chunk); });
    child.stderr.on('data', (chunk) => { err += String(chunk); });
    child.on('close', (code) => resolve({ code, out, err }));
  });
}
function json(result) {
  try {
    return JSON.parse(result.out);
  } catch {
    return null;
  }
}

async function cleanup() {
  try { ws?.close(); } catch { /* ignore */ }
  try { if (firefox) firefox.kill(); } catch { /* ignore */ }
  try { daemon.kill(); } catch { /* ignore */ }
  server.close();
  await sleep(300);
  for (const dir of [daemonHome, profile]) {
    try { fs.rmSync(dir, { recursive: true, force: true }); } catch { /* ignore */ }
  }
}

try {
  for (let i = 0; i < 50; i += 1) {
    if (fs.existsSync(path.join(daemonHome, 'daemon.json'))) break;
    await sleep(200);
  }
  if (!xpi) {
    xpi = path.join(ROOT, '.tmp', 'bridge-firefox-e2e.xpi');
    const buildArgs = ['tools/build-firefox-extension.mjs', '--port', String(port), '--out', xpi, '--force'];
    if (esbuild) buildArgs.push('--esbuild', esbuild);
    const built = spawnSync(process.execPath, buildArgs, { cwd: ROOT, encoding: 'utf8' });
    if (built.status !== 0) throw new Error('构建 Firefox XPI 失败：' + (built.stderr || built.stdout));
  }
  firefox = spawn(
    firefoxBin,
    ['--headless', '--no-remote', '--profile', profile, '--remote-debugging-port', String(debugPort)],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let ffOut = '';
  firefox.stdout.on('data', (chunk) => { ffOut += String(chunk); });
  firefox.stderr.on('data', () => {});

  for (let i = 0; i < 40; i += 1) {
    try {
      ws = await new Promise((resolve, reject) => {
        const socket = new WebSocket(`ws://127.0.0.1:${debugPort}/session`);
        socket.addEventListener('open', () => resolve(socket));
        socket.addEventListener('error', () => reject(new Error('ws error')));
        setTimeout(() => reject(new Error('ws timeout')), 2000);
      });
      break;
    } catch {
      await sleep(500);
    }
  }
  if (!ws) throw new Error('无法连接 Firefox WebDriver BiDi');
  let messageId = 0;
  const pending = new Map();
  ws.addEventListener('message', (event) => {
    const msg = JSON.parse(String(event.data));
    if (msg.id && pending.has(msg.id)) {
      const entry = pending.get(msg.id);
      pending.delete(msg.id);
      if (msg.type === 'error') entry.reject(new Error(JSON.stringify(msg)));
      else entry.resolve(msg.result);
    }
  });
  const bidi = (method, params) => new Promise((resolve, reject) => {
    messageId += 1;
    const current = messageId;
    pending.set(current, { resolve, reject });
    ws.send(JSON.stringify({ id: current, method, params }));
    setTimeout(() => {
      if (pending.has(current)) {
        pending.delete(current);
        reject(new Error('timeout ' + method));
      }
    }, 30000);
  });
  await bidi('session.new', { capabilities: { alwaysMatch: {} } });
  await bidi('webExtension.install', { extensionData: { type: 'path', path: xpi } });
  await sleep(3000);
  record('bidi-install', true, 'extension installed');

  let browserCount = 0;
  const status = json(cli(['status', '--json'])) || {};
  browserCount = (status.result?.browsers || []).length;
  record('extension-connected', browserCount >= 1, 'browsers=' + browserCount);

  const opened = await cliAsync(['open', url, '--observe', '--full', '--json']);
  const openBody = json(opened) || {};
  const sessionId = openBody.result?.sessionId || '';
  const observationText = openBody.result?.observation?.observation || '';
  record('open-observe', opened.code === 0 && observationText.includes('Firefox Fixture'), observationText.slice(0, 80));
  record('vom-controls', observationText.includes('textbox') && observationText.includes('button'), observationText.slice(0, 80));

  const alertClick = cli(['click', '--selector', '#alert-btn', '--session', sessionId, '--json']);
  record('dialog-click', alertClick.code === 0, alertClick.out.slice(0, 120));
  const dialogList = cli(['dialog', 'list', '--session', sessionId, '--json']);
  const dialogEntries = json(dialogList)?.result?.dialogs || [];
  record('dialog-hook', dialogEntries.some((item) => item.message === 'ff-alert' && item.action === 'dismiss'), dialogList.out.slice(0, 160));
  const trusted = cli(['click', '--selector', '#go', '--trusted', '--session', sessionId, '--json']);
  record('trusted-requires-enhanced', trusted.code === 1 && json(trusted)?.error?.code === 'E_USER_ABORTED', trusted.out.slice(0, 160));
  const fill = cli(['fill', '--selector', '#name', '--value', 'Alice', '--session', sessionId, '--json']);
  record('fill', fill.code === 0 && json(fill)?.result?.actual_value === 'Alice', fill.out.slice(0, 120));
  record('input-fidelity', json(fill)?.result?.input_fidelity === 'synthetic', String(json(fill)?.result?.input_fidelity || ''));
  const click = cli(['click', '--selector', '#go', '--session', sessionId, '--json']);
  record('click', click.code === 0, click.out.slice(0, 120));
  const read = cli(['read', '#out', '--session', sessionId, '--json']);
  record('read', read.code === 0 && json(read)?.result?.fields?.[0]?.value === 'clicked:Alice', read.out.slice(0, 140));
  const getHtml = cli(['get-html', '--selector', '#out', '--session', sessionId, '--json']);
  record('get-html', getHtml.code === 0 && JSON.stringify(json(getHtml)?.result || {}).includes('clicked:Alice'), getHtml.out.slice(0, 140));
  const syncBase = cli(['sync', '--session', sessionId, '--json']);
  const syncBaseResult = json(syncBase)?.result || {};
  record('sync-diff-baseline', syncBase.code === 0 && Boolean(syncBaseResult.observation?.text)
    && syncBaseResult.observation?.strategy !== 'incremental_diff', syncBase.out.slice(0, 140));
  cli(['fill', '--selector', '#name', '--value', 'Bob', '--session', sessionId, '--json']);
  cli(['click', '--selector', '#go', '--session', sessionId, '--json']);
  await sleep(400);
  const syncDiff = cli(['sync', '--session', sessionId, '--json']);
  const syncDiffResult = json(syncDiff)?.result || {};
  const syncDiffText = String(syncDiffResult.observation?.text || '');
  record('sync-vom-diff', syncDiff.code === 0 && syncDiffResult.observation?.strategy === 'incremental_diff'
    && syncDiffText.includes('@vom-diff 1') && syncDiffText.includes('strategy=incremental_diff')
    && syncDiffText.includes('clicked:Bob'), syncDiff.out.slice(0, 220));
  cli(['fill', '--selector', '#name', '--value', 'Carol', '--session', sessionId, '--json']);
  const stepDiff = cli(['step', 'click', '--selector', '#go', '--session', sessionId, '--json']);
  const stepDiffResult = json(stepDiff)?.result || {};
  const stepDiffText = String(stepDiffResult.observation?.text || '');
  record('step-vom-diff', stepDiff.code === 0 && stepDiffResult.observation?.strategy === 'incremental_diff'
    && stepDiffText.includes('@vom-diff 1'), stepDiff.out.slice(0, 200));
  cli(['fill', '--selector', '#name', '--value', 'Dave', '--session', sessionId, '--json']);
  const planDiff = cli(['plan', '--steps', JSON.stringify([{ method: 'click', params: { selector: '#go' } }]), '--session', sessionId, '--json']);
  const planDiffResult = json(planDiff)?.result || {};
  const planDiffText = String(planDiffResult.observation?.text || '');
  record('plan-vom-diff', planDiff.code === 0 && planDiffResult.observation?.strategy === 'incremental_diff'
    && planDiffText.includes('@vom-diff 1') && planDiffText.includes('clicked:Dave'), planDiff.out.slice(0, 200));
  const extract = cli(['extract', '--selector', '#people', '--session', sessionId, '--json']);
  const extractBody = json(extract)?.result || {};
  record('extract', extract.code === 0 && extractBody.rowCount === 2 && extractBody.rows?.[0]?.c1 === 'Alice', extract.out.slice(0, 180));
  const syncFind = cli(['sync', '--session', sessionId, '--find', 'Firefox', '--json']);
  const syncFindResult = (json(syncFind) || {}).result || {};
  record('sync-find', syncFind.code === 0 && Array.isArray(syncFindResult.matchedLines) && syncFindResult.matchedLines.length > 0 && String(syncFindResult.observation || '').includes('Firefox'), syncFind.out.slice(0, 160));
  const syncLines = cli(['sync', '--session', sessionId, '--start-line', '1', '--line-count', '5', '--json']);
  const syncLinesResult = (json(syncLines) || {}).result || {};
  const syncLinesText = JSON.stringify(syncLinesResult);
  record('sync-start-line', syncLines.code === 0 && (syncLinesText.includes('@vom') || syncLinesText.includes('Firefox') || syncLinesText.includes('lines')), syncLines.out.slice(0, 140));
  const diagnosticsPath = path.join(tmpRoot, 'bd-ff-diagnostics-' + stamp + '.zip');
  const diagnostics = cli(['diagnostics', 'export', '--output', diagnosticsPath, '--json']);
  const diagnosticsOk = diagnostics.code === 0 && fs.existsSync(diagnosticsPath) && fs.statSync(diagnosticsPath).size > 64
    && fs.readFileSync(diagnosticsPath).subarray(0, 4).toString('latin1') === 'PK\u0003\u0004';
  record('diagnostics-export', diagnosticsOk, diagnostics.out.slice(0, 120));
  const syncFullPath = path.join(tmpRoot, 'bd-ff-sync-full-' + stamp + '.txt');
  const syncFull = cli(['sync', '--session', sessionId, '--find', 'Firefox', '--save-full', syncFullPath, '--json']);
  record('sync-save-full', syncFull.code === 0 && fs.existsSync(syncFullPath) && fs.statSync(syncFullPath).size > 0, syncFull.out.slice(0, 120));

  const syncPlain = cli(['sync', '--session', sessionId, '--json']);
  const syncPlainResult = (json(syncPlain) || {}).result || {};
    record('sync-compact', syncPlain.code === 0 && Boolean(syncPlainResult.observation && typeof syncPlainResult.observation.text === 'string' && syncPlainResult.observation.text.length > 0 && syncPlainResult.observation.text.length <= 6144), JSON.stringify({ code: syncPlain.code, textLen: syncPlainResult.observation && String(syncPlainResult.observation.text || '').length }).slice(0, 160));
  const evaluate = cli(['evaluate', 'document.title', '--session', sessionId, '--json']);
  record('evaluate-requires-enhanced', evaluate.code !== 0 && ['E_USER_ABORTED', 'E_NOT_SUPPORTED'].includes(json(evaluate)?.error?.code), evaluate.out.slice(0, 160));
  // Firefox 的 console hook 在第一次读取时注入；先预热一次，确保后续日志被捕获。
  cli(['click', '#log-btn', '--session', sessionId, '--json']);
  await sleep(200);
  const consoleResult = cli(['console', '--session', sessionId, '--json']);
  record('console', consoleResult.code === 0 && JSON.stringify(json(consoleResult)?.result?.entries || []).includes('ff-hello'), consoleResult.out.slice(0, 140));
  const snapshot = cli(['snapshot', '--session', sessionId, '--json']);
  record('snapshot', snapshot.code === 0 && String(json(snapshot)?.result?.text || '').includes('Firefox Fixture'), snapshot.out.slice(0, 100));
  const wait = cli(['wait-for-element', '#out', '--state', 'visible', '--timeout', '3s', '--session', sessionId, '--json']);
  record('wait-for-element', wait.code === 0 && json(wait)?.result?.satisfied === true, wait.out.slice(0, 120));
  const shotPath = path.join(tmpRoot, 'bd-ff-shot-' + stamp + '.png');
  const shot = cli(['screenshot', '--out', shotPath, '--session', sessionId, '--json']);
  record('screenshot', shot.code === 0 && fs.existsSync(shotPath) && fs.statSync(shotPath).size > 1000, shot.out.slice(0, 120));
  const newTab = cli(['tab', 'new', url + '?bg=1', '--session', sessionId, '--json']);
  await sleep(600);
  const newTabId = json(newTab)?.result?.tabId;
  const tabList = cli(['tab', 'list', '--session', sessionId, '--json']);
  const tabResult = json(tabList)?.result || {};
  const allTabs = Array.isArray(tabResult.tabs) ? tabResult.tabs
    : (Array.isArray(tabResult.tabs?.tabs) ? tabResult.tabs.tabs
      : (tabResult.windows || []).flatMap((win) => win.tabs || []));
  const originalTabId = (allTabs.find((tab) => !String(tab.url || '').includes('?bg=1')) || {}).tabId ?? opened.body?.result?.tabId;
  if (newTabId) cli(['tab', 'select', String(newTabId), '--session', sessionId, '--json']);
  await sleep(300);
  const bgShotPath = path.join(tmpRoot, 'bd-ff-bgshot-' + stamp + '.png');
  const bgShot = cli(['screenshot', '--tab-id', String(originalTabId), '--out', bgShotPath, '--session', sessionId, '--json']);
  record('screenshot-background', bgShot.code === 0 && fs.existsSync(bgShotPath) && fs.statSync(bgShotPath).size > 1000, bgShot.out.slice(0, 140));
  if (newTabId) cli(['tab', 'close', String(newTabId), '--session', sessionId, '--json']);
  const fullShotPath = path.join(tmpRoot, 'bd-ff-fullshot-' + stamp + '.png');
  const fullShot = cli(['screenshot', '--full-page', '--out', fullShotPath, '--session', sessionId, '--json']);
  record('screenshot-full-page', fullShot.code === 0 && fs.existsSync(fullShotPath) && fs.statSync(fullShotPath).size > 1000 && Number(json(fullShot)?.result?.height || 0) > 1200, String(json(fullShot)?.result?.height || fullShot.out.slice(0, 100)));

  const uploadFile = path.join(tmpRoot, 'bd-ff-upload-' + stamp + '.txt');
  fs.writeFileSync(uploadFile, 'firefox upload', 'utf8');
  const upload = cli(['upload', '#file', '--file', uploadFile, '--session', sessionId, '--json']);
  const uploadBody = json(upload)?.result || {};
  record('upload', upload.code === 0 && (uploadBody.names || []).includes(path.basename(uploadFile)), upload.out.slice(0, 160));
  const uploadChooserFile = path.join(tmpRoot, 'bd-ff-chooser-' + stamp + '.txt');
  fs.writeFileSync(uploadChooserFile, 'firefox chooser', 'utf8');
  const uploadChooser = cli(['upload', '#pick', '--file', uploadChooserFile, '--session', sessionId, '--json']);
  const chooserBody = json(uploadChooser)?.result || {};
  record('upload-chooser', uploadChooser.code === 0 && (chooserBody.names || []).includes(path.basename(uploadChooserFile)), uploadChooser.out.slice(0, 180));

  const recStart = cli(['record', 'start', '--include-agent', '--session', sessionId, '--json']);
  cli(['click', '#go', '--session', sessionId, '--json']);
  await sleep(400);
  const recStop = cli(['record', 'stop', '--session', sessionId, '--json']);
  const recEvents = Number(json(recStop)?.result?.recording?.events ?? json(recStop)?.result?.events ?? 0);
  record('record', recStart.code === 0 && recStop.code === 0 && recEvents >= 1, recStop.out.slice(0, 160));

  const netStart = cli(['network', 'start', '--bodies', '--session', sessionId, '--json']);
  record('network-start', netStart.code === 0, netStart.out.slice(0, 120));
  cli(['click', '#probe-btn', '--session', sessionId, '--json']);
  await sleep(1200);
  const netList = cli(['network', 'list', '--session', sessionId, '--json']);
  const netEntries = json(netList)?.result?.entries || [];
  const probeEntry = netEntries.find((item) => String(item.url || '').includes('/api/ff-probe'));
  record('network-capture', Boolean(probeEntry) && probeEntry.status === 200, JSON.stringify(probeEntry || {}).slice(0, 160));
  let netDetail = null;
  if (probeEntry) {
    netDetail = cli(['network', 'detail', String(probeEntry.id), '--session', sessionId, '--json']);
  }
  record(
    'network-body',
    Boolean(netDetail) && String(json(netDetail)?.result?.responseBody || '').includes('Firefox Fixture'),
    JSON.stringify(json(netDetail)?.result || {}).slice(0, 300),
  );
  record('network-stop', cli(['network', 'stop', '--session', sessionId, '--json']).code === 0, 'stop');

  const videoStart = cli(['video', 'start', '--duration', '10s', '--session', sessionId, '--json']);
  record('video-start', videoStart.code === 0 && json(videoStart)?.result?.degraded === true, videoStart.out.slice(0, 140));
  await sleep(2200);
  const videoStop = cli(['video', 'stop', '--session', sessionId, '--json']);
  const videoStopBody = json(videoStop) || {};
  const videoId = videoStopBody.result?.recordingId || '';
  record('video-stop', videoStop.code === 0 && Boolean(videoId), videoStop.out.slice(0, 140));
  const videoPath = path.join(tmpRoot, 'bd-ff-video-' + stamp + '.mp4');
  let videoSave = { code: 1, out: '' };
  if (videoId) videoSave = cli(['video', 'save', videoId, '--out', videoPath, '--overwrite', '--session', sessionId, '--json']);
  record('video-save', videoSave.code === 0 && fs.existsSync(videoPath) && fs.statSync(videoPath).size > 1000, videoSave.out.slice(0, 140));

  const debugStart = cli(['debug', 'start', '--name', 'firefox-smoke', '--session', sessionId, '--json']);
  record('debug-start', debugStart.code === 0, debugStart.out.slice(0, 120));
  cli(['click', '#debug-btn', '--session', sessionId, '--json']);
  await sleep(1200);
  const debugRequests = cli(['debug', 'requests', '--session', sessionId, '--json']);
  const debugEntries = json(debugRequests)?.result?.entries || [];
  record('debug-requests', debugEntries.some((item) => String(item.url || '').includes('/api/ff-debug')), debugRequests.out.slice(0, 140));
  const debugOperations = cli(['debug', 'operations', '--limit', '10', '--session', sessionId, '--json']);
  record('debug-operations', debugOperations.code === 0, debugOperations.out.slice(0, 140));
  cli(['click', '#ws-btn', '--session', sessionId, '--json']);
  await sleep(1400);
  const wsPage = cli(['read', '#ws-out', '--session', sessionId, '--json']);
  record('ws-page', String(json(wsPage)?.result?.fields?.[0]?.value || '').includes('echo:hello'), wsPage.out.slice(0, 160));
  const wsDebug = cli(['debug', 'ws', '--session', sessionId, '--json']);
  const wsJson = JSON.stringify(json(wsDebug)?.result || {});
  record('ws-capture', wsDebug.code === 0 && wsJson.includes('hello') && wsJson.includes('echo:hello'), wsDebug.out.slice(0, 220));
  record('debug-stop', cli(['debug', 'stop', '--session', sessionId, '--json']).code === 0, 'stop');

  const ruleAdd = cli(['debug', 'rule_add', '--rule', JSON.stringify({ urlPattern: '*/api/ff-rule*', action: 'fulfill', status: 200, headers: { 'content-type': 'text/plain' }, body: 'bad' }), '--session', sessionId, '--json']);
  record('rule-add', ruleAdd.code === 0, ruleAdd.out.slice(0, 140));
  cli(['click', '#ping-btn', '--session', sessionId, '--json']);
  await sleep(900);
  const ruleFulfill = cli(['read', '#rule-out', '--session', sessionId, '--json']);
  record('rule-fulfill', json(ruleFulfill)?.result?.fields?.[0]?.value === 'bad', ruleFulfill.out.slice(0, 160));
  cli(['debug', 'rule_clear', '--session', sessionId, '--json']);
  cli(['click', '#ping-btn', '--session', sessionId, '--json']);
  await sleep(900);
  const ruleClear = cli(['read', '#rule-out', '--session', sessionId, '--json']);
  record('rule-clear', ruleClear.code === 0 && json(ruleClear)?.result?.fields?.[0]?.value !== 'bad', ruleClear.out.slice(0, 160));
  cli(['debug', 'rule_add', '--rule', JSON.stringify({ urlPattern: '*/api/ff-rule*', action: 'block' }), '--session', sessionId, '--json']);
  cli(['click', '#ping-btn', '--session', sessionId, '--json']);
  await sleep(900);
  const ruleBlock = cli(['read', '#rule-out', '--session', sessionId, '--json']);
  record('rule-block', json(ruleBlock)?.result?.fields?.[0]?.value === 'error', ruleBlock.out.slice(0, 160));
  cli(['debug', 'rule_clear', '--session', sessionId, '--json']);

  const knownGaps = results.filter((item) => !item.ok && item.knownGap);
  const failed = results.filter((item) => !item.ok && !item.knownGap);
  const summary = {
    schema: 'bridge.firefox-e2e/1',
    at: new Date().toISOString(),
    firefox: firefoxBin,
    bridge,
    xpi: path.basename(xpi),
    port,
    passed: results.length - knownGaps.length - failed.length,
    knownGaps: knownGaps.length,
    failed: failed.length,
    results,
    daemonTail: daemonErr.slice(-300),
  };
  if (outPath) {
    fs.mkdirSync(path.dirname(path.resolve(outPath)), { recursive: true });
    fs.writeFileSync(path.resolve(outPath), JSON.stringify(summary, null, 2));
  }
  console.log(JSON.stringify(summary, null, 2));
  await cleanup();
  process.exit(failed.length ? 1 : 0);
} catch (error) {
  record('fatal', false, error && error.message);
  console.log(JSON.stringify({ schema: 'bridge.firefox-e2e/1', passed: 0, failed: results.length, results, error: String(error && error.stack || error) }, null, 2));
  await cleanup();
  process.exit(1);
}
