#!/usr/bin/env node
// tools/soak-node.mjs —— 0.4.5 Node daemon 长稳（soak）压测工具。
//
// 背景：旧版 72h 指令（daemon-soak.mjs）针对已废弃的 Rust bb-daemon.exe；0.4.5 产品是 Node-only，
// 长稳证据应来自本文件：隔离 BB_HOME 起 `daemon/server.mjs`，按限速发 RPC（status/browsers/
// session.list/audit.list + 少量未知方法错误路径），周期性采样句柄/线程/工作集，断点进度落盘，
// 进程意外退出时保留证据并判 FAIL。
//
// 用法（72h 全量）：
//   node tools/soak-node.mjs --seconds=259200 --max-rps=100 --sample-every-sec=600 \
//     --out=reports/soak-node-72h.json --running-marker=reports/soak-node-running.json
// 快速自检（约 20 秒）：
//   node tools/soak-node.mjs --seconds=20 --max-rps=50 --sample-every-sec=5 --out=.tmp/soak-node-smoke.json
//
// 退出码：0 = PASS；1 = FAIL；2 = 无法启动（缺 node/daemon/端口）。
// 不会修改产品代码；只写 --out/--progress/--running-marker 与临时目录。
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const argv = process.argv.slice(2);
const opt = (name, fallback = '') => {
  const hit = argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.slice(name.length + 3) : fallback;
};
const has = (name) => argv.includes(`--${name}`);
const num = (name, fallback) => {
  const value = Number(opt(name, ''));
  return Number.isFinite(value) && value > 0 ? value : fallback;
};

const SECONDS = Math.max(5, Math.floor(num('seconds', 300)));
const MAX_RPS = num('max-rps', 50);
const SAMPLE_EVERY = Math.max(5, Math.floor(num('sample-every-sec', 600)));
const OUT = path.resolve(ROOT, opt('out', 'reports/soak-node.json'));
const PROGRESS = path.resolve(ROOT, opt('progress', path.relative(ROOT, OUT) + '.progress.json'));
const MARKER = path.resolve(ROOT, opt('running-marker', 'reports/soak-node-running.json'));
const RSS_FAIL_MIB = num('rss-slope-fail-mib', 2);
// RSS 泄漏判定窗口：默认只看“最后 24h”的斜率。Node/V8 启动后堆会一次性扩容（0.4.5 实测 1h 内 61→89MiB、
// 4h→122、8h→190 后平台期），把前期堆扩容算进 72h 整体斜率会误判；真正的泄漏是最后 24h 仍在持续增长。
const RSS_WINDOW_SEC = Math.max(600, Math.floor(num('rss-window-sec', 86400)));
const P99_RATIO_FAIL = num('p99-ratio-fail', 1.5);
const HANDLE_FAIL = num('handle-delta-fail', 48);
const THREAD_FAIL = num('thread-delta-fail', 8);
const FULL_THRESHOLD_SEC = 72 * 3600;
const DAEMON = path.join(ROOT, 'daemon', 'server.mjs');
const NODE = process.execPath;
const AS_JSON = has('json');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function log(message) {
  if (!AS_JSON) process.stderr.write(`[soak-node] ${message}\n`);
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

/** POST /rpc；返回 { status, body?, error? }。status=0 表示连接失败/超时。 */
function rpcCall({ port, token, method, params, timeoutMs = 20000 }) {
  return new Promise((resolve) => {
    let settled = false;
    const done = (value) => {
      if (!settled) {
        settled = true;
        resolve(value);
      }
    };
    const payload = JSON.stringify({ method, params: params || {} });
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        method: 'POST',
        path: '/rpc',
        headers: {
          'content-type': 'application/json',
          'content-length': Buffer.byteLength(payload),
          'x-bridge-token': token,
        },
        timeout: timeoutMs,
      },
      (res) => {
        let text = '';
        res.setEncoding('utf8');
        res.on('data', (chunk) => {
          if (text.length < 200000) text += chunk;
        });
        res.on('end', () => {
          let body = null;
          try {
            body = JSON.parse(text);
          } catch {
            /* 非 JSON 响应按失败处理 */
          }
          done({ status: res.statusCode || 0, body });
        });
      },
    );
    req.on('error', (error) => done({ status: 0, error: String((error && error.message) || error) }));
    req.on('timeout', () => {
      req.destroy();
      done({ status: 0, error: 'timeout' });
    });
    req.write(payload);
    req.end();
  });
}

/** 进程资源采样：Windows 用 PowerShell（句柄/线程/工作集）；Linux 用 /proc；macOS 用 ps。 */
function sampleProcess(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return Promise.resolve(null);
  if (process.platform === 'win32') {
    return new Promise((resolve) => {
      const script = `$ErrorActionPreference='Stop'; try { $p=Get-Process -Id ${pid}; [pscustomobject]@{handles=$p.HandleCount; threads=$p.Threads.Count; wsBytes=[int64]$p.WorkingSet64} | ConvertTo-Json -Compress } catch { '' }`;
      const child = spawn('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], { stdio: ['ignore', 'pipe', 'ignore'] });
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
  const procStatus = `/proc/${pid}/status`;
  if (fs.existsSync(procStatus)) {
    try {
      const raw = fs.readFileSync(procStatus, 'utf8');
      const rss = Number((/VmRSS:\s+(\d+)\s+kB/.exec(raw) || [])[1] || 0);
      const threads = Number((/^Threads:\s+(\d+)/m.exec(raw) || [])[1] || 0);
      let handles = null;
      try {
        handles = fs.readdirSync(`/proc/${pid}/fd`).length;
      } catch {
        handles = null;
      }
      return Promise.resolve({ handles, threads: threads || null, wsMiB: Number((rss / 1024).toFixed(2)) });
    } catch {
      return Promise.resolve(null);
    }
  }
  return new Promise((resolve) => {
    const child = spawn('ps', ['-o', 'rss=,thcount=', '-p', String(pid)], { stdio: ['ignore', 'pipe', 'ignore'] });
    let out = '';
    child.stdout.on('data', (d) => {
      out += d;
    });
    child.on('close', () => {
      const parts = out.trim().split(/\s+/).map(Number);
      if (parts.length >= 2 && Number.isFinite(parts[0])) {
        resolve({ handles: null, threads: parts[1] || null, wsMiB: Number((parts[0] / 1024).toFixed(2)) });
      } else {
        resolve(null);
      }
    });
  });
}

function percentile(sorted, p) {
  if (!sorted.length) return null;
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return Number(sorted[index].toFixed(3));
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

function median(values) {
  const list = values.filter((v) => typeof v === 'number' && Number.isFinite(v)).sort((a, b) => a - b);
  if (!list.length) return null;
  const mid = Math.floor(list.length / 2);
  return list.length % 2 ? list[mid] : Number(((list[mid - 1] + list[mid]) / 2).toFixed(3));
}

/** 最小二乘斜率（MiB/24h）。samples: [{atSec, wsMiB}] */
function wsSlopePer24h(samples) {
  const points = samples.filter((s) => typeof s.wsMiB === 'number' && Number.isFinite(s.wsMiB) && Number.isFinite(s.atSec));
  if (points.length < 3) return null;
  const xs = points.map((p) => p.atSec / 3600);
  const ys = points.map((p) => p.wsMiB);
  const n = xs.length;
  const mx = xs.reduce((a, b) => a + b, 0) / n;
  const my = ys.reduce((a, b) => a + b, 0) / n;
  let numr = 0;
  let den = 0;
  for (let i = 0; i < n; i += 1) {
    numr += (xs[i] - mx) * (ys[i] - my);
    den += (xs[i] - mx) ** 2;
  }
  if (den === 0) return null;
  return Number(((numr / den) * 24).toFixed(3));
}

function writeJsonAtomic(file, value) {
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    const tmp = file + '.tmp';
    fs.writeFileSync(tmp, JSON.stringify(value, null, 2) + '\n', 'utf8');
    fs.renameSync(tmp, file);
  } catch (error) {
    log('写文件失败：' + file + '：' + ((error && error.message) || error));
  }
}

async function main() {
  if (!fs.existsSync(DAEMON)) {
    process.stderr.write('找不到 daemon/server.mjs，无法压测\n');
    process.exitCode = 2;
    return;
  }
  let interrupted = false;
  let child = null;
  let home = null;
  let daemonLog = null;
  let daemonToken = null;
  const startedAt = new Date().toISOString();
  // 运行标记：供 release-check 等识别“正在跑的长稳进程”。
  writeJsonAtomic(MARKER, { pid: process.pid, startedAt, script: 'soak-node.mjs', seconds: SECONDS, maxRps: MAX_RPS });

  const report = {
    schema: 'bridge.node-soak/1',
    generatedAt: startedAt,
    target: {
      daemon: 'daemon/server.mjs',
      node: process.version,
      platform: process.platform,
      arch: process.arch,
      cpus: os.cpus().length,
      totalMemMiB: Number((os.totalmem() / (1024 * 1024)).toFixed(0)),
    },
    plan: {
      seconds: SECONDS,
      maxRps: MAX_RPS,
      sampleEverySec: SAMPLE_EVERY,
      fullSoakThresholdSec: FULL_THRESHOLD_SEC,
      expectedRequests: Math.round(SECONDS * MAX_RPS),
      // 内部 RPC 审计在长稳里关闭：100rps×72h≈2,600 万行会写爆磁盘；审计路径由单测与短稳覆盖。
      audit: 'disabled-in-soak',
      daemonIdle: 'disabled-via-BB_DAEMON_IDLE=0',
    },
    daemon: { pid: null, exited: false, exitCode: null, signal: null, log: null },
    samples: [],
    failureSamples: [],
    results: null,
  };

  const cleanup = async () => {
    try {
      if (child && child.exitCode === null) {
        await rpcCall({ port: report.daemon.port, token: daemonToken, method: 'daemon.stop' });
        const deadline = Date.now() + 5000;
        while (child.exitCode === null && Date.now() < deadline) await sleep(100);
        if (child.exitCode === null) child.kill();
      }
    } catch {
      /* 忽略 */
    }
    try {
      if (home) fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* 忽略 */
    }
    try {
      fs.rmSync(MARKER, { force: true });
    } catch {
      /* 忽略 */
    }
  };

  try {
    const port = await freePort();
    report.daemon.port = port;
    home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-soak-node-'));
    daemonLog = OUT + '.daemon.log';
    report.daemon.log = path.relative(ROOT, daemonLog);
    fs.mkdirSync(path.dirname(daemonLog), { recursive: true });
    const logStream = fs.createWriteStream(daemonLog, { flags: 'a' });
    child = spawn(NODE, [DAEMON, '--foreground', '--port', String(port)], {
      cwd: ROOT,
      // BB_DAEMON_IDLE=0：0.4.5 daemon 默认“无会话/扩展实例时启动后 10 分钟空闲退出”，
      // 而 soak 只发只读 RPC（不算活动），不关掉会在第 600 秒整退出（2026-12-17 实测）。
      env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_AUDIT: '0', BB_DAEMON_TRACE: '0', BB_DAEMON_IDLE: '0' },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    child.stdout.on('data', (chunk) => logStream.write(chunk));
    child.stderr.on('data', (chunk) => logStream.write(chunk));
    report.daemon.pid = child.pid;

    // 等 daemon.json token + /rpc status 就绪（最长 30s）。
    const readyDeadline = Date.now() + 30000;
    while (Date.now() < readyDeadline) {
      if (child.exitCode !== null) break;
      const infoPath = path.join(home, 'daemon.json');
      if (fs.existsSync(infoPath)) {
        try {
          daemonToken = JSON.parse(fs.readFileSync(infoPath, 'utf8')).token || null;
        } catch {
          daemonToken = null;
        }
      }
      if (daemonToken) {
        const probe = await rpcCall({ port, token: daemonToken, method: 'status' });
        if (probe.status === 200 && probe.body && probe.body.ok === true) break;
      }
      await sleep(100);
    }
    if (!daemonToken || child.exitCode !== null) {
      report.results = {
        verdict: 'FAIL',
        completed: false,
        fullSoak: false,
        reasons: ['daemon-not-ready'],
        daemonExitCode: child.exitCode,
        daemonLog: report.daemon.log,
      };
      const stderrText = (() => {
        try {
          return fs.readFileSync(daemonLog, 'utf8').split(/\r?\n/).slice(-20).join('\n');
        } catch {
          return '';
        }
      })();
      report.failureSamples.push({ atSec: 0, method: '(startup)', error: 'daemon 未就绪', stderrTail: stderrText });
      writeJsonAtomic(OUT, report);
      process.stdout.write(JSON.stringify(report.results, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }
    report.daemon.token = undefined; // 不要把 token 写进报告
    log(`daemon 就绪 pid=${child.pid} port=${port}；目标 ${Math.round(SECONDS / 3600)}h @ ≤${MAX_RPS} rps`);

    // 基线采样。
    const baseline = await sampleProcess(child.pid);
    report.samples.push({ atSec: 0, window: 0, requests: 0, failures: 0, ...(baseline || {}) });
    let lastSampleAt = 0;
    let lastLogAt = 0;
    let lastCheckpointAt = 0;
    let count = 0;
    let failures = 0;
    let consecutiveFailures = 0;
    let windowLatencies = [];
    let windowFailures = 0;
    let daemonDied = null;
    let daemonExit = null;
    child.on('exit', (code, signal) => {
      daemonExit = { code, signal };
    });
    const soakStart = Date.now();

    const sampleNow = async (nowSec) => {
      const stats = statsOf(windowLatencies);
      const resource = await sampleProcess(child.pid);
      const sample = {
        atSec: nowSec,
        windowSec: Math.max(0, nowSec - lastSampleAt),
        requests: count,
        windowRequests: stats.n,
        failures,
        windowFailures,
        p50Ms: stats.p50Ms,
        p95Ms: stats.p95Ms,
        p99Ms: stats.p99Ms,
        maxMs: stats.maxMs,
        meanMs: stats.meanMs,
        ...(resource || {}),
      };
      report.samples.push(sample);
      windowLatencies = [];
      windowFailures = 0;
      lastSampleAt = nowSec;
      return sample;
    };

    const writeProgress = (finished) => {
      const elapsedSec = Math.round((Date.now() - soakStart) / 1000);
      writeJsonAtomic(PROGRESS, {
        schema: 'bridge.node-soak.progress/1',
        outPath: path.relative(ROOT, OUT),
        startedAt,
        updatedAt: new Date().toISOString(),
        finished,
        plan: { seconds: SECONDS, maxRps: MAX_RPS, sampleEverySec: SAMPLE_EVERY },
        elapsedSec,
        remainingSec: Math.max(0, SECONDS - elapsedSec),
        requests: count,
        failures,
        perSecond: elapsedSec > 0 ? Number((count / elapsedSec).toFixed(1)) : 0,
        daemonPid: child ? child.pid : null,
        daemonAlive: child ? child.exitCode === null : false,
        samples: report.samples,
        failureSamples: report.failureSamples.slice(0, 20),
      });
    };

    const onSignal = () => {
      interrupted = true;
    };
    process.once('SIGINT', onSignal);
    process.once('SIGTERM', onSignal);

    while (Date.now() - soakStart < SECONDS * 1000) {
      if (interrupted) break;
      if (child.exitCode !== null || daemonExit) {
        daemonDied = { atSec: Math.round((Date.now() - soakStart) / 1000), exitCode: child.exitCode ?? daemonExit?.code ?? null, signal: daemonExit?.signal ?? child.signalCode ?? null, reason: 'exited' };
        break;
      }
      const mod = count % 50;
      let method;
      let expect;
      if (mod === 49) {
        method = 'no.such.method';
        expect = 404;
      } else {
        const m = count % 10;
        method = m < 7 ? 'status' : m === 7 ? 'browsers' : m === 8 ? 'session.list' : 'audit.list';
        expect = 200;
      }
      const t0 = process.hrtime.bigint();
      const res = await rpcCall({ port, token: daemonToken, method });
      const ms = Number(process.hrtime.bigint() - t0) / 1e6;
      windowLatencies.push(ms);
      let ok = res.status === expect;
      if (ok && expect === 200) ok = !!(res.body && res.body.ok === true);
      if (!ok) {
        failures += 1;
        consecutiveFailures += 1;
        windowFailures += 1;
        if (report.failureSamples.length < 20) {
          report.failureSamples.push({
            atSec: Math.round((Date.now() - soakStart) / 1000),
            method,
            status: res.status,
            expected: expect,
            error: res.error || (res.body && res.body.error && res.body.error.code) || null,
          });
        }
      } else {
        consecutiveFailures = 0;
      }
      count += 1;
      // 连续 10 次失败视为 daemon 卡死/不可用：立即停跑并保留证据（不空耗 72h）。
      if (consecutiveFailures >= 10) {
        daemonDied = { atSec: Math.round((Date.now() - soakStart) / 1000), exitCode: child.exitCode, signal: daemonExit?.signal ?? null, reason: 'unresponsive' };
        break;
      }

      const elapsedSec = (Date.now() - soakStart) / 1000;
      if (elapsedSec - lastSampleAt >= SAMPLE_EVERY) {
        const s = await sampleNow(Math.round(elapsedSec));
        log(`已跑 ${Math.round(elapsedSec / 60)} 分钟：请求 ${count}，失败 ${failures}，${s.wsMiB ?? '?'}MiB / 句柄 ${s.handles ?? '?'} / 线程 ${s.threads ?? '?'}`);
      }
      if (elapsedSec - lastCheckpointAt >= Math.min(60, SAMPLE_EVERY)) {
        lastCheckpointAt = elapsedSec;
        writeProgress(false);
      }
      if (elapsedSec - lastLogAt >= 600) {
        lastLogAt = elapsedSec;
        log(`进度：${Math.round(elapsedSec / 60)} / ${Math.round(SECONDS / 60)} 分钟，请求 ${count}，失败 ${failures}`);
      }
      if (MAX_RPS > 0) {
        const targetMs = (count / MAX_RPS) * 1000;
        const ahead = targetMs - (Date.now() - soakStart);
        if (ahead > 0) await sleep(Math.min(500, Math.max(1, Math.round(ahead))));
      }
    }

    const completed = !interrupted && !daemonDied && Date.now() - soakStart >= SECONDS * 1000 - 1000;
    // 收尾采样（把最后一个窗口的延迟补进 samples；若正好在采样点则不重复加）。
    const finalElapsedSec = Math.round((Date.now() - soakStart) / 1000);
    if (windowLatencies.length || !report.samples.length || report.samples[report.samples.length - 1].atSec !== finalElapsedSec) {
      await sampleNow(finalElapsedSec);
    }
    const last = report.samples[report.samples.length - 1];
    const first = report.samples[0];
    const handleDelta = first && last && typeof first.handles === 'number' && typeof last.handles === 'number' ? last.handles - first.handles : null;
    const threadDelta = first && last && typeof first.threads === 'number' && typeof last.threads === 'number' ? last.threads - first.threads : null;
    const wsDelta = first && last && typeof first.wsMiB === 'number' && typeof last.wsMiB === 'number' ? Number((last.wsMiB - first.wsMiB).toFixed(2)) : null;
    // 72h 斜率去掉前 30 分钟预热（JIT/堆扩容），短测回退到全样本（只展示，不参与判定）。
    const slopePoints = report.samples.filter((s) => s.atSec >= 1800);
    const wsSlope = wsSlopePer24h(slopePoints.length >= 3 ? slopePoints : report.samples);
    // 判定用“最后 RSS_WINDOW_SEC（默认 24h）”窗口的斜率；样本不足 4 个时回退整体。
    const lastSec = last ? last.atSec : finalElapsedSec;
    const recentPoints = report.samples.filter((s) => s.atSec >= Math.max(1800, lastSec - RSS_WINDOW_SEC));
    const wsSlopeRecent = wsSlopePer24h(recentPoints.length >= 4 ? recentPoints : (slopePoints.length >= 3 ? slopePoints : report.samples));

    // 首/末小时 p99：取窗口 p99 的中位数（每 10 分钟一个窗口；末小时不足 1 个窗口时用最后一个窗口）。
    const hourWindows = (from, to) => report.samples.filter((s) => s.atSec >= from && s.atSec <= to && typeof s.p99Ms === 'number');
    const firstHourWindows = hourWindows(1, Math.min(3600, Math.max(1, SECONDS)));
    const lastHourWindows = hourWindows(Math.max(1, SECONDS - 3600), SECONDS + 1);
    const firstHourP99 = median(firstHourWindows.map((s) => s.p99Ms));
    const lastHourP99 = median(lastHourWindows.map((s) => s.p99Ms));
    const p99Ratio = firstHourP99 && lastHourP99 ? Number((lastHourP99 / firstHourP99).toFixed(3)) : null;

    const reasons = [];
    if (daemonDied) reasons.push(daemonDied.reason === 'unresponsive' ? 'daemon-unresponsive' : 'daemon-died');
    if (interrupted) reasons.push('interrupted');
    if (!completed && !daemonDied && !interrupted) reasons.push('not-completed');
    if (failures > 0) reasons.push('rpc-failures');
    if (handleDelta !== null && handleDelta > HANDLE_FAIL) reasons.push('handle-growth');
    if (threadDelta !== null && threadDelta > THREAD_FAIL) reasons.push('thread-growth');
    // RSS 斜率与 p99 退化只在样本跨度足够时判定（短测只展示，避免把预热涨内存判成泄漏）；
    // RSS 用“最后 24h”斜率（见 RSS_WINDOW_SEC 注释），至少跑满 6h 才判定。
    if (finalElapsedSec >= 21600 && wsSlopeRecent !== null && wsSlopeRecent > RSS_FAIL_MIB) reasons.push('rss-growth');
    if (finalElapsedSec >= 7200 && p99Ratio !== null && p99Ratio > P99_RATIO_FAIL) reasons.push('p99-degradation');
    const fullSoak = completed && SECONDS >= FULL_THRESHOLD_SEC;
    const verdict = reasons.length ? 'FAIL' : 'PASS';

    report.results = {
      verdict,
      completed,
      fullSoak,
      reasons,
      durationSec: finalElapsedSec,
      requests: count,
      failures,
      perSecond: finalElapsedSec > 0 ? Number((count / finalElapsedSec).toFixed(1)) : 0,
      handleDelta,
      threadDelta,
      wsDeltaMiB: wsDelta,
      wsSlopeMiBPer24h: wsSlope,
      wsSlopeLast24hMiBPer24h: wsSlopeRecent,
      firstHourP99Ms: firstHourP99,
      lastHourP99Ms: lastHourP99,
      p99Ratio,
      thresholds: {
        handleDeltaFail: HANDLE_FAIL,
        threadDeltaFail: THREAD_FAIL,
        rssSlopeMiBPer24hFail: RSS_FAIL_MIB,
        rssWindowSec: RSS_WINDOW_SEC,
        p99RatioFail: P99_RATIO_FAIL,
      },
      daemonDied,
      interrupted,
    };
    report.daemon.exited = daemonDied !== null || child.exitCode !== null;
    report.daemon.exitCode = child.exitCode;
    report.daemon.signal = child.signalCode;
    writeProgress(true);
    await cleanup();
    writeJsonAtomic(OUT, report);
    log(`完成：verdict=${verdict} requests=${count} failures=${failures} fullSoak=${fullSoak} reasons=${reasons.join(',') || 'none'}`);
    process.stdout.write(JSON.stringify(report.results, null, 2) + '\n');
    process.exitCode = verdict === 'PASS' ? 0 : 1;
  } catch (error) {
    report.results = { verdict: 'FAIL', completed: false, fullSoak: false, reasons: ['runner-error'], error: String((error && error.stack) || error) };
    writeJsonAtomic(OUT, report);
    await cleanup();
    process.stderr.write('soak 运行异常：' + String((error && error.stack) || error) + '\n');
    process.exitCode = 1;
  }
}

main();
