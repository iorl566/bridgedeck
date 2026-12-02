// tools/migration/warm-status.mjs —— warm `status --json` 延迟对照（G1 的"冷/warm 达标"半边）。
//
// 与 startup-spike（冷启动下限）互补：这里测的是**端到端命令延迟**——
// 读 daemon.json + 一次 HTTP /rpc 往返 + 输出，Node 与 Rust 面对**同一个隔离 daemon**。
//
// 目标（docs/RUST-MIGRATION-PLAN.md §2）：warm ≤ BSK 的 50%，且 p50 < 30ms。
// 本机没有 BSK 的 warm 数字（0.6.0 无二进制），因此同时给出：
//   - 相对 Node 的倍数（可比的同机基线）
//   - 是否 < 30ms（计划里的绝对目标）
// BSK 的 warm 对比留到 Phase 2（届时用 0.6.0 源码本地构建或 CI 下载）。
//
// 用法：node tools/migration/warm-status.mjs [--json] [--n=15]
// 退出码：0 达标（<30ms 且 ≤50% Node）；1 未达标；2 环境不可用（SKIP，不假装通过）

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', 'bb-cli.exe');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase1', 'warm-status.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const nArg = argv.find((a) => a.startsWith('--n='));
const ROUNDS = nArg ? Math.max(3, Number.parseInt(nArg.slice(4), 10) || 0) : 15;

function log(m) {
  if (!asJson) process.stderr.write(`[warm-status] ${m}\n`);
}

function findFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function runOnce(exe, args, env, timeoutMs = 60_000) {
  const started = process.hrtime.bigint();
  const r = spawnSync(exe, args, { cwd: ROOT, env, encoding: 'utf8', timeout: timeoutMs, stdio: ['ignore', 'pipe', 'pipe'] });
  const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
  return { status: r.status, stdout: r.stdout || '', stderr: r.stderr || '', wallMs: Number(wallMs.toFixed(3)) };
}

function pct(sorted, p) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

function isPidAlive(pid) {
  if (!pid) return false;
  const r = spawnSync('tasklist', ['/FI', `PID eq ${pid}`, '/NH'], { encoding: 'utf8', timeout: 15_000 });
  return r.status === 0 && String(r.stdout || '').includes(String(pid));
}

function sleepSync(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

async function main() {
  const report = {
    schema: 'bridge.warm-status/1',
    generatedAt: new Date().toISOString(),
    rounds: ROUNDS,
    targets: { warmP50Ms: 30, relativeToNode: '≤50%' },
    isolation: { bbHome: 'OS 临时目录', bbPort: '随机空闲端口', bbNoProbe: '1' },
    daemon: null,
    results: [],
    verdict: null,
  };

  if (!fs.existsSync(RUST_CLI)) {
    report.verdict = { status: 'SKIP', reason: `Rust 二进制不存在：${path.relative(ROOT, RUST_CLI)}；先构建 cargo build --release -p bb-cli` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-warm-'));
  const home = path.join(tmpRoot, 'home');
  fs.mkdirSync(home, { recursive: true });
  const port = await findFreePort();
  const env = { ...process.env, BB_HOME: home, BB_PORT: String(port), BB_NO_PROBE: '1', BB_DAEMON_TRACE: '0' };

  let daemonPid = null;
  try {
    const warmUp = runOnce(NODE, [NODE_CLI, 'status', '--json', '--port', String(port)], env, 90_000);
    const dj = path.join(home, 'daemon.json');
    if (warmUp.status !== 0 || !fs.existsSync(dj)) {
      report.verdict = { status: 'SKIP', reason: `隔离 daemon 未拉起（exit=${warmUp.status}）` };
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }
    const info = JSON.parse(fs.readFileSync(dj, 'utf8'));
    daemonPid = Number(info.pid);
    report.daemon = { pid: daemonPid, requestedPort: port, actualPort: info.port, portMatches: info.port === port, warmUpMs: warmUp.wallMs };
    if (info.port !== port) {
      report.verdict = { status: 'SKIP', reason: '隔离 daemon 端口与请求不一致，为安全终止' };
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }

    const samples = { node: [], rust: [] };
    const failures = [];
    for (let i = 0; i < ROUNDS; i += 1) {
      const a = runOnce(NODE, [NODE_CLI, 'status', '--json'], env);
      if (a.status !== 0) failures.push({ target: 'node', i, exit: a.status });
      samples.node.push(a.wallMs);
      const b = runOnce(RUST_CLI, ['status', '--json'], env);
      if (b.status !== 0) failures.push({ target: 'rust', i, exit: b.status });
      samples.rust.push(b.wallMs);
    }

    const stat = (xs) => {
      const s = [...xs].sort((x, y) => x - y);
      return {
        n: s.length,
        p50: pct(s, 50),
        p95: pct(s, 95),
        min: s[0],
        max: s[s.length - 1],
        mean: Number((s.reduce((x, y) => x + y, 0) / s.length).toFixed(3)),
      };
    };
    const nodeStat = stat(samples.node);
    const rustStat = stat(samples.rust);
    report.results = [
      { id: 'node', label: 'BridgeDeck Node CLI', ...nodeStat },
      { id: 'rust', label: 'bb-cli (Rust release)', ...rustStat },
    ];
    report.failures = failures;

    const ratio = Number((rustStat.p50 / nodeStat.p50).toFixed(3));
    const under30 = rustStat.p50 < 30;
    const underHalf = ratio <= 0.5;
    report.verdict = {
      status: under30 && underHalf ? 'PASS' : 'FAIL',
      rustP50Ms: rustStat.p50,
      nodeP50Ms: nodeStat.p50,
      ratioVsNode: ratio,
      meetsUnder30ms: under30,
      meetsHalfOfNode: underHalf,
      note: '计划目标是相对 BSK 的 50%；本机无 BSK warm 数字，这里用同机 Node 作为可比基线，并同时检查 <30ms 绝对目标。',
    };
    process.exitCode = under30 && underHalf ? 0 : 1;
  } finally {
    const attempts = [];
    if (daemonPid) {
      const stop = runOnce(NODE, [NODE_CLI, 'daemon', 'stop', '--json'], env, 30_000);
      attempts.push({ via: 'cli daemon stop --json', status: stop.status });
      const deadline = Date.now() + 10_000;
      while (Date.now() < deadline && isPidAlive(daemonPid)) sleepSync(150);
      if (isPidAlive(daemonPid)) {
        const kill = spawnSync('taskkill', ['/PID', String(daemonPid), '/T', '/F'], { encoding: 'utf8', timeout: 20_000 });
        attempts.push({ via: 'taskkill', status: kill.status });
      }
    }
    let removed = false;
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
      removed = !fs.existsSync(tmpRoot);
    } catch {
      removed = false;
    }
    report.cleanup = { attempts, daemonPidAliveAfterStop: daemonPid ? isPidAlive(daemonPid) : null, tmpRemoved: removed };
  }

  try {
    fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
    fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');
    report.reportPath = path.relative(ROOT, REPORT_PATH);
  } catch (err) {
    report.reportWriteError = String((err && err.message) || err);
  }

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  console.log(`warm status --json（同 daemon，n=${report.rounds} 轮转）：${report.verdict.status}`);
  console.log('');
  console.log('目标'.padEnd(24) + 'p50(ms)'.padStart(10) + 'p95(ms)'.padStart(10) + 'min(ms)'.padStart(10));
  for (const r of report.results) {
    console.log(String(r.label).padEnd(24) + String(r.p50).padStart(10) + String(r.p95).padStart(10) + String(r.min).padStart(10));
  }
  console.log('');
  console.log(`Rust p50 = ${report.verdict.rustP50Ms} ms，Node p50 = ${report.verdict.nodeP50Ms} ms，比值 ${report.verdict.ratioVsNode}×`);
  console.log(`<30ms：${report.verdict.meetsUnder30ms ? '是' : '否'}；≤ Node 的 50%：${report.verdict.meetsHalfOfNode ? '是' : '否'}`);
  console.log(`清理：${JSON.stringify(report.cleanup)}`);
}

main().catch((err) => {
  process.stderr.write(`[warm-status] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
