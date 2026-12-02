// tools/migration/concurrency-compare.mjs —— CLI 并发能力对比：BridgeDeck(Rust) vs BSK 0.6.0。
//
// 为什么需要：成绩单里"并发"一栏此前是**未验证**。这里用同口径测：
// 同一台机器、同样的命令语义（status）、同样的并发度，各自对**本进程守护的 daemon** 发起 N 个
// 并行 CLI 进程，比较总墙钟时间、单进程 p50/p95 与失败数。
//
// 口径说明（避免误读）：
// - 两边都包含"进程启动 + IPC + 渲染"；这是**CLI 并发**，不是 daemon 内部 RPC 并发；
//   后者已由 daemon-soak 覆盖。
// - BSK 必须关掉浏览器等待（BSK_BROWSER_WAIT_MS=0），否则测的是"等扩展"而不是并发能力。
// - 隔离 home：Rust 用 BB_HOME，BSK 用 BSK_HOME；都不碰用户目录。
//
// 用法：node tools/migration/concurrency-compare.mjs [--concurrency=32] [--rounds=3] [--json]

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const num = (name, fallback) => {
  const found = argv.find((item) => item.startsWith(`--${name}=`));
  return found ? Number(found.slice(name.length + 3)) : fallback;
};
const CONCURRENCY = num('concurrency', 32);
const ROUNDS = num('rounds', 3);
const outArg = argv.find((item) => item.startsWith('--out='));
const REPORT = outArg
  ? path.resolve(ROOT, outArg.slice('--out='.length))
  : path.join(ROOT, 'reports', 'phase3', 'concurrency-compare.json');

const RUST_DAEMON = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon');
const RUST_CLI = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli');
const BSK = path.join(ROOT, '.ref', 'bsk-0.6.0-bin', 'bsk.exe');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

function pct(values, ratio) {
  if (!values.length) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.ceil((ratio / 100) * sorted.length) - 1);
  return Number(sorted[index].toFixed(2));
}

function runOnce(exe, args, env, timeoutMs = 30000) {
  return new Promise((resolve) => {
    const started = process.hrtime.bigint();
    const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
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
      const ms = Number(process.hrtime.bigint() - started) / 1e6;
      const ok = code === 0 && stdout.includes('{');
      resolve({ ms, ok, code });
    });
    child.on('error', () => resolve({ ms: -1, ok: false, code: -1 }));
  });
}

async function health(port, timeoutMs = 20000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const ok = await new Promise((resolve) => {
      const request = net.connect(port, '127.0.0.1');
      request.on('error', () => resolve(false));
      request.on('connect', () => {
        request.destroy();
        resolve(true);
      });
      setTimeout(() => {
        request.destroy();
        resolve(false);
      }, 500);
    });
    if (ok) return true;
    await sleep(120);
  }
  return false;
}

async function main() {
  for (const file of [RUST_DAEMON, RUST_CLI, BSK]) {
    if (!fs.existsSync(file)) {
      console.log(JSON.stringify({ schema: 'bridge.concurrency/1', verdict: 'SKIP', reason: `缺 ${path.relative(ROOT, file)}` }));
      process.exit(2);
    }
  }
  const tmp = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmp, { recursive: true });
  const rustHome = fs.mkdtempSync(path.join(tmp, 'conc-rust-'));
  const bskHome = fs.mkdtempSync(path.join(tmp, 'conc-bsk-'));
  const rustPort = await freePort();

  const rustDaemon = spawn(RUST_DAEMON, ['--port', String(rustPort)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME_RS: rustHome },
    stdio: ['ignore', 'ignore', 'ignore'],
  });
  const bskDaemon = spawn(BSK, ['daemon', 'start', '--foreground'], {
    cwd: ROOT,
    env: { ...process.env, BSK_HOME: bskHome, BSK_BROWSER_WAIT_MS: '0', BSK_AUTO_START: '0' },
    stdio: ['ignore', 'ignore', 'ignore'],
  });

  const cleanup = () => {
    for (const [proc, home] of [
      [rustDaemon, rustHome],
      [bskDaemon, bskHome],
    ]) {
      try {
        proc.kill();
      } catch {
        /* ignore */
      }
      try {
        fs.rmSync(home, { recursive: true, force: true });
      } catch {
        /* ignore */
      }
    }
  };

  try {
    const rustReady = await health(rustPort);
    // BSK：用 status 探测就绪（它会等 daemon）
    let bskReady = false;
    const bskEnv = { ...process.env, BSK_HOME: bskHome, BSK_BROWSER_WAIT_MS: '0', BSK_AUTO_START: '0' };
    for (let i = 0; i < 40 && !bskReady; i += 1) {
      const probe = await runOnce(BSK, ['status', '--json'], bskEnv, 5000);
      if (probe.ok) bskReady = true;
      else await sleep(250);
    }
    if (!rustReady || !bskReady) {
      cleanup();
      console.log(JSON.stringify({ schema: 'bridge.concurrency/1', verdict: 'SKIP', reason: `daemon 未就绪 rust=${rustReady} bsk=${bskReady}` }));
      process.exit(2);
    }

    const rustEnv = { ...process.env, BB_HOME: rustHome, BB_AUTO_START: '0', BB_NO_PROBE: '1' };
    const measure = async (label, exe, args, env) => {
      const rounds = [];
      for (let round = 0; round < ROUNDS; round += 1) {
        const started = process.hrtime.bigint();
        const results = await Promise.all(
          Array.from({ length: CONCURRENCY }, () => runOnce(exe, args, env)),
        );
        const wall = Number(process.hrtime.bigint() - started) / 1e6;
        rounds.push({
          wallMs: Number(wall.toFixed(1)),
          failures: results.filter((item) => !item.ok).length,
          p50: pct(results.filter((item) => item.ok).map((item) => item.ms), 50),
          p95: pct(results.filter((item) => item.ok).map((item) => item.ms), 95),
        });
      }
      const walls = rounds.map((item) => item.wallMs).sort((a, b) => a - b);
      const p50s = rounds.map((item) => item.p50).sort((a, b) => a - b);
      return {
        label,
        rounds,
        medianWallMs: walls[Math.floor(walls.length / 2)],
        medianP50Ms: p50s[Math.floor(p50s.length / 2)],
        failures: rounds.reduce((sum, item) => sum + item.failures, 0),
      };
    };

    const rust = await measure('bb-cli (Rust)', RUST_CLI, ['status', '--json'], rustEnv);
    const bsk = await measure('bsk 0.6.0', BSK, ['status', '--json'], bskEnv);

    const report = {
      schema: 'bridge.concurrency/1',
      concurrency: CONCURRENCY,
      rounds: ROUNDS,
      note: 'CLI 并发（进程启动 + IPC + 渲染）；BSK 已关浏览器等待；两侧各自守护 daemon',
      rust,
      bsk,
      wallRatio: Number((rust.medianWallMs / bsk.medianWallMs).toFixed(3)),
      p50Ratio: Number((rust.medianP50Ms / bsk.medianP50Ms).toFixed(3)),
    };
    fs.mkdirSync(path.dirname(REPORT), { recursive: true });
    fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

    if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    else {
      console.log(`并发对比（N=${CONCURRENCY}，${ROUNDS} 轮）`);
      for (const side of [rust, bsk]) {
        console.log(`  ${side.label.padEnd(16)} 墙钟中位 ${side.medianWallMs} ms，单进程 p50 中位 ${side.medianP50Ms} ms，失败 ${side.failures}`);
      }
      console.log(`  比值：墙钟 ${report.wallRatio}×，p50 ${report.p50Ratio}×（<1 表示我们更快）`);
      console.log(`报告：${path.relative(ROOT, REPORT)}`);
    }
    process.exitCode = 0;
  } finally {
    cleanup();
  }
}

main().catch((error) => {
  process.stderr.write(`[concurrency-compare] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
