// rust/tools/gen-daemon-view-cases.mjs —— 生成 daemon/CLI 视图用例夹具。
//
// 在隔离目录（.tmp/daemon-view-cases-home）启动 Node daemon + mock 扩展（随机端口，
// 跳过 52900..52909），逐条执行 daemon 子命令与 status --views，把
// `{args, exit, stdout, stderr}` 写到 `.tmp/daemon-view-cases.json`，供 Rust 侧逐条比对。
//
// 运行：
//   node rust/tools/gen-daemon-view-cases.mjs
//   node rust/tools/gen-daemon-view-cases.mjs --out=.tmp/daemon-view-cases.json
//
// 约束：不读用户目录、不占用默认端口段、结束时停掉子进程并清理临时 home。
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '..', '..');
const home = path.join(REPO, '.tmp', 'daemon-view-cases-home');
const outFlag = process.argv.find((item) => item.startsWith('--out='));
const outPath = path.resolve(REPO, outFlag ? outFlag.slice('--out='.length) : '.tmp/daemon-view-cases.json');
const NODE = process.execPath;
const DAEMON = path.join(REPO, 'daemon', 'server.mjs');
const MOCK = path.join(REPO, 'tests', 'cli', 'mock-extension.mjs');
const CLI = path.join(REPO, 'cli', 'bridge.mjs');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => {
        if (port >= 52900 && port <= 52909) resolve(freePort());
        else resolve(port);
      });
    });
  });
}

const port = await freePort();
fs.rmSync(home, { recursive: true, force: true });
fs.mkdirSync(home, { recursive: true });
const env = {
  ...process.env,
  BB_HOME: home,
  BB_PORT: String(port),
  BB_NO_PROBE: '1',
  TMP: path.join(REPO, '.tmp'),
  TEMP: path.join(REPO, '.tmp'),
};

const daemon = spawn(NODE, [DAEMON, '--foreground', '--port', String(port)], {
  env,
  stdio: ['ignore', 'pipe', 'pipe'],
  windowsHide: true,
});
let daemonLog = '';
daemon.stdout.on('data', (chunk) => { daemonLog += chunk; });
daemon.stderr.on('data', (chunk) => { daemonLog += chunk; });

let ready = false;
for (let attempt = 0; attempt < 120; attempt += 1) {
  try {
    const response = await fetch(`http://127.0.0.1:${port}/health`);
    if (response.ok) { ready = true; break; }
  } catch { /* 继续等待 */ }
  await sleep(100);
}
if (!ready) {
  daemon.kill();
  throw new Error(`daemon 未能就绪：\n${daemonLog}`);
}

const mock = spawn(NODE, [MOCK, '--port', String(port)], { env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
let mockLog = '';
mock.stdout.on('data', (chunk) => { mockLog += chunk; });
mock.stderr.on('data', (chunk) => { mockLog += chunk; });
await sleep(700);

function run(args) {
  return new Promise((resolve) => {
    const child = spawn(NODE, [CLI, ...args], { env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('close', (code) => resolve({ args, exit: code, stdout, stderr }));
  });
}

const cases = [
  ['daemon', 'ledger', '--json'],
  ['daemon', 'ledger'],
  ['daemon', 'ledger', 'snapshot', '--json'],
  ['daemon', 'ledger', 'restore'],
  ['daemon', 'transfer', '--json'],
  ['daemon', 'transfer'],
  ['daemon', 'queue', '--json'],
  ['daemon', 'queue'],
  ['daemon', 'doctor', '--json'],
  ['daemon', 'doctor'],
  ['daemon', 'batch', 'quota', '--json'],
  ['daemon', 'batch', 'quota'],
  ['daemon', 'batch', 'plan', '--json', '--items', JSON.stringify([{ url: 'https://case-a.example/' }])],
  ['daemon', 'batch', 'start', '--json', '--items', JSON.stringify([{ url: 'https://case-a.example/' }, { url: 'https://case-b.example/' }]), '--batch-id', 'case-b1'],
  ['daemon', 'batch', 'start', '--items', JSON.stringify([{ url: 'https://case-c.example/' }]), '--batch-id', 'case-b2'],
  ['daemon', 'batch', 'status', 'case-b1', '--json'],
  ['daemon', 'batch', 'status', 'case-b1'],
  ['daemon', 'batch', 'list', '--json'],
  ['daemon', 'batch', 'list'],
  ['daemon', 'batch', 'cancel', 'case-b1', '--json'],
  ['daemon', 'batch', 'cancel', 'case-b1'],
  ['daemon', 'batch', 'schema', '--json'],
  ['daemon', 'batch', 'plan', '--json', '--items', '{oops'],
  ['daemon', 'batch', 'list', '--state', 'bogus', '--json'],
  ['daemon', 'lease', 'report', '--json'],
  ['daemon', 'lease', 'report'],
  ['daemon', 'lease', 'conflicts', '--json', '--strategy', 'fifo'],
  ['daemon', 'lease', 'arbitrate', '--json'],
  ['daemon', 'lease', 'arbitrate'],
  ['daemon', 'lease', 'arbitrate', '--apply', '--json'],
  ['daemon', 'lease', 'report', '--strategy', 'bogus', '--json'],
  ['daemon', 'lease', 'schema', '--json'],
  ['status', '--views', 'batch,arbitration', '--json'],
  ['status', '--views', 'batch'],
  ['status', '--views', 'transfers,queues,ledger,leases,boundary,doctor', '--json'],
  ['ledger', 'status', '--json'],
  ['settings', 'set', '--borrow-confirm', 'off', '--json'],
  ['settings', 'set', '--label', 'case-label', '--json'],
];

const results = [];
for (const args of cases) results.push(await run(args));

const payload = {
  schema: 'bridge.daemon-view-cases/1',
  generatedAt: new Date().toISOString(),
  isolated: true,
  cases: results,
};
fs.mkdirSync(path.dirname(outPath), { recursive: true });
fs.writeFileSync(outPath, JSON.stringify(payload, null, 2), 'utf8');
console.log(`写出 ${results.length} 条用例：${outPath}`);

try { await run(['daemon', 'stop']); } catch { /* 忽略 */ }
await sleep(300);
try { daemon.kill(); } catch { /* 忽略 */ }
try { mock.kill(); } catch { /* 忽略 */ }
