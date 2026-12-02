// tools/migration/daemon-soak.mjs —— Rust daemon 的规模/泄漏检查（Phase 3 缩短版 soak）。
//
// ⚠️ 这不是 72h soak。本环境无法连续跑 72 小时，所以只做**加速版**：
//    - N 次串行 /rpc status（默认 10000）：看内存/句柄斜率是否随时间线性增长（泄漏的典型特征）
//    - K 并发请求（默认 64）突发：看是否会死锁/串行化到超时
//    - 可选 S 秒随机流量：短时 soak
// 报告里会明确标注 seconds 与 72h 的差距，**不得**被读成"72h soak 通过"。
//
// 用法：
//   node tools/migration/daemon-soak.mjs                    # 默认 10000 次 + 64 并发
//   node tools/migration/daemon-soak.mjs --requests=2000 --concurrency=16
//   node tools/migration/daemon-soak.mjs --seconds=60       # 追加 60 秒随机流量
//   node tools/migration/daemon-soak.mjs --json
//
// 退出码：0 完成且无明显泄漏；1 发现泄漏迹象；2 二进制缺失（SKIP）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const RUST_DAEMON = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase3', 'daemon-soak.json');
/** 运行中标记：发布自检用它区分"后台 soak 的 daemon"与"残留 bb-* 进程"。 */
const SOAK_PIDFILE_DEFAULT = path.join(ROOT, 'reports', 'phase3', 'soak-running.json');

const argv = process.argv.slice(2);
const SOAK_PIDFILE =
  (argv.find((a) => a.startsWith('--running-marker=')) || '').slice('--running-marker='.length) ||
  SOAK_PIDFILE_DEFAULT;
const asJson = argv.includes('--json');
const num = (name, fallback) => {
  const hit = argv.find((a) => a.startsWith(`--${name}=`));
  const value = hit ? Number.parseInt(hit.slice(name.length + 3), 10) : NaN;
  return Number.isFinite(value) && value > 0 ? value : fallback;
};
const REQUESTS = num('requests', 10000);
const CONCURRENCY = num('concurrency', 64);
const SOAK_SECONDS = num('seconds', 0);
// 允许覆盖输出路径：门禁里跑的是缩短版，不该覆盖 10k 的正式证据
const OUT_PATH = (argv.find((a) => a.startsWith('--out=')) || '').slice('--out='.length) || REPORT_PATH;
const SAMPLE_EVERY = Math.max(50, Math.floor(REQUESTS / 20));
const NODE_TOO = argv.includes('--node-too');
// 长跑（如 72h）专用：
//  - --max-rps=N        限速（默认不限；建议长跑设 100–300，降低机器负载但仍能暴露泄漏）
//  - --sample-every-sec=N 周期采样间隔（默认 300s；72h 建议 600s → 432 个采样点）
//  - --progress=<path>  进度/检查点文件（默认 <out>.progress.json），进程崩了也不丢证据
const MAX_RPS = num('max-rps', 0);
const SAMPLE_EVERY_SEC = num('sample-every-sec', Math.max(60, Math.floor(Math.min(SOAK_SECONDS || 60, 3600) / 6)));
const PROGRESS_PATH =
  (argv.find((a) => a.startsWith('--progress=')) || '').slice('--progress='.length) ||
  OUT_PATH + '.progress.json';
const FULL_SOAK_THRESHOLD_SEC = 72 * 3600;

function log(m) {
  if (!asJson) process.stderr.write(`[daemon-soak] ${m}\n`);
}

function freePort() {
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

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function percentile(sorted, p) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return Number(sorted[idx].toFixed(3));
}

function statsOf(latencies) {
  const sorted = [...latencies].sort((a, b) => a - b);
  const sum = sorted.reduce((a, b) => a + b, 0);
  return {
    n: sorted.length,
    meanMs: sorted.length ? Number((sum / sorted.length).toFixed(3)) : null,
    p50Ms: percentile(sorted, 50),
    p95Ms: percentile(sorted, 95),
    p99Ms: percentile(sorted, 99),
    maxMs: sorted.length ? Number(sorted[sorted.length - 1].toFixed(3)) : null,
  };
}

/** 串行压测：返回每次请求的耗时（用于 p99，而不是只看均值）。 */
async function measureSerial({ port, token, requests, sampleEvery, sampleFn }) {
  const latencies = [];
  const failures = [];
  const started = Date.now();
  for (let i = 1; i <= requests; i += 1) {
    const t0 = process.hrtime.bigint();
    const res = await rpcCall({ port, token, method: 'status' });
    latencies.push(Number(process.hrtime.bigint() - t0) / 1e6);
    if (res.status !== 200) failures.push({ i, status: res.status });
    if (sampleFn && i % sampleEvery === 0) await sampleFn(i);
  }
  return { latencies, failures, totalMs: Date.now() - started };
}

function rpcCall({ port, token, method, params }) {
  return new Promise((resolve) => {
    const payload = JSON.stringify({ method, params: params || {} });
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        method: 'POST',
        path: '/rpc',
        headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(payload), 'x-bridge-token': token },
        timeout: 20000,
      },
      (res) => {
        res.resume();
        res.on('end', () => resolve({ status: res.statusCode }));
      },
    );
    req.on('error', () => resolve({ status: 0 }));
    req.on('timeout', () => {
      req.destroy();
      resolve({ status: 0 });
    });
    req.write(payload);
    req.end();
  });
}

/** 用 PowerShell 采 Handles/WorkingSet（不引第三方依赖）。 */
function sampleProcess(pid) {
  return new Promise((resolve) => {
    const cmd = `$OutputEncoding=[Console]::OutputEncoding=[Text.Encoding]::UTF8; $p=Get-Process -Id ${pid} -ErrorAction Stop; [pscustomobject]@{handles=$p.HandleCount; threads=$p.Threads.Count; wsBytes=[int64]$p.WorkingSet64} | ConvertTo-Json -Compress`;
    const child = spawn('powershell', ['-NoProfile', '-NonInteractive', '-Command', cmd], { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    child.stdout.on('data', (d) => {
      out += d;
    });
    child.on('close', () => {
      try {
        const parsed = JSON.parse(out.trim());
        resolve({ handles: parsed.handles, threads: parsed.threads, wsMiB: Number((parsed.wsBytes / (1024 * 1024)).toFixed(2)) });
      } catch {
        resolve(null);
      }
    });
  });
}

async function main() {
  // 声明"这是 soak 的 daemon"，供 release-check 排除
  fs.mkdirSync(path.dirname(SOAK_PIDFILE), { recursive: true });
  fs.writeFileSync(
    SOAK_PIDFILE,
    JSON.stringify({ pid: process.pid, startedAt: new Date().toISOString(), script: 'daemon-soak.mjs' }, null, 2),
    'utf8',
  );
  const report = {
    schema: 'bridge.daemon-soak/1',
    generatedAt: new Date().toISOString(),
    warning: '这是缩短版加速检查，不是 72h soak。本环境无法连续运行 72 小时。',
    plan: {
      requests: REQUESTS,
      concurrency: CONCURRENCY,
      soakSeconds: SOAK_SECONDS,
      maxRps: MAX_RPS || null,
      sampleEverySec: SAMPLE_EVERY_SEC,
    },
    七十二小时已验证: false,
    samples: [],
    results: null,
  };
  if (!fs.existsSync(RUST_DAEMON)) {
    report.results = { verdict: 'SKIP', reason: `Rust daemon 二进制不存在：${path.relative(ROOT, RUST_DAEMON)}` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const home = fs.mkdtempSync(path.join(tmpBase, 'daemon-soak-'));
  const port = await freePort();
  const child = spawn(RUST_DAEMON, ['--port', String(port)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME_RS: home },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let stderr = '';
  child.stderr.on('data', (d) => {
    stderr += d;
  });
  child.stdout.on('data', () => {});

  let token = null;
  const deadline = Date.now() + 30000;
  while (Date.now() < deadline) {
    const infoPath = path.join(home, 'daemon.json');
    if (fs.existsSync(infoPath)) {
      try {
        token = JSON.parse(fs.readFileSync(infoPath, 'utf8')).token || null;
      } catch {
        token = null;
      }
    }
    if (token) {
      const probe = await rpcCall({ port, token, method: 'status' });
      if (probe.status === 200) break;
    }
    await sleep(100);
  }
  if (!token) {
    report.results = { verdict: 'SKIP', reason: 'Rust daemon 未就绪（daemon.json 未出现）', stderrTail: stderr.split(/\r?\n/).slice(-5) };
    try {
      child.kill();
    } catch {
      /* ignore */
    }
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const pid = child.pid;
  const failures = [];
  try {
    report.samples.push({ at: 0, ...(await sampleProcess(pid)) });

    // 串行压力（记录每次耗时，输出 p50/p95/p99）
    const serial = await measureSerial({
      port,
      token,
      requests: REQUESTS,
      sampleEvery: SAMPLE_EVERY,
      sampleFn: async (i) => {
        report.samples.push({ at: i, ...(await sampleProcess(pid)) });
      },
    });
    failures.push(...serial.failures);
    const serialMs = serial.totalMs;
    const serialStats = statsOf(serial.latencies);

    // 并发突发
    const burstStart = Date.now();
    const burst = await Promise.all(
      Array.from({ length: CONCURRENCY }, () => rpcCall({ port, token, method: 'status' })),
    );
    const burstMs = Date.now() - burstStart;
    const burstFailures = burst.filter((r) => r.status !== 200).length;

    // 可选 soak（随机方法名以覆盖错误路径）。长跑要点：
    //   - 失败必须计数（不能静默忽略 status !== 200）
    //   - 周期采样内存/句柄（泄漏的斜率证据）
    //   - 周期写检查点（进程崩了也能拿到已完成部分的证据）
    let soak = null;
    if (SOAK_SECONDS > 0) {
      const soakStart = Date.now();
      let count = 0;
      let soakFailures = 0;
      const failureSamples = [];
      let lastSampleAt = 0;
      let lastLogAt = 0;
      let lastCheckpointAt = 0;
      const writeCheckpoint = (finished) => {
        const elapsedSec = Number(((Date.now() - soakStart) / 1000).toFixed(0));
        const checkpoint = {
          schema: 'bridge.daemon-soak.progress/1',
          outPath: path.relative(ROOT, OUT_PATH),
          startedAt: report.generatedAt,
          updatedAt: new Date().toISOString(),
          finished,
          plan: { seconds: SOAK_SECONDS, maxRps: MAX_RPS || null, sampleEverySec: SAMPLE_EVERY_SEC },
          elapsedSec,
          remainingSec: Math.max(0, SOAK_SECONDS - elapsedSec),
          requests: count,
          failures: soakFailures,
          perSecond: elapsedSec > 0 ? Number((count / elapsedSec).toFixed(1)) : 0,
          samples: report.samples,
          failureSamples: failureSamples.slice(0, 20),
        };
        try {
          fs.mkdirSync(path.dirname(PROGRESS_PATH), { recursive: true });
          fs.writeFileSync(PROGRESS_PATH, JSON.stringify(checkpoint, null, 2) + '\n', 'utf8');
        } catch (error) {
          log('写检查点失败：' + (error && error.message));
        }
      };

      while (Date.now() - soakStart < SOAK_SECONDS * 1000) {
        const method = count % 7 === 0 ? 'no.such.method' : 'status';
        try {
          const result = await rpcCall({ port, token, method });
          // no.such.method 期望 404（错误路径覆盖）；status 期望 200
          const expected = method === 'status' ? 200 : 404;
          if (result.status !== expected) {
            soakFailures += 1;
            if (failureSamples.length < 20) failureSamples.push({ atSec: Math.round((Date.now() - soakStart) / 1000), method, status: result.status });
          }
        } catch (error) {
          soakFailures += 1;
          if (failureSamples.length < 20) failureSamples.push({ atSec: Math.round((Date.now() - soakStart) / 1000), method, error: String((error && error.message) || error) });
        }
        count += 1;

        const elapsedSec = (Date.now() - soakStart) / 1000;
        if (elapsedSec - lastSampleAt >= SAMPLE_EVERY_SEC) {
          lastSampleAt = elapsedSec;
          report.samples.push({ at: 'soak+' + Math.round(elapsedSec) + 's', requests: count, failures: soakFailures, ...(await sampleProcess(pid)) });
        }
        if (elapsedSec - lastCheckpointAt >= Math.min(600, SAMPLE_EVERY_SEC * 2)) {
          lastCheckpointAt = elapsedSec;
          writeCheckpoint(false);
        }
        if (elapsedSec - lastLogAt >= 600) {
          lastLogAt = elapsedSec;
          log('进度：已跑 ' + Math.round(elapsedSec / 60) + ' 分钟 / 共 ' + Math.round(SOAK_SECONDS / 60) + ' 分钟，请求 ' + count + '，失败 ' + soakFailures);
        }
        if (MAX_RPS > 0) {
          const targetMs = (count / MAX_RPS) * 1000;
          const ahead = targetMs - (Date.now() - soakStart);
          if (ahead > 0) await sleep(Math.min(1000, Math.round(ahead)));
        }
      }
      soak = {
        seconds: SOAK_SECONDS,
        requests: count,
        perSecond: Number((count / SOAK_SECONDS).toFixed(1)),
        failures: soakFailures,
        failureSamples,
        sampleEverySec: SAMPLE_EVERY_SEC,
        maxRps: MAX_RPS || null,
      };
      report.samples.push({ at: 'after-soak', ...(await sampleProcess(pid)) });
      writeCheckpoint(true);
    }

    report.samples.push({ at: 'final', ...(await sampleProcess(pid)) });

    // 可选：同口径测一个隔离 Node daemon，给出同机基线（RPC 延迟对比比单看绝对值更有意义）
    let nodeBaseline = null;
    if (NODE_TOO) {
      const nodeHome = fs.mkdtempSync(path.join(tmpBase, 'daemon-soak-node-'));
      const nodePort = await freePort();
      const nodeChild = spawn(process.execPath, [path.join(ROOT, 'daemon', 'server.mjs'), '--foreground', '--port', String(nodePort)], {
        cwd: ROOT,
        env: { ...process.env, BB_HOME: nodeHome, BB_NO_PROBE: '1', BB_DAEMON_TRACE: '0' },
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      nodeChild.stdout.on('data', () => {});
      nodeChild.stderr.on('data', () => {});
      let nodeToken = null;
      const nodeDeadline = Date.now() + 30000;
      while (Date.now() < nodeDeadline) {
        const infoPath = path.join(nodeHome, 'daemon.json');
        if (fs.existsSync(infoPath)) {
          try {
            nodeToken = JSON.parse(fs.readFileSync(infoPath, 'utf8')).token || null;
          } catch {
            nodeToken = null;
          }
        }
        if (nodeToken) {
          const probe = await rpcCall({ port: nodePort, token: nodeToken, method: 'status' });
          if (probe.status === 200) break;
        }
        await sleep(100);
      }
      if (nodeToken) {
        const nodeSerial = await measureSerial({ port: nodePort, token: nodeToken, requests: REQUESTS });
        const nodeStats = statsOf(nodeSerial.latencies);
        nodeBaseline = {
          requests: REQUESTS,
          totalMs: nodeSerial.totalMs,
          ...nodeStats,
          failures: nodeSerial.failures.length,
          ratio: nodeStats.p50Ms && serialStats.p50Ms ? Number((serialStats.p50Ms / nodeStats.p50Ms).toFixed(3)) : null,
        };
        try {
          await rpcCall({ port: nodePort, token: nodeToken, method: 'daemon.stop' });
        } catch {
          /* ignore */
        }
        const nodeKill = Date.now() + 5000;
        while (nodeChild.exitCode === null && Date.now() < nodeKill) await sleep(100);
        if (nodeChild.exitCode === null) nodeChild.kill();
      } else {
        nodeBaseline = { status: 'unavailable', reason: 'Node daemon 未就绪' };
      }
      try {
        fs.rmSync(nodeHome, { recursive: true, force: true });
      } catch {
        /* ignore */
      }
    }

    const first = report.samples[0];
    const last = report.samples[report.samples.length - 1];
    const handleDelta = first && last ? last.handles - first.handles : null;
    const threadDelta = first && last ? last.threads - first.threads : null;
    const wsDelta = first && last ? Number((last.wsMiB - first.wsMiB).toFixed(2)) : null;
    // 泄漏判定：句柄/线程随请求量单调增长到显著量级（阈值故意保守：句柄 +48、线程 +8 以上视为可疑）
    const leakSuspected = (handleDelta !== null && handleDelta > 48) || (threadDelta !== null && threadDelta > 8);

    report.results = {
      verdict:
        failures.length || burstFailures || leakSuspected || (soak && soak.failures > 0) ? 'FAIL' : 'PASS',
      serial: { requests: REQUESTS, totalMs: serialMs, perRequestMs: Number((serialMs / REQUESTS).toFixed(3)), ...serialStats, failures: failures.slice(0, 10) },
      burst: { concurrency: CONCURRENCY, totalMs: burstMs, failures: burstFailures },
      soak,
      nodeBaseline,
      leak: { handleDelta, threadDelta, wsDeltaMiB: wsDelta, suspected: leakSuspected },
      caveat:
        SOAK_SECONDS >= FULL_SOAK_THRESHOLD_SEC
          ? '已按 72h（' + Math.round(SOAK_SECONDS / 3600) + ' 小时）连续 soak 完成；结论按采样点斜率判定。'
          : '缩短版：只跑了加速请求量与可选短窗口，72h 连续 soak 未验证。',
      fullSoak: SOAK_SECONDS >= FULL_SOAK_THRESHOLD_SEC,
    };
    process.exitCode = report.results.verdict === 'PASS' ? 0 : 1;
  } finally {
    try {
      await rpcCall({ port, token, method: 'daemon.stop' });
    } catch {
      /* ignore */
    }
    const killDeadline = Date.now() + 5000;
    while (child.exitCode === null && Date.now() < killDeadline) await sleep(100);
    if (child.exitCode === null) child.kill();
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  fs.mkdirSync(path.dirname(OUT_PATH), { recursive: true });
  fs.writeFileSync(OUT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');
  // 先清运行标记再走 --json 早退（否则门禁以 --json 跑时 pidfile 会残留）
  fs.rmSync(SOAK_PIDFILE, { force: true });

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  const r = report.results;
  console.log(`Rust daemon 规模检查（缩短版，非 72h）：${r.verdict}`);
  console.log('');
  console.log(`串行 ${r.serial.requests} 次：${r.serial.totalMs} ms，p50 ${r.serial.p50Ms} / p95 ${r.serial.p95Ms} / p99 ${r.serial.p99Ms} ms（均值 ${r.serial.meanMs}），失败 ${r.serial.failures.length}`);
  console.log(`并发 ${r.burst.concurrency}：${r.burst.totalMs} ms，失败 ${r.burst.failures}`);
  if (r.nodeBaseline && r.nodeBaseline.p50Ms) {
    console.log(`Node daemon 同口径：p50 ${r.nodeBaseline.p50Ms} / p95 ${r.nodeBaseline.p95Ms} / p99 ${r.nodeBaseline.p99Ms} ms（Rust/Node p50 = ${r.nodeBaseline.ratio}×）`);
  }
  if (r.soak) console.log(`短时 soak ${r.soak.seconds}s：${r.soak.requests} 次（${r.soak.perSecond}/s）`);
  console.log(`泄漏迹象：句柄 Δ${r.leak.handleDelta}、线程 Δ${r.leak.threadDelta}、RSS Δ${r.leak.wsDeltaMiB} MiB → suspected=${r.leak.suspected}`);
  console.log(`⚠️ ${r.caveat}`);
}

// 被外部 kill 时也清标记（Windows 上 SIGTERM 等价于 terminate）
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => {
    try {
      fs.rmSync(SOAK_PIDFILE, { force: true });
    } catch {
      /* 忽略 */
    }
    process.exit(130);
  });
}

main().catch((err) => {
  process.stderr.write(`[daemon-soak] FATAL: ${err && err.stack ? err.stack : err}\n`);
  try {
    fs.rmSync(SOAK_PIDFILE, { force: true });
  } catch {
    /* 忽略清理失败 */
  }
  process.exitCode = 1;
});
