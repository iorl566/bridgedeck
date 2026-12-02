// .tmp/trace-rust-lifecycle.mjs —— Rust daemon + Rust CLI + 0.4.5 扩展，同 16 步全链路。
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

const ROOT = process.cwd();
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const CLI = path.join(ROOT, 'target', 'release', 'bb-cli.exe');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const freePort = () => new Promise((resolve) => {
  const server = net.createServer();
  server.listen(0, '127.0.0.1', () => { const { port } = server.address(); server.close(() => resolve(port)); });
});

const work = path.join(ROOT, '.tmp', 'trace-rust-' + Date.now());
const HOME = path.join(work, 'home');
const PROFILE = path.join(work, 'profile');
const EXT = path.join(work, 'ext');
for (const dir of [HOME, path.join(PROFILE, 'Default')]) fs.mkdirSync(dir, { recursive: true });
fs.cpSync(path.join(ROOT, 'extension'), EXT, { recursive: true });
const port = await freePort();
const wsClient = path.join(EXT, 'src', 'ws-client.js');
fs.writeFileSync(wsClient, fs.readFileSync(wsClient, 'utf8').replace(/const PORTS = \[[^\]]*\];/, `const PORTS = [${port}];`));
const daemonEnv = { ...process.env, BB_HOME_RS: HOME, BB_HOME: path.join(HOME, 'poison') };
const cliEnv = { ...process.env, BB_HOME: HOME, BB_PORT: String(port), BB_NO_PROBE: '1' };
const run = (args, timeout = 120000) => {
  const started = Date.now();
  const out = spawnSync(CLI, args, { cwd: ROOT, env: cliEnv, encoding: 'utf8', timeout, windowsHide: true });
  return { code: out.status, stdout: out.stdout || '', stderr: out.stderr || '', ms: Date.now() - started };
};
const stages = [];
const step = (name, result) => {
  stages.push({ name, ms: result.ms, code: result.code });
  console.log(name.padEnd(26), result.code, String(result.ms).padStart(6) + 'ms',
    result.code === 0 ? '' : '| ' + (result.stdout || result.stderr).replace(/\s+/g, ' ').slice(0, 150));
};

const fixture = spawn(process.execPath, [path.join(ROOT, 'tools', 'serve-fixture.mjs')], { cwd: ROOT, stdio: ['ignore', 'pipe', 'inherit'] });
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

// Rust daemon
const daemon = spawn(DAEMON, ['--port', String(port), '--foreground'], { cwd: ROOT, env: daemonEnv, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
let daemonLog = '';
daemon.stdout.on('data', (c) => { daemonLog += String(c); });
daemon.stderr.on('data', (c) => { daemonLog += String(c); });
const t0 = Date.now();
for (let i = 0; i < 200; i += 1) {
  if (fs.existsSync(path.join(HOME, 'daemon.json'))) break;
  await sleep(100);
}
const daemonInfo = JSON.parse(fs.readFileSync(path.join(HOME, 'daemon.json'), 'utf8'));
cliEnv.BB_PORT = String(daemonInfo.port);
stages.push({ name: 'daemon ready', ms: Date.now() - t0, code: 0 });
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
    const list = (json.result && (json.result.browsers || json.result.browsers)) || [];
    if (Array.isArray(list) && list.length > 0) { browserReady = Date.now() - t0; break; }
  } catch { /* ignore */ }
  await sleep(500);
}
console.log('browser connected'.padEnd(26), 0, String(browserReady).padStart(6) + 'ms');
stages.push({ name: 'browser connected', ms: browserReady || 0, code: 0 });

step('open', run(['open', url, '--json']));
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
const listed = run(['session', 'list', '--json']);
console.log('session list raw:', listed.stdout.replace(/\s+/g, ' ').slice(0, 260));
step('tab list (explicit)', run(['tab', 'list', '--session', (JSON.parse(run(['session', 'list', '--json']).stdout || '{}').result?.sessions || [{}])[0]?.sessionId || 'none', '--json']));
step('session list', run(['session', 'list', '--json']));
step('close', run(['close', '--json']));
step('daemon stop', run(['daemon', 'stop'], 60000));

spawnSync('taskkill', ['/PID', String(edge.pid), '/T', '/F'], { stdio: 'ignore' });
await sleep(500);
try { daemon.kill(); } catch { /* ignore */ }
await sleep(500);
fixture.kill();

fs.writeFileSync(path.join(work, 'trace.json'), JSON.stringify({ stages, url, daemonLog: daemonLog.slice(0, 4000) }, null, 2));
console.log('\n=== Rust daemon 日志片段 ===');
console.log(daemonLog.split(/\r?\n/).slice(0, 18).join('\n'));
console.log('\nwork →', work);
