// tools/migration/warm-rust.mjs —— 全 Rust 路径的 warm `status --json`（bb-cli → bb-daemon）。
//
// 为什么需要它：`warm-status.mjs` 测的是 CLI 对着 **Node daemon**；`warm-bsk.mjs` 测的是 BSK 自己。
// 计划 §2 的 warm 目标是"≤ BSK 实测的 50%"，分母必须是真实 BSK 0.6.0（现在有二进制了），
// 分子应该是**全 Rust 路径**，否则会拿"Rust CLI + Node daemon"去和一个纯 Rust 单二进制比，口径不公。
//
// 口径与 warm-bsk.mjs 一致：Node `spawn` → exit 的 wall time，轮转前先 warm-up。
// 隔离：`BB_HOME`/`BB_HOME_RS` 都指向仓库内 `.tmp/`（沙箱只允许子进程写工作区），随机端口，结束清理。
//
// 用法：node tools/migration/warm-rust.mjs [--json] [--n=20]
// 退出码：0 采集完成；2 二进制缺失/daemon 未就绪（SKIP）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

import { reportPath } from './lib/report-path.mjs';
const ROOT = path.resolve(import.meta.dirname, '..', '..');
const CLI = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli');
const DAEMON = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon');
const REPORT_PATH = reportPath('reports/phase1/warm-rust.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const nArg = argv.find((a) => a.startsWith('--n='));
const ROUNDS = nArg ? Math.max(3, Number.parseInt(nArg.slice(4), 10) || 0) : 20;

function log(m) {
  if (!asJson) process.stderr.write(`[warm-rust] ${m}\n`);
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

function runOnce(exe, args, env, timeoutMs = 60_000) {
  return new Promise((resolve) => {
    const t0 = process.hrtime.bigint();
    const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (d) => {
      stdout += d;
    });
    child.stderr.on('data', (d) => {
      stderr += d;
    });
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }, timeoutMs);
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr, wall: Number(Number(process.hrtime.bigint() - t0) / 1e6).toFixed(3) });
    });
  });
}

function pct(sorted, q) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((q / 100) * sorted.length) - 1));
  return sorted[idx];
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  const report = {
    schema: 'bridge.warm-rust/1',
    generatedAt: new Date().toISOString(),
    rounds: ROUNDS,
    binaries: {
      cli: { path: path.relative(ROOT, CLI), exists: fs.existsSync(CLI), bytes: fs.existsSync(CLI) ? fs.statSync(CLI).size : null },
      daemon: { path: path.relative(ROOT, DAEMON), exists: fs.existsSync(DAEMON), bytes: fs.existsSync(DAEMON) ? fs.statSync(DAEMON).size : null },
    },
    isolation: { home: '仓库内 .tmp/warm-rust-*', port: '随机空闲端口' },
    daemon: null,
    warmUp: null,
    samples: [],
    stats: null,
    cleanup: null,
  };
  if (!fs.existsSync(CLI) || !fs.existsSync(DAEMON)) {
    report.reason = 'bb-cli 或 bb-daemon 二进制缺失（先 ci/rust/local-gate.ps1 构建）';
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const home = fs.mkdtempSync(path.join(tmpBase, 'warm-rust-'));
  const port = await freePort();
  const env = { ...process.env, BB_HOME: home, BB_HOME_RS: home };

  const daemon = spawn(DAEMON, ['--port', String(port)], { cwd: ROOT, env, stdio: ['ignore', 'ignore', 'pipe'] });
  daemon.stderr.on('data', () => {});
  try {
    const deadline = Date.now() + 20000;
    let ready = false;
    while (Date.now() < deadline) {
      if (fs.existsSync(path.join(home, 'daemon.json'))) {
        const probe = await runOnce(CLI, ['status', '--json'], env);
        if (probe.code === 0) {
          ready = true;
          report.warmUp = { code: probe.code, wallMs: probe.wall, stdoutBytes: probe.stdout.length };
          break;
        }
      }
      await sleep(120);
    }
    report.daemon = { pid: daemon.pid, port, ready };
    if (!ready) {
      report.reason = 'bb-daemon 未就绪';
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }

    const samples = [];
    const failures = [];
    for (let i = 0; i < ROUNDS; i += 1) {
      const r = await runOnce(CLI, ['status', '--json'], env);
      if (r.code !== 0) failures.push({ i, code: r.code, stderr: r.stderr.slice(0, 160) });
      samples.push(Number(r.wall));
    }
    const sorted = [...samples].sort((a, b) => a - b);
    report.samples = samples;
    report.stats = {
      n: sorted.length,
      p50: pct(sorted, 50),
      p95: pct(sorted, 95),
      min: sorted[0],
      max: sorted[sorted.length - 1],
      mean: Number((sorted.reduce((a, b) => a + b, 0) / sorted.length).toFixed(3)),
      failures: failures.slice(0, 5),
    };
  } finally {
    try {
      const token = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')).token;
      await fetch(`http://127.0.0.1:${port}/rpc`, {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-bridge-token': token },
        body: JSON.stringify({ method: 'daemon.stop', params: {} }),
      }).catch(() => {});
    } catch {
      /* ignore */
    }
    const killBy = Date.now() + 5000;
    while (daemon.exitCode === null && Date.now() < killBy) await sleep(100);
    if (daemon.exitCode === null) {
      try {
        daemon.kill();
      } catch {
        /* ignore */
      }
    }
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
    report.cleanup = { daemonExited: daemon.exitCode !== null, homeRemoved: !fs.existsSync(home) };
  }

  fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
  fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  log(`全 Rust warm status --json（n=${report.rounds}，daemon port ${report.daemon.port}）`);
  console.log(`warm-up：${report.warmUp.wallMs} ms，exit=${report.warmUp.code}`);
  console.log(`p50 ${report.stats.p50} ms / p95 ${report.stats.p95} ms / min ${report.stats.min} / max ${report.stats.max}`);
  if (report.stats.failures.length) console.log(`失败样本：${JSON.stringify(report.stats.failures)}`);
  console.log(`清理：${JSON.stringify(report.cleanup)}`);
}

main().catch((err) => {
  process.stderr.write(`[warm-rust] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
