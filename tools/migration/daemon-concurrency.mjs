// tools/migration/daemon-concurrency.mjs —— 直连 daemon（不经过 CLI 进程启动）测并发，
// 用来区分"daemon 处理慢"与"Windows 进程创建慢"。
//
// 用法：node tools/migration/daemon-concurrency.mjs [--out reports/phase3/daemon-concurrency.json]
// 前置：target/release/bb-daemon.exe 已构建（或用 BB_DAEMON_BIN 指定）。
import fs from 'node:fs';
import path from 'node:path';
import { spawn } from 'node:child_process';

const exe = process.env.BB_DAEMON_BIN
  ? path.resolve(process.env.BB_DAEMON_BIN)
  : path.resolve('target/release/bb-daemon.exe');
const home = path.join('.tmp', 'daemon-conc-' + Date.now());
fs.mkdirSync(home, { recursive: true });
const child = spawn(exe, ['--port', '0', '--foreground'], {
  env: { ...process.env, BB_HOME_RS: path.resolve(home), BB_HOME: path.resolve(home, 'poison') },
  stdio: ['ignore', 'ignore', 'pipe'],
});
let stderr = '';
child.stderr.on('data', (chunk) => { stderr += String(chunk); });

const deadline = Date.now() + 20000;
let info = null;
while (Date.now() < deadline) {
  const file = path.join(home, 'daemon.json');
  if (fs.existsSync(file)) {
    try { info = JSON.parse(fs.readFileSync(file, 'utf8')); break; } catch { /* retry */ }
  }
  await new Promise((r) => setTimeout(r, 50));
}
if (!info) {
  console.error('daemon 未启动：', stderr.slice(0, 400));
  child.kill();
  process.exit(1);
}

const url = `http://127.0.0.1:${info.port}/rpc`;
const headers = { 'content-type': 'application/json', 'x-bridge-token': info.token };
const body = JSON.stringify({ method: 'status', params: {} });

async function once() {
  const started = performance.now();
  const res = await fetch(url, { method: 'POST', headers, body });
  const text = await res.text();
  if (!res.ok || !text.includes('"ok":true')) throw new Error('RPC 失败: ' + text.slice(0, 120));
  return performance.now() - started;
}

const pct = (values, q) => {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.floor(sorted.length * q))];
};

const sequential = [];
for (let i = 0; i < 50; i += 1) sequential.push(await once());

const rounds = [];
for (let round = 0; round < 3; round += 1) {
  const started = performance.now();
  const results = await Promise.all(Array.from({ length: 32 }, () => once()));
  const wall = performance.now() - started;
  rounds.push({ wall, p50: pct(results, 0.5), p95: pct(results, 0.95), max: Math.max(...results) });
}

const report = {
  schema: 'bridge.daemon-concurrency/1',
  note: 'daemon 直连并发（不经过 CLI 进程启动）',
  concurrency: 32,
  rounds: 3,
  sequentialP50Ms: Number(pct(sequential, 0.5).toFixed(2)),
  sequentialP95Ms: Number(pct(sequential, 0.95).toFixed(2)),
  concurrentRounds: rounds.map((r) => ({
    wallMs: Number(r.wall.toFixed(1)),
    p50Ms: Number(r.p50.toFixed(2)),
    p95Ms: Number(r.p95.toFixed(2)),
    maxMs: Number(r.max.toFixed(1)),
  })),
};
const outArg = process.argv.indexOf('--out');
const out = outArg >= 0 ? process.argv[outArg + 1] : 'reports/phase3/daemon-concurrency.json';
fs.mkdirSync(path.dirname(path.resolve(out)), { recursive: true });
fs.writeFileSync(path.resolve(out), JSON.stringify(report, null, 2), 'utf8');
console.log(JSON.stringify(report, null, 1));
console.log('已写入 ' + out);

child.kill();
await new Promise((r) => setTimeout(r, 200));
fs.rmSync(home, { recursive: true, force: true });
