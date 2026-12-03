// tools/perf-0.4.5.mjs —— 0.4.5 性能基线：冷启动、warm status（显式 daemon）、注入面、包体。
//
// warm 段口径（0.4.5 起）：
//   1. 先用隔离的 BB_HOME + 显式 --port 前台拉起 daemon（daemon/server.mjs --foreground）；
//   2. 轮询 /health 直到就绪，再预热 1 次（丢弃），然后采 n≥15 个样本；
//   3. finally 里优雅停（RPC daemon.stop，兜底 kill）并等端口释放，不留孤儿 daemon。
//
// 只测量与报告，不修改环境（临时 home 会删除）。
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { postRpcJson } from '../cli/lib/rpc-http.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const NODE = process.execPath;
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const DAEMON = path.join(ROOT, 'daemon', 'server.mjs');

const COLD_N = 15;
const WARM_N = 15;
const CLI_INTERNAL_N = 8;
const STARTUP_TIMEOUT_MS = 20000;

const sleep = (ms) => new Promise((resolve) => { setTimeout(resolve, ms); });

/** 最近秩百分位（nearest-rank）：p50 取第 ceil(0.5n) 个最小样本。 */
function percentile(values, p) {
  if (!values.length) return NaN;
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[index];
}

function round(value, digits = 0) {
  const factor = 10 ** digits;
  return Math.round(value * factor) / factor;
}

function runCli(args, env = {}) {
  const started = process.hrtime.bigint();
  const result = spawnSync(NODE, [CLI, ...args], {
    cwd: ROOT,
    env: { ...process.env, BB_NO_PROBE: '1', ...env },
    encoding: 'utf8',
    timeout: 30000,
  });
  const ms = Number(process.hrtime.bigint() - started) / 1e6;
  return { ms, code: result.status, stdout: result.stdout || '', stderr: result.stderr || '' };
}

const INTERNAL_INSTRUMENT = [
  "import fs from 'node:fs';",
  'const t0 = performance.now();',
  "process.on('exit', () => {",
  "  try { fs.writeSync(2, 'BB_CLI_INTERNAL_MS=' + (performance.now() - t0).toFixed(3) + '\\n'); } catch { /* 忽略 */ }",
  '});',
].join('\n');
const INTERNAL_DATA_URL = 'data:text/javascript,' + encodeURIComponent(INTERNAL_INSTRUMENT);

/**
 * “CLI 内耗时”口径：--import 预加载打点，量的是 bridge.mjs 模块求值 → 进程 exit，
 * 不含 node 自身进程启动/退出（那部分在 warmCommandP50Ms 里）。
 */
function runCliInternal(env = {}) {
  const started = process.hrtime.bigint();
  const result = spawnSync(NODE, ['--import', INTERNAL_DATA_URL, CLI, 'status', '--json'], {
    cwd: ROOT,
    env: { ...process.env, BB_NO_PROBE: '1', ...env },
    encoding: 'utf8',
    timeout: 30000,
  });
  const ms = Number(process.hrtime.bigint() - started) / 1e6;
  const match = /BB_CLI_INTERNAL_MS=([\d.]+)/.exec(result.stderr || '');
  return { ms, cliMs: match ? Number(match[1]) : NaN, code: result.status };
}

function httpGetJson(port, pathname, timeoutMs) {
  return new Promise((resolve) => {
    let settled = false;
    const done = (value) => { if (settled) return; settled = true; resolve(value); };
    const req = http.request({ host: '127.0.0.1', port, path: pathname, method: 'GET', agent: false }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => { chunks.push(chunk); });
      res.on('end', () => {
        try { done(JSON.parse(Buffer.concat(chunks).toString('utf8'))); } catch { done(null); }
      });
    });
    req.setTimeout(timeoutMs, () => { req.destroy(); done(null); });
    req.on('error', () => done(null));
    req.end();
  });
}

/** 端口是否仍被监听（GET /health 有响应即视为仍在监听）。 */
async function portStillListening(port, timeoutMs = 250) {
  const health = await httpGetJson(port, '/health', timeoutMs);
  return Boolean(health);
}

/** 用 listen(0) 拿一个空闲端口，避免和本机其它 daemon（52900..52909）撞车。 */
function findFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

async function waitDaemonReady({ home, port, child }) {
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  const jsonPath = path.join(home, 'daemon.json');
  while (Date.now() < deadline) {
    if (child.exitCode !== null) throw new Error(`daemon 启动后立即退出（code=${child.exitCode}）`);
    let info = null;
    try { info = JSON.parse(fs.readFileSync(jsonPath, 'utf8')); } catch { info = null; }
    if (info && info.port) {
      const health = await httpGetJson(info.port, '/health', 500);
      if (health && health.ok === true && health.pid) {
        return { port: info.port, token: info.token, pid: health.pid, version: health.version };
      }
    }
    await sleep(100);
  }
  throw new Error(`daemon 未在 ${STARTUP_TIMEOUT_MS}ms 内就绪（home=${home}）`);
}

function waitChildExit(child, timeoutMs) {
  if (child.exitCode !== null) return Promise.resolve(true);
  return new Promise((resolve) => {
    let done = false;
    const finish = (value) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      resolve(value);
    };
    const timer = setTimeout(() => finish(false), timeoutMs);
    child.once('exit', () => finish(true));
  });
}

/** 优雅停 daemon（RPC daemon.stop → 兜底 kill），并等端口释放；返回是否停干净。 */
async function stopDaemon({ child, port, token }) {
  if (token && port) {
    try {
      await postRpcJson({ port, token, method: 'daemon.stop', params: {}, timeoutMs: 3000 });
    } catch { /* 兜底走 kill */ }
  }
  if (!(await waitChildExit(child, 6000))) {
    try { child.kill('SIGKILL'); } catch { /* 忽略 */ }
    await waitChildExit(child, 4000);
  }
  if (port) {
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline) {
      if (!(await portStillListening(port, 200))) return true;
      await sleep(100);
    }
    return false;
  }
  return child.exitCode !== null;
}

function cpuSnapshot() {
  let total = 0;
  let idle = 0;
  for (const cpu of os.cpus()) {
    const times = cpu.times;
    total += times.user + times.nice + times.sys + times.irq + times.idle;
    idle += times.idle;
  }
  return { total, idle };
}

// ---------------------------------------------------------------------------
// 测量
// ---------------------------------------------------------------------------

const cpuStart = cpuSnapshot();
const startedAt = new Date();

// 冷启动：n≥15，丢弃 1 次预热样本（首次可能带上文件系统预热）。
const coldWarmupMs = runCli(['--version']).ms;
const cold = [];
for (let i = 0; i < COLD_N; i += 1) cold.push(runCli(['--version']).ms);

const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-perf-'));
let child = null;
let daemonInfo = null;
let daemonStopped = null;
const warm = [];
const warmInvalid = [];
const cliInternal = [];
let warmWarmupMs = null;

try {
  const freePort = await findFreePort();
  const daemonEnv = { BB_HOME: home, BB_PORT: String(freePort) };
  child = spawn(NODE, [DAEMON, '--foreground', '--port', String(freePort)], {
    cwd: ROOT,
    env: { ...process.env, ...daemonEnv },
    stdio: 'ignore',
    windowsHide: true,
  });
  daemonInfo = await waitDaemonReady({ home, port: freePort, child });

  const cliEnv = { BB_HOME: home, BB_PORT: String(freePort) };
  warmWarmupMs = runCli(['status', '--json'], cliEnv).ms;
  for (let i = 0; i < WARM_N; i += 1) {
    const sample = runCli(['status', '--json'], cliEnv);
    warm.push(sample.ms);
    try {
      const parsed = JSON.parse(sample.stdout);
      if (!parsed || parsed.ok !== true || sample.code !== 0) warmInvalid.push({ i, code: sample.code, stdoutBytes: sample.stdout.length });
    } catch {
      warmInvalid.push({ i, code: sample.code, stdoutBytes: sample.stdout.length });
    }
  }
  for (let i = 0; i < CLI_INTERNAL_N; i += 1) {
    const sample = runCliInternal(cliEnv);
    if (Number.isFinite(sample.cliMs)) cliInternal.push(sample.cliMs);
  }
} finally {
  if (child && daemonInfo) {
    daemonStopped = await stopDaemon({ child, port: daemonInfo.port, token: daemonInfo.token });
  } else if (child) {
    try { child.kill('SIGKILL'); } catch { /* 忽略 */ }
    await waitChildExit(child, 4000);
    daemonStopped = false;
  }
  try { fs.rmSync(home, { recursive: true, force: true }); } catch { /* 忽略 */ }
}

const cpuEnd = cpuSnapshot();
const busyPercent = cpuEnd.total > cpuStart.total
  ? 100 * (1 - (cpuEnd.idle - cpuStart.idle) / (cpuEnd.total - cpuStart.total))
  : 0;

// 注入面与包体（不依赖 daemon）。
const manifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'extension', 'manifest.json'), 'utf8'));
const staticScripts = (manifest.content_scripts || []).flatMap((entry) => entry.js || []);
const staticBytes = staticScripts.reduce((sum, file) => {
  try { return sum + fs.statSync(path.join(ROOT, 'extension', file)).size; } catch { return sum; }
}, 0);

const dist = path.join(ROOT, 'dist');
const packages = fs.existsSync(dist)
  ? fs.readdirSync(dist).filter((name) => /^BridgeDeck-cli-.*\.(zip|tar\.gz)$/.test(name)).map((name) => ({
    name,
    bytes: fs.statSync(path.join(dist, name)).size,
  })).sort((a, b) => b.bytes - a.bytes).slice(0, 5)
  : [];

const report = {
  at: startedAt.toISOString(),
  nodeVersion: process.version,
  platform: `${process.platform}-${process.arch}`,
  load: {
    cpuBusyPercentDuringRun: round(busyPercent, 1),
    note: '全机 CPU 忙碌比例（os.cpus() 差分，覆盖整个测量窗口）；若同时跑其它重负载（单测、soak、打包）会抬高 p50，读数前请确认机器安静。',
  },
  method: {
    coldStart: `n=${COLD_N}，先跑 1 次预热并丢弃（${Math.round(coldWarmupMs)}ms），spawnSync + 管道口径`,
    warmCommand: `显式前台起隔离 daemon（BB_HOME=<mkdtemp>、--port <空闲端口>），轮询 /health 就绪，预热 1 次丢弃（${warmWarmupMs === null ? '-' : Math.round(warmWarmupMs)}ms），n=${WARM_N}，全量 CLI 进程口径`,
    warmCliInternal: `node --import data: 打点（bridge.mjs 求值 → process exit），n=${cliInternal.length}，不含 node 进程启动/退出`,
  },
  coldStartP50Ms: Math.round(percentile(cold, 50)),
  coldStartP95Ms: Math.round(percentile(cold, 95)),
  coldStartSamplesMs: cold.map((value) => Math.round(value)),
  warmCommandP50Ms: Math.round(percentile(warm, 50)),
  warmCommandP95Ms: Math.round(percentile(warm, 95)),
  warmCommandSamplesMs: warm.map((value) => Math.round(value)),
  warmCommandInvalidSamples: warmInvalid,
  warmCliInternalP50Ms: cliInternal.length ? round(percentile(cliInternal, 50), 1) : null,
  warmCliInternalSamplesMs: cliInternal.map((value) => round(value, 1)),
  warmCliInternalNote: '含 --import 预加载的少量额外开销（同进程只多求值一个打点模块），因此略高于纯 CLI 内耗时；未启用打点时该字段为 null。',
  warmDaemon: daemonInfo
    ? { pid: daemonInfo.pid, port: daemonInfo.port, version: daemonInfo.version, stopped: daemonStopped === true }
    : { started: false, stopped: daemonStopped === true },
  staticContentScripts: staticScripts,
  staticContentScriptBytes: staticBytes,
  packages,
  targets: {
    coldStartP50Ms: 60,
    // warm 命令 p50（含 node 进程进出，n≥15，丢弃首样本）。
    warmCommandP50Ms: 60,
    unixPackageBytes: 35 * 1024 * 1024,
    nonAgentInjection: 'bootstrap only',
  },
  note: 'warmCommandP50Ms 目标为 60ms：旧的 30ms 目标低于本机 Node 进程下限（spawnSync+管道空跑 `node -e ""` 约 32–44ms，n≥15），任何业务代码都加不进去，故改为含进程的 60ms 口径。warm 段口径为“显式起隔离 daemon + 1 次预热丢弃 + n≥15”，首样本不再包含 CLI 自动拉起 daemon；daemon 在 finally 里停掉，不会泄漏孤儿端口。CLI 内耗时（warmCliInternalP50Ms）用 --import 打点单列，仅作参考口径，暂不设目标（R7 起快路径改用内联 node:net 客户端，不再动态 import node:http，该值由 ~31ms 降到 ~9ms）。',
};

console.log(JSON.stringify(report, null, 2));
