// .tmp/trace-bsk-lifecycle3.mjs —— BSK 0.6.0 全链路（正确 CLI 语法）+ 模块序列提取。
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = process.cwd();
const BSK = path.join(ROOT, '.tmp', 'bsk-compare', 'bsk.exe');
const EXT = path.join(ROOT, '.tmp', 'bsk-compare', 'ext');
const NODE = process.execPath;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const work = path.join(ROOT, '.tmp', 'trace-bsk3-' + Date.now());
const HOME = path.join(work, 'home');
const PROFILE = path.join(work, 'profile');
const LOGF = path.join(work, 'bsk.log');
for (const dir of [HOME, path.join(PROFILE, 'Default')]) fs.mkdirSync(dir, { recursive: true });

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

const env = { ...process.env, BSK_HOME: HOME, BSK_AUTO_START: '0', RUST_LOG: 'bsk=trace,info' };
const run = (args, timeout = 120000) => {
  const started = Date.now();
  const out = spawnSync(BSK, args, { cwd: ROOT, env, encoding: 'utf8', timeout, windowsHide: true });
  return { code: out.status, stdout: out.stdout || '', stderr: out.stderr || '', ms: Date.now() - started };
};
const stages = [];
const step = (name, result) => {
  stages.push({ name, ms: result.ms, code: result.code });
  console.log(name.padEnd(26), result.code, String(result.ms).padStart(6) + 'ms',
    result.code === 0 ? '' : '| ' + (result.stdout || result.stderr).replace(/\s+/g, ' ').slice(0, 150));
};

const daemon = spawn(BSK, ['daemon', 'start', '--foreground'], {
  cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
});
const logStream = fs.createWriteStream(LOGF, { flags: 'w' });
daemon.stdout.pipe(logStream);
daemon.stderr.pipe(logStream);
const t0 = Date.now();
for (let i = 0; i < 200; i += 1) {
  if (fs.existsSync(path.join(HOME, 'daemon.json'))) break;
  await sleep(100);
}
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
  const status = run(['status', '--json'], 20000);
  try {
    const json = JSON.parse(status.stdout);
    if (Array.isArray(json.browsers) && json.browsers.length > 0) { browserReady = Date.now() - t0; break; }
  } catch { /* ignore */ }
  await sleep(500);
}
console.log('browser connected'.padEnd(26), 0, String(browserReady).padStart(6) + 'ms');

step('open', run(['open', url, '--json']));
const sync = run(['sync', '--json']);
step('sync/observe', sync);
let observationId = null;
try { observationId = JSON.parse(sync.stdout).observation_id || null; } catch { /* ignore */ }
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
try { daemon.kill(); } catch { /* ignore */ }
await sleep(800);
fixture.kill();

const text = fs.readFileSync(LOGF, 'utf8');
const modules = [];
for (const line of text.split(/\r?\n/)) {
  const at = line.indexOf('bsk::');
  if (at < 0) continue;
  const rest = line.slice(at);
  const name = rest.split(/[^A-Za-z0-9_:]/)[0];
  if (name && !modules.includes(name)) modules.push(name);
}
fs.writeFileSync(path.join(work, 'trace.json'), JSON.stringify({ stages, modules, url, observationId }, null, 2));
console.log('\n=== BSK 模块（日志首次出现顺序）===');
console.log(modules.join('\n'));
console.log('\nwork →', work);
