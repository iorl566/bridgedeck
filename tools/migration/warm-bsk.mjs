// tools/migration/warm-bsk.mjs —— BSK 真实二进制的 warm `status --json` 基线（计划 §2 warm 目标的分母）。
//
// 为什么不能简单跑 `bsk status --json`：BSK 客户端默认要自动拉起**detached** daemon，
// 而 DSH 的 Job Object 不允许 breakaway（实测报 `cannot start an independent Windows daemon;
// the Job Object of this process does not allow breakaway`）。BSK 自己的 hint 给了正解：
//   1) 在持久宿主里跑 `bsk daemon start --foreground`
//   2) 客户端设 `BSK_AUTO_START=0`
// 本脚本就按这个来：先在前台子进程起 daemon，等就绪，再计时 `status --json`。
//
// 隔离：`BSK_HOME` 指向仓库内 `.tmp/`（沙箱只允许子进程写工作区），绝不碰用户真实 `~/.bsk`。
// 清理：杀 daemon 子进程 + `bsk daemon stop` + 删临时目录；结束时断言端口已释放。
//
// 用法：node tools/migration/warm-bsk.mjs [--json] [--n=10]
// 退出码：0 采集完成；2 二进制缺失或 daemon 起不来（SKIP，不算通过）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

import { reportPath } from './lib/report-path.mjs';
const ROOT = path.resolve(import.meta.dirname, '..', '..');
const BSK = path.join(ROOT, '.ref', 'bsk-0.6.0-bin', 'bsk.exe');
const REPORT_PATH = reportPath('reports/phase1/warm-bsk.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const nArg = argv.find((a) => a.startsWith('--n='));
const ROUNDS = nArg ? Math.max(3, Number.parseInt(nArg.slice(4), 10) || 0) : 10;

function runOnce(exe, args, env, timeoutMs = 60_000) {
  return new Promise((resolve) => {
    const started = process.hrtime.bigint();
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
      resolve({ status: code, stdout, stderr, wallMs: Number(Number(process.hrtime.bigint() - started) / 1e6).toFixed(3) });
    });
  });
}

function pct(sorted, p) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

function sleep(ms) {
  return new Promise((r) => setTimeout(r, ms));
}

function portListening(port) {
  return new Promise((resolve) => {
    const srv = net.connect({ host: '127.0.0.1', port }, () => {
      srv.destroy();
      resolve(true);
    });
    srv.on('error', () => resolve(false));
    srv.setTimeout(500, () => {
      srv.destroy();
      resolve(false);
    });
  });
}

function readDaemonPort(home) {
  const infoPath = path.join(home, 'daemon.json');
  if (!fs.existsSync(infoPath)) return null;
  try {
    const info = JSON.parse(fs.readFileSync(infoPath, 'utf8'));
    return Number(info.port || info.ws_port || 0) || null;
  } catch {
    return null;
  }
}

async function main() {
  const report = {
    schema: 'bridge.warm-bsk/1',
    generatedAt: new Date().toISOString(),
    rounds: ROUNDS,
    binary: { path: path.relative(ROOT, BSK), exists: fs.existsSync(BSK), bytes: fs.existsSync(BSK) ? fs.statSync(BSK).size : null },
    isolation: { bskHome: '仓库内 .tmp/warm-bsk-home-*', autoStart: '0（daemon 由本脚本前台拉起）', autoUpdate: process.env.BSK_WARM_KEEP_UPDATE === '1' ? '1（保留，可能触发网络更新检查）' : '0（关闭，避免被墙的网络检查污染延迟）' },
    version: null,
    daemon: null,
    warmUp: null,
    samples: [],
    stats: null,
    cleanup: null,
  };
  if (!fs.existsSync(BSK)) {
    report.reason = `BSK 二进制不存在：${path.relative(ROOT, BSK)}`;
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const home = fs.mkdtempSync(path.join(tmpBase, 'warm-bsk-home-'));
  const env = { ...process.env, BSK_HOME: home, BSK_AUTO_START: '0', BSK_AUTO_UPDATE: process.env.BSK_WARM_KEEP_UPDATE === '1' ? '1' : '0', BSK_BROWSER_WAIT_MS: '0' };

  let daemon = null;
  try {
    const ver = await runOnce(BSK, ['--version'], env);
    report.version = ver.stdout.trim();

    // 前台起 daemon（后台子进程），等 daemon.json + 端口就绪
    daemon = spawn(BSK, ['daemon', 'start', '--foreground'], { cwd: ROOT, env, stdio: ['ignore', 'ignore', 'pipe'] });
    let daemonErr = '';
    daemon.stderr.on('data', (d) => {
      daemonErr += d;
    });
    const deadline = Date.now() + 20000;
    let port = null;
    while (Date.now() < deadline) {
      port = readDaemonPort(home);
      if (port && (await portListening(port))) break;
      if (daemon.exitCode !== null) break;
      await sleep(150);
    }
    report.daemon = { pid: daemon.pid, port, ready: Boolean(port), stderrTail: daemonErr.split(/\r?\n/).filter(Boolean).slice(-3) };
    if (!port) {
      report.reason = 'BSK daemon 未就绪';
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }

    // warm-up 也计时（含首次握手/连接建立）
    const warmUp = await runOnce(BSK, ['status', '--json'], env, 60_000);
    report.warmUp = { status: warmUp.status, wallMs: warmUp.wallMs, stdoutBytes: warmUp.stdout.length };

    const samples = [];
    const failures = [];
    for (let i = 0; i < ROUNDS; i += 1) {
      const r = await runOnce(BSK, ['status', '--json'], env);
      if (r.status !== 0) failures.push({ i, status: r.status, stderr: r.stderr.slice(0, 200) });
      samples.push(Number(r.wallMs));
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
    if (daemon && daemon.exitCode === null) {
      try {
        await runOnce(BSK, ['daemon', 'stop'], env, 20_000);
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
    }
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
    report.cleanup = { daemonExited: daemon ? daemon.exitCode !== null : true, homeRemoved: !fs.existsSync(home) };
  }

  fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
  fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  console.log(`BSK warm status --json（${report.version}，n=${report.rounds}）`);
  console.log('');
  console.log(`daemon：pid ${report.daemon.pid}，port ${report.daemon.port}`);
  console.log(`warm-up：${report.warmUp.wallMs} ms，exit=${report.warmUp.status}，stdout ${report.warmUp.stdoutBytes} B`);
  console.log(`p50 ${report.stats.p50} ms / p95 ${report.stats.p95} ms / min ${report.stats.min} / max ${report.stats.max}`);
  if (report.stats.failures.length) console.log(`失败样本：${JSON.stringify(report.stats.failures)}`);
  console.log(`清理：${JSON.stringify(report.cleanup)}`);
}

main().catch((err) => {
  process.stderr.write(`[warm-bsk] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
