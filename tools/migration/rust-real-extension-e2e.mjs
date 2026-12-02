// tools/migration/rust-real-extension-e2e.mjs —— Rust daemon + 真实 0.4.5 扩展（真实 Edge）联调。
//
// 为什么需要：`tools/e2e.mjs` 验证的是 Node 产品链路；Rust 化是否真的能替换 daemon，
// 必须让**真实扩展连 Rust daemon**、用 **Rust CLI** 驱动真实页面才算证据。
//
// 流程：夹具页 HTTP 服务 → Rust bb-daemon（BB_HOME_RS 临时目录）→ 复制 extension/ 并改写
// 端口锚点 → 启动 Edge 加载扩展 → 等扩展连上 → bb-cli 跑 session/navigate/observe/get-html/
// fill/click/read/screenshot/session stop → 断言 → 写 reports/phase3/rust-real-extension-e2e.json
//
// 用法：node tools/migration/rust-real-extension-e2e.mjs [--browser edge] [--keep]
// 前置：target/release/bb-daemon.exe 与 bb-cli.exe 已构建；机器装有 Edge。
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const args = process.argv.slice(2);
const keep = args.includes('--keep');
const browser = (() => {
  const i = args.indexOf('--browser');
  return i >= 0 && args[i + 1] ? args[i + 1] : 'edge';
})();
// 扩展产物目录（默认仓库根 extension/；TS 产物用 apps/extension/.output/chrome-mv3）
const extDir = (() => {
  const i = args.indexOf('--ext-dir');
  return i >= 0 && args[i + 1] ? path.resolve(ROOT, args[i + 1]) : path.join(ROOT, 'extension');
})();
const EXE = process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon';
const CLI = process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli';
const EDGE = 'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe';
const OUT_DIR = path.join(ROOT, 'reports', 'phase3');
fs.mkdirSync(OUT_DIR, { recursive: true });
const JSON_PATH = (() => {
  const i = process.argv.indexOf('--out');
  if (i >= 0 && process.argv[i + 1]) return path.resolve(ROOT, process.argv[i + 1]);
  // TS 扩展产物的证据单独落盘，避免覆盖 0.4.5 产品证据
  return path.join(OUT_DIR, extDir.includes(path.join('apps', 'extension'))
    ? 'rust-real-extension-ts-e2e.json'
    : 'rust-real-extension-e2e.json');
})();
const LOG_PATH = path.join(OUT_DIR, 'rust-real-extension-e2e.log');

const workDir = path.join(ROOT, '.tmp', `rust-real-ext-${Date.now()}`);
const HOME = path.join(workDir, 'home');
const PROFILE = path.join(workDir, 'profile');
const EXT = path.join(workDir, 'ext');
const OUT = path.join(workDir, 'shots');
for (const dir of [HOME, path.join(PROFILE, 'Default'), EXT, OUT]) fs.mkdirSync(dir, { recursive: true });

const logLines = [];
const say = (line) => {
  logLines.push(line);
  console.log(line);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () => new Promise((resolve) => {
  const server = net.createServer();
  server.listen(0, '127.0.0.1', () => {
    const { port } = server.address();
    server.close(() => resolve(port));
  });
});

function finish(report, code) {
  fs.writeFileSync(LOG_PATH, logLines.join('\n') + '\n', 'utf8');
  fs.writeFileSync(JSON_PATH, JSON.stringify(report, null, 2), 'utf8');
  say(JSON.stringify(report, null, 1));
  process.exit(code);
}

if (browser !== 'edge' || !fs.existsSync(EDGE)) {
  finish({
    schema: 'bridge.rust-real-extension/1',
    verdict: 'SKIP',
    reason: `需要 Edge：${EDGE}`,
    capturedAt: new Date().toISOString(),
  }, 2);
}

const daemonBin = path.join(ROOT, 'target', 'release', EXE);
const cliBin = path.join(ROOT, 'target', 'release', CLI);
if (!fs.existsSync(daemonBin) || !fs.existsSync(cliBin)) {
  finish({
    schema: 'bridge.rust-real-extension/1',
    verdict: 'SKIP',
    reason: '缺 target/release/bb-daemon 或 bb-cli（先 cargo build --release）',
    capturedAt: new Date().toISOString(),
  }, 2);
}

// 夹具页
const fixture = http.createServer((_req, res) => {
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
  res.end('<!doctype html><html lang="zh"><head><meta charset="utf-8"><title>RustE2E</title></head>'
    + '<body><h1 id="title">Rust daemon E2E</h1><input id="name" placeholder="姓名">'
    + '<button id="go" onclick="document.getElementById(\'out\').textContent=document.getElementById(\'name\').value">提交</button>'
    + '<div id="out"></div></body></html>');
});
await new Promise((r) => fixture.listen(0, '127.0.0.1', r));
const fixtureUrl = `http://127.0.0.1:${fixture.address().port}/test.html`;

// 扩展副本 + 端口锚点
fs.cpSync(extDir, EXT, { recursive: true });
const anchor = path.join(EXT, 'src', 'ws-client.js');
const anchorText = fs.readFileSync(anchor, 'utf8');
const port = await freePort();
const patched = anchorText.replace(/const PORTS = \[[^\]]*\];/, `const PORTS = [${port}];`);
if (patched === anchorText) {
  finish({
    schema: 'bridge.rust-real-extension/1',
    verdict: 'FAIL',
    reason: '无法改写扩展端口锚点（extension/src/ws-client.js 的 PORTS 行）',
    capturedAt: new Date().toISOString(),
  }, 1);
}
fs.writeFileSync(anchor, patched);

// Rust daemon
const daemon = spawn(daemonBin, ['--port', String(port), '--foreground'], {
  cwd: ROOT,
  env: { ...process.env, BB_HOME_RS: HOME, BB_HOME: path.join(HOME, 'poison') },
  stdio: ['ignore', 'pipe', 'pipe'],
});
let daemonLog = '';
daemon.stdout.on('data', (c) => { daemonLog += String(c); });
daemon.stderr.on('data', (c) => { daemonLog += String(c); });
for (let i = 0; i < 100; i += 1) {
  if (fs.existsSync(path.join(HOME, 'daemon.json'))) break;
  await sleep(100);
}
if (!fs.existsSync(path.join(HOME, 'daemon.json'))) {
  say('daemon 未启动：' + daemonLog.slice(0, 500));
  try { daemon.kill(); } catch { /* ignore */ }
  finish({
    schema: 'bridge.rust-real-extension/1',
    verdict: 'FAIL',
    reason: 'bb-daemon 未写出 daemon.json',
    capturedAt: new Date().toISOString(),
  }, 1);
}
const daemonInfo = JSON.parse(fs.readFileSync(path.join(HOME, 'daemon.json'), 'utf8'));
say(`rust daemon up: port=${daemonInfo.port} version=${daemonInfo.version || '?'}`);

// Edge + 扩展
const edgeArgs = [
  `--user-data-dir=${PROFILE}`,
  '--no-first-run', '--no-default-browser-check', '--disable-sync',
  '--disable-background-networking', '--disable-component-update', '--no-service-autorun',
  '--disable-features=DisableLoadExtensionCommandLineSwitch,FirstRunExperience,msEdgeFirstRunExperience,msEdgeSyncConsent,msEdgeSyncFRE,msEdgeIdentityFRE',
  `--load-extension=${EXT}`,
  '--window-size=1100,800',
  'about:blank',
];
const edge = spawn(EDGE, edgeArgs, { stdio: ['ignore', 'ignore', 'ignore'], windowsHide: false });

function cli(commandArgs, timeoutMs = 60_000) {
  return new Promise((resolve) => {
    const child = spawn(cliBin, commandArgs, {
      cwd: ROOT,
      env: { ...process.env, BB_HOME: HOME, BB_PORT: String(daemonInfo.port), BB_NO_PROBE: '1' },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let out = '';
    const timer = setTimeout(() => { try { child.kill(); } catch { /* ignore */ } }, timeoutMs);
    child.stdout.on('data', (c) => { out += String(c); });
    child.stderr.on('data', (c) => { out += String(c); });
    child.on('close', (code) => { clearTimeout(timer); resolve({ code, out: out.trim() }); });
  });
}

const steps = [];
const record = (step, ok, exit, detail) => {
  steps.push({ step, ok, exit, detail });
  say(`${ok ? 'PASS' : 'FAIL'}  ${step}  exit=${exit}  ${String(detail).slice(0, 160)}`);
};
const step = async (name, commandArgs, check) => {
  const result = await cli(commandArgs);
  let parsed = null;
  try { parsed = JSON.parse(result.out.split('\n').find((l) => l.startsWith('{')) || 'null'); } catch { /* ignore */ }
  const pass = result.code === 0 && check(parsed);
  record(name, pass, result.code, result.out.slice(0, 220));
  return parsed;
};

// 1) 等扩展连上
let connected = false;
for (let i = 0; i < 60; i += 1) {
  await sleep(1000);
  const r = await cli(['browsers', '--json'], 20_000);
  try {
    const parsed = JSON.parse(r.out.split('\n').find((l) => l.startsWith('{')) || '{}');
    if ((parsed.result?.browsers || []).length > 0) { connected = true; break; }
  } catch { /* ignore */ }
}
record('扩展连接 Rust daemon', connected, connected ? 0 : 1, connected ? 'browsers>=1' : '60s 未连上');

let sessionId = null;
if (connected) {
  await step('status', ['status', '--json'], (p) => p?.ok === true && p.result?.compatibility !== undefined);
  const started = await step(
    'session start',
    ['session', 'start', '--url', fixtureUrl, '--json'],
    (p) => p?.ok === true && typeof p.result?.tabId === 'number',
  );
  sessionId = started?.result?.sessionId ?? null;
  const S = sessionId ? ['--session', sessionId] : [];
  await step('navigate', ['navigate', fixtureUrl, ...S, '--json'], (p) => p?.ok === true);
  await step('observe', ['observe', ...S, '--json'], (p) => p?.ok === true && String(p.result?.observation || '').includes('Rust daemon E2E'));
  await step('get-html', ['get-html', ...S, '--json'], (p) => p?.ok === true && String(p.result?.html || '').includes('Rust daemon E2E'));
  await step('fill', ['fill', '#name', '--value', 'RustE2E', ...S, '--json'], (p) => p?.ok === true);
  await step('click', ['click', '#go', ...S, '--json'], (p) => p?.ok === true);
  await step('read #out', ['read', '#out', ...S, '--json'], (p) => p?.ok === true && String(JSON.stringify(p.result || {})).includes('RustE2E'));
  await step('screenshot', ['screenshot', '--out', path.join(OUT, 'page.png'), ...S, '--json'], (p) => p?.ok === true);
  await step('session stop', ['session', 'stop', ...(sessionId ? ['--session', sessionId] : ['--all']), '--json'], (p) => p?.ok === true);
}

const passed = steps.filter((item) => item.ok).length;
const verdict = steps.every((item) => item.ok) ? 'PASS' : 'FAIL';
say('\nverdict: ' + verdict + ' ' + passed + '/' + steps.length);

fixture.close();
try { edge.kill(); } catch { /* ignore */ }
try { daemon.kill(); } catch { /* ignore */ }
await sleep(400);
if (!keep) {
  try { fs.rmSync(workDir, { recursive: true, force: true }); } catch { /* ignore */ }
}

finish({
  schema: 'bridge.rust-real-extension/1',
  verdict,
  browser,
  rustDaemon: { version: daemonInfo.version || null, port: daemonInfo.port },
  fixture: fixtureUrl,
  steps,
  passed,
  total: steps.length,
  capturedAt: new Date().toISOString(),
  extensionKind: extDir.includes(path.join('apps', 'extension')) ? 'ts' : 'product-0.4.5',
  extDir: path.relative(ROOT, extDir).split(path.sep).join('/'),
  command: 'node tools/migration/rust-real-extension-e2e.mjs',
  log: path.relative(ROOT, LOG_PATH).split(path.sep).join('/'),
}, verdict === 'PASS' ? 0 : 1);
