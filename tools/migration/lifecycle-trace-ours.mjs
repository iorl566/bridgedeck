// .tmp/trace-ours-lifecycle.mjs —— BridgeDeck（Node 产品 CLI/daemon + 0.4.5 扩展）同 16 步全链路。
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

const ROOT = process.cwd();
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const NODE = process.execPath;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () => new Promise((resolve) => {
  const server = net.createServer();
  server.listen(0, '127.0.0.1', () => { const { port } = server.address(); server.close(() => resolve(port)); });
});

const work = path.join(ROOT, '.tmp', 'trace-ours-' + Date.now());
const HOME = path.join(work, 'home');
const PROFILE = path.join(work, 'profile');
const EXT = path.join(work, 'ext');
for (const dir of [HOME, path.join(PROFILE, 'Default')]) fs.mkdirSync(dir, { recursive: true });
fs.cpSync(path.join(ROOT, 'extension'), EXT, { recursive: true });
const port = await freePort();
const wsClient = path.join(EXT, 'src', 'ws-client.js');
fs.writeFileSync(wsClient, fs.readFileSync(wsClient, 'utf8').replace(/const PORTS = \[[^\]]*\];/, `const PORTS = [${port}];`));
const env = { ...process.env, BB_HOME: HOME, BB_PORT: String(port), BB_NO_PROBE: '1' };
const run = (args, timeout = 120000) => {
  const started = Date.now();
  const out = spawnSync(NODE, [CLI, ...args], { cwd: ROOT, env, encoding: 'utf8', timeout, windowsHide: true });
  return { code: out.status, stdout: out.stdout || '', stderr: out.stderr || '', ms: Date.now() - started };
};
const stages = [];
const step = (name, result) => {
  stages.push({ name, ms: result.ms, code: result.code });
  console.log(name.padEnd(26), result.code, String(result.ms).padStart(6) + 'ms',
    result.code === 0 ? '' : '| ' + (result.stdout || result.stderr).replace(/\s+/g, ' ').slice(0, 150));
};

const fixture = spawn(NODE, [path.join(ROOT, 'tools', 'serve-fixture.mjs')], { cwd: ROOT, stdio: ['ignore', 'pipe', 'inherit'] });
const fixtureInfo = await new Promise((resolve, reject) => {
  let buf = '';
  const timer = setTimeout(() => reject(new Error('fixture timeout')), 20000);
  fixture.stdout.setEncoding('utf8');
  fixture.stdout.on('data', (chunk) => {
    buf += chunk;
    const line = buf.split('\n').find((item) => item.trim().startsWith('{'));
    if (line) { clearTimeout(timer); resolve(JSON.parse(line)); }
  });
});
const url = 'http://127.0.0.1:' + fixtureInfo.port + '/test.html';

const t0 = Date.now();
step('daemon ready (CLI 拉起)', run(['status', '--json']));
console.log('daemon ready'.padEnd(26), 0, String(Date.now() - t0).padStart(6) + 'ms');

const edge = spawn('C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe', [
  `--user-data-dir=${PROFILE}`,
  '--no-first-run', '--no-default-browser-check', '--disable-sync',
  '--disable-background-networking', '--disable-component-update', '--no-service-autorun',
  '--disable-features=DisableLoadExtensionCommandLineSwitch,FirstRunExperience,msEdgeFirstRunExperience,msEdgeSyncConsent,msEdgeSyncFRE,msEdgeIdentityFRE',
  `--load-extension=${EXT}`,
  '--window-size=1280,900',
  'about:blank',
], { stdio: 'ignore', windowsHide: false });
let browserReady = 0;
for (let i = 0; i < 120; i += 1) {
  const status = run(['browsers', '--json'], 20000);
  try {
    const json = JSON.parse(status.stdout);
    if (Array.isArray(json.result.browsers) && json.result.browsers.length > 0) { browserReady = Date.now() - t0; break; }
  } catch { /* ignore */ }
  await sleep(500);
}
console.log('browser connected'.padEnd(26), 0, String(browserReady).padStart(6) + 'ms');
stages.push({ name: 'browser connected', ms: browserReady || 0, code: 0 });

step('open', run(['open', url, '--observe', '--json']));
step('sync/observe', run(['sync', '--json']));
step('read', run(['read', '--selector', '#out', '--json']));
step('extract', run(['extract', 'table', '--selector', '#people', '--json']));
step('screenshot', run(['screenshot', '--out', path.join(work, 'shot.png'), '--json']));
step('network', run(['network', '--json']));
step('debug start', run(['debug', 'start', '--name', 'trace', '--json']));
step('debug requests', run(['debug', 'requests', '--json']));
step('debug stop', run(['debug', 'stop', '--json']));
step('click (guarded)', run(['click', '#agree', '--json']));
step('fill (guarded)', run(['fill', '#kw', '--value', 'hello', '--json']));
step('tab list', run(['tab', 'list', '--json']));
step('session list', run(['session', 'list', '--json']));
step('close', run(['close', '--json']));
step('daemon stop', run(['daemon', 'stop'], 60000));

spawnSync('taskkill', ['/PID', String(edge.pid), '/T', '/F'], { stdio: 'ignore' });
await sleep(500);
fixture.kill();

const logFile = path.join(HOME, 'daemon.log');
const logText = fs.existsSync(logFile) ? fs.readFileSync(logFile, 'utf8') : '';
fs.writeFileSync(path.join(work, 'trace.json'), JSON.stringify({ stages, url, logFile, logBytes: logText.length }, null, 2));
console.log('\n=== 我方 daemon.log 片段（前 20 行）===');
console.log(logText.split(/\r?\n/).slice(0, 20).join('\n'));
console.log('\nwork →', work);
