#!/usr/bin/env node
// tools/migration/baseline.mjs —— Phase 0 / WP0.1 基线与对比采集（owner: test-agent）
//
// 目的：用**实测**方式产出 BridgeDeck 0.4.5 的性能/规模基线，并把"采集不到"的项
// 连同原因一起写进报告，绝不用估计值凑数。
//
// 采集项（对应 docs/RUST-MIGRATION-PHASE0-PLAN.md §4 WP0.1）：
//   1. CLI 冷启动：spawn `node cli/bridge.mjs --version`，n=15，报 p50/p95。
//   2. warm：隔离 BB_HOME（OS 临时目录）+ 独立 BB_PORT + BB_NO_PROBE=1，
//      先跑一次 `status --json` 拉起 daemon，再跑 n=10 次 `status --json`。
//   3. daemon 内存：从隔离 daemon.json 取 pid，用 Get-Process 读 RSS；
//      拿不到就写 unavailable 并给出原因（不编数）。
//   4. 包体：只读统计 dist/ 下已有 `BridgeDeck-cli-*` 包大小，不构建。
//   5. 测试面：`node --test tests/unit/*.test.mjs` 的通过/失败数（TAP 摘要口径）。
//   6. flaky：3 个代表性单测文件各重复跑 3 次，统计不稳定用例数。
//   7. BSK 对照：`.ref/cli/bsk.exe`(0.4.2) 与 `ref/bsk-0.5.0-bin/bsk.exe`(0.5.0)
//      的 `--version` 冷启动 p50（n=10）；0.6.0 本地无二进制，行为差分推迟 Phase 1。
//
// 产出：reports/phase0/baseline.json + reports/phase0/baseline.md（+ 单测原始 TAP 日志）
//
// 安全约束（对应计划 §9 红线）：
//   - 只读仓库；唯一写入范围 = reports/phase0/**（本脚本）与 OS 临时目录（隔离 BB_HOME）。
//   - 绝不触碰用户真实 daemon：BB_HOME 指向临时目录，BB_PORT 用随机空闲端口，
//     BB_NO_PROBE=1 关掉"猜孤儿端口"探测（否则可能探测到用户真实 daemon 的 52900）。
//   - 不构建包、不修改 package.json / dist / extension / lib / daemon / mcp / crates。
//
// 用法：
//   node tools/migration/baseline.mjs            # 采集并写 json+md，stdout 打印 markdown 摘要
//   node tools/migration/baseline.mjs --json     # 采集并写 json+md，stdout 打印 JSON（G0-1 证据命令）
//   node tools/migration/baseline.mjs --md       # 只打印 markdown 摘要
//   node tools/migration/baseline.mjs --skip=tests,flaky
//   node tools/migration/baseline.mjs --n-cold=15 --n-warm=10 --n-bsk=10 --flaky-runs=3
//   node tools/migration/baseline.mjs --no-write # 不写文件，仅采集
//
// 退出码：0 = 报告已产出（单项 unavailable 不算失败，会写进"未采集项"）；
//         1 = 硬性采集项 error / 报告写入失败（G0-1 不通过）。

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const REPORT_DIR = path.join(REPO_ROOT, 'reports', 'phase0');
const JSON_PATH = path.join(REPORT_DIR, 'baseline.json');
const MD_PATH = path.join(REPORT_DIR, 'baseline.md');
const TAP_LOG_PATH = path.join(REPORT_DIR, 'unit-tests.tap.log');

const PACKAGE_JSON = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8'));
const APP_VERSION = PACKAGE_JSON.version;

// 默认采集参数（n 与 Phase 0 计划一致：冷启动 n≥15，warm n=10，BSK n=10，flaky n=3）
const DEFAULTS = {
  nCold: 15,
  nWarm: 10,
  nBsk: 10,
  flakyRuns: 3,
  // 总时间预算：10 分钟硬上限内留 60s 余量给收尾/写盘
  budgetMs: 540_000,
  suiteTimeoutMs: 300_000,
  perTestTimeoutMs: 120_000,
  flakyFiles: [
    'tests/unit/method-catalog.test.mjs', // 方法目录面
    'tests/unit/error-codes.test.mjs', // 错误码面
    'tests/unit/protocol-version.test.mjs', // 协议版本常量面
  ],
  skip: new Set(),
  outDir: REPORT_DIR,
  write: true,
  print: 'md', // md | json | none
};

// ---------------------------------------------------------------------------
// 小工具
// ---------------------------------------------------------------------------

function log(msg) {
  process.stderr.write(`[baseline] ${msg}\n`);
}

function nowIso() {
  return new Date().toISOString();
}

function round(n, digits = 3) {
  return Number(Number(n).toFixed(digits));
}

function percentile(sortedAsc, p) {
  if (!sortedAsc.length) return null;
  const rank = Math.ceil((p / 100) * sortedAsc.length);
  const idx = Math.max(0, Math.min(sortedAsc.length - 1, rank - 1));
  return sortedAsc[idx];
}

function stats(samples) {
  if (!samples.length) return null;
  const s = [...samples].sort((a, b) => a - b);
  const sum = s.reduce((a, b) => a + b, 0);
  return {
    n: s.length,
    p50: round(percentile(s, 50)),
    p95: round(percentile(s, 95)),
    min: round(s[0]),
    max: round(s[s.length - 1]),
    mean: round(sum / s.length),
    unit: 'ms',
  };
}

function hrtimeMs(start) {
  return Number(process.hrtime.bigint() - start) / 1e6;
}

/** 同步 sleep（主线程；用于等待 daemon ping 退出/端口释放）。 */
function sleepSync(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

/** 跑一次子进程并计时；stdout/stderr 截断后返回，避免报告膨胀。 */
function runOnce(command, args, options = {}) {
  const start = process.hrtime.bigint();
  const res = spawnSync(command, args, {
    cwd: options.cwd || REPO_ROOT,
    env: options.env || process.env,
    timeout: options.timeoutMs || 120_000,
    encoding: 'utf8',
    windowsHide: true,
    maxBuffer: 32 * 1024 * 1024,
  });
  return {
    wallMs: round(hrtimeMs(start)),
    status: res.status,
    signal: res.signal,
    stdout: typeof res.stdout === 'string' ? res.stdout : '',
    stderr: typeof res.stderr === 'string' ? res.stderr : '',
    error: res.error ? { code: res.error.code || null, message: String(res.error.message || res.error) } : null,
  };
}

function parseJsonOutput(text) {
  const trimmed = String(text || '').trim();
  if (!trimmed) return null;
  // CLI 的 --json 输出是单行 JSON；容忍前后空白
  try {
    return JSON.parse(trimmed);
  } catch {
    const start = trimmed.indexOf('{');
    const end = trimmed.lastIndexOf('}');
    if (start >= 0 && end > start) {
      try {
        return JSON.parse(trimmed.slice(start, end + 1));
      } catch {
        return null;
      }
    }
    return null;
  }
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    return err && err.code === 'EPERM';
  }
}

function findFreePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const port = srv.address().port;
      srv.close(() => resolve(port));
    });
  });
}

function tailText(file, maxLines = 12) {
  try {
    const text = fs.readFileSync(file, 'utf8');
    const lines = text.split(/\r?\n/).filter(Boolean);
    return lines.slice(-maxLines);
  } catch {
    return [];
  }
}

// ---------------------------------------------------------------------------
// 0. 环境元数据（只读）
// ---------------------------------------------------------------------------

function collectGit() {
  const candidates = ['D:/tools/PortableGit/cmd/git.exe', 'git'];
  const attempts = [];
  for (const exe of candidates) {
    const head = runOnce(exe, ['rev-parse', 'HEAD'], { timeoutMs: 15_000 });
    if (head.status === 0) {
      const branch = runOnce(exe, ['rev-parse', '--abbrev-ref', 'HEAD'], { timeoutMs: 15_000 });
      const status = runOnce(exe, ['status', '--porcelain'], { timeoutMs: 15_000 });
      const dirty = status.status === 0 ? status.stdout.split(/\r?\n/).filter(Boolean) : [];
      return {
        status: 'ok',
        exe,
        head: head.stdout.trim(),
        branch: branch.status === 0 ? branch.stdout.trim() : null,
        dirtyFileCount: dirty.length,
        dirtyFilesSample: dirty.slice(0, 20),
      };
    }
    attempts.push({ exe, status: head.status, error: head.error, stderr: head.stderr.slice(0, 200) });
  }
  return { status: 'unavailable', reason: 'git 不在 PATH 上，且已知备选路径不可用', attempts };
}

function collectEnv() {
  const cpus = os.cpus();
  return {
    platform: process.platform,
    arch: process.arch,
    osRelease: os.release(),
    node: process.version,
    nodeExecPath: process.execPath,
    cpuModel: cpus.length ? cpus[0].model.trim() : 'unknown',
    cpuCount: cpus.length,
    totalMemBytes: os.totalmem(),
    repoRoot: REPO_ROOT,
    appVersion: APP_VERSION,
    git: collectGit(),
  };
}

// ---------------------------------------------------------------------------
// 1. CLI 冷启动：node cli/bridge.mjs --version
// ---------------------------------------------------------------------------

function collectCliCold(n) {
  log(`采集 CLI 冷启动（n=${n}）...`);
  const samples = [];
  const failures = [];
  let stdout = '';
  for (let i = 0; i < n; i += 1) {
    const r = runOnce(process.execPath, ['cli/bridge.mjs', '--version'], { timeoutMs: 30_000 });
    if (r.status === 0) {
      samples.push(r.wallMs);
      stdout = r.stdout.trim();
    } else {
      failures.push({ i, status: r.status, signal: r.signal, error: r.error, stderr: r.stderr.slice(0, 300) });
    }
  }
  const out = {
    status: samples.length === n ? 'ok' : samples.length ? 'partial' : 'error',
    command: 'node cli/bridge.mjs --version',
    cwd: 'REPO_ROOT',
    iterations: n,
    successfulIterations: samples.length,
    stdout,
    versionMatchesPackageJson: stdout === APP_VERSION,
    samples,
    stats: stats(samples),
    failures,
    note: '口径：每次 spawn 全新 node 进程并计时（spawn→exit）；未清空 OS 文件缓存，属"进程冷启动"而非"磁盘冷启动"。',
  };
  if (out.status !== 'ok') out.reason = `${n - samples.length}/${n} 次启动未返回退出码 0`;
  return out;
}

// ---------------------------------------------------------------------------
// 2/3. warm：隔离 BB_HOME + 独立 BB_PORT 拉起 daemon，再测 status --json；顺带取 RSS
// ---------------------------------------------------------------------------

function collectDaemonRss(pid) {
  const commandLine = `$OutputEncoding=[Console]::OutputEncoding=[Text.Encoding]::UTF8;` +
    `$p = Get-Process -Id ${pid} -ErrorAction Stop;` +
    `$cl = $null; $cmd = $null;` +
    `try { $ci = Get-CimInstance Win32_Process -Filter "ProcessId=${pid}"; $cmd = $ci.CommandLine } catch {};` +
    `[pscustomobject]@{ id=$p.Id; name=$p.ProcessName; workingSetBytes=[int64]$p.WorkingSet64; privateBytes=[int64]$p.PrivateMemorySize64; commandLine=$cmd } | ConvertTo-Json -Compress`;
  const attempts = [];
  for (const exe of ['powershell.exe', 'pwsh.exe']) {
    const r = runOnce(exe, ['-NoProfile', '-NonInteractive', '-Command', commandLine], { timeoutMs: 25_000 });
    const parsed = r.status === 0 ? parseJsonOutput(r.stdout) : null;
    if (parsed && Number.isFinite(parsed.workingSetBytes)) {
      return {
        status: 'ok',
        method: `${exe} Get-Process -Id ${pid}（WorkingSet64 / PrivateMemorySize64）`,
        pid: parsed.id,
        processName: parsed.name,
        workingSetBytes: parsed.workingSetBytes,
        workingSetMiB: round(parsed.workingSetBytes / (1024 * 1024), 2),
        privateBytes: Number.isFinite(parsed.privateBytes) ? parsed.privateBytes : null,
        privateMiB: Number.isFinite(parsed.privateBytes) ? round(parsed.privateBytes / (1024 * 1024), 2) : null,
        commandLine: parsed.commandLine || null,
        note: 'RSS 取自 Windows WorkingSet64；同一进程在不同采样时刻会浮动，不是峰值。',
      };
    }
    attempts.push({ exe, status: r.status, error: r.error, stdout: r.stdout.slice(0, 200), stderr: r.stderr.slice(0, 400) });
  }
  return {
    status: 'unavailable',
    reason: `无法用 Get-Process 读取 pid ${pid} 的内存信息（powerShell 调用失败或被拒绝）`,
    attempts,
  };
}

async function collectWarm(n) {
  log(`采集 warm status（隔离 BB_HOME，n=${n}）...`);
  const item = {
    status: 'unavailable',
    command: 'node cli/bridge.mjs status --json',
    warmUpCommand: 'node cli/bridge.mjs status --json --port <free-port>',
    iterations: n,
    homeIsolation: {
      bbHome: 'OS 临时目录（每个 run 新建并删除）',
      bbPort: '随机空闲端口（127.0.0.1）',
      bbNoProbe: '1（关闭孤儿端口探测，避免探测到用户真实 daemon）',
      bbAutoStart: '默认（允许自动拉起隔离 daemon）',
    },
    daemonInfo: null,
    warmUp: null,
    samples: [],
    stats: null,
    successRate: null,
    failures: [],
    rss: { status: 'unavailable', reason: 'warm 采集未到达 RSS 采样阶段' },
    cleanup: null,
  };

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-baseline-'));
  const home = path.join(tmpRoot, 'home');
  fs.mkdirSync(home, { recursive: true });
  const daemonJsonPath = path.join(home, 'daemon.json');
  const daemonLogPath = path.join(home, 'daemon.log');
  const port = await findFreePort();
  const env = {
    ...process.env,
    BB_HOME: home,
    BB_PORT: String(port),
    BB_NO_PROBE: '1',
    BB_DAEMON_TRACE: '0',
  };

  let daemonPid = null;
  try {
    const warmUp = runOnce(process.execPath, ['cli/bridge.mjs', 'status', '--json', '--port', String(port)], {
      env,
      timeoutMs: 60_000,
    });
    item.warmUp = {
      wallMs: warmUp.wallMs,
      status: warmUp.status,
      signal: warmUp.signal,
      error: warmUp.error,
      stderrTail: warmUp.stderr.split(/\r?\n/).filter(Boolean).slice(-5),
    };
    const warmUpJson = parseJsonOutput(warmUp.stdout);
    item.warmUp.resultSummary = warmUpJson && warmUpJson.result
      ? {
          service: warmUpJson.result.service || null,
          version: warmUpJson.result.version || null,
          protocol: warmUpJson.result.protocol || null,
          pid: warmUpJson.result.pid ?? null,
          port: warmUpJson.result.port ?? null,
          browsers: Array.isArray(warmUpJson.result.browsers) ? warmUpJson.result.browsers.length : null,
          sessions: Array.isArray(warmUpJson.result.sessions) ? warmUpJson.result.sessions.length : null,
        }
      : null;

    if (warmUp.status !== 0 || !fs.existsSync(daemonJsonPath)) {
      item.reason = `warm-up 未拉起隔离 daemon（exit=${warmUp.status}，daemon.json exists=${fs.existsSync(daemonJsonPath)}）`;
      item.daemonLogTail = tailText(daemonLogPath, 12);
      item.homeFileList = fs.readdirSync(home).slice(0, 30);
      return item;
    }

    const info = JSON.parse(fs.readFileSync(daemonJsonPath, 'utf8'));
    daemonPid = Number(info.pid);
    item.daemonInfo = {
      pid: daemonPid,
      port: info.port,
      requestedPort: port,
      portMatchesRequested: info.port === port,
      version: info.version || null,
      tls: info.tls === true,
      homeIsolated: path.resolve(home),
      // 不记录 token
    };
    if (info.port !== port) {
      item.reason = `隔离 daemon 实际端口 ${info.port} 与请求端口 ${port} 不一致（可能落到 52900 段），已放弃 warm 采集以免污染用户 daemon`;
      return item;
    }

    // n 次 warm status
    for (let i = 0; i < n; i += 1) {
      const r = runOnce(process.execPath, ['cli/bridge.mjs', 'status', '--json'], { env, timeoutMs: 30_000 });
      const parsed = parseJsonOutput(r.stdout);
      const ok = r.status === 0 && parsed && parsed.ok === true && parsed.result && typeof parsed.result === 'object';
      if (ok) {
        item.samples.push(r.wallMs);
      } else {
        item.failures.push({
          i,
          wallMs: r.wallMs,
          status: r.status,
          signal: r.signal,
          error: r.error,
          stdoutHead: r.stdout.slice(0, 200),
          stderrTail: r.stderr.split(/\r?\n/).filter(Boolean).slice(-5),
        });
      }
    }
    item.stats = stats(item.samples);
    item.successRate = item.samples.length ? round(item.samples.length / n, 3) : 0;
    item.status = item.samples.length === n ? 'ok' : item.samples.length ? 'partial' : 'error';
    if (item.status !== 'ok') item.reason = `${n - item.samples.length}/${n} 次 status --json 未成功`;

    // RSS（在 warm 之后采样，daemon 已服务过 n+1 次请求）
    item.rss = collectDaemonRss(daemonPid);
    if (item.rss.status !== 'ok') item.rss.reason = item.rss.reason || 'Get-Process 不可用';
    return item;
  } catch (err) {
    item.status = 'error';
    item.reason = `warm 采集异常：${err && err.message ? err.message : String(err)}`;
    return item;
  } finally {
    // 清理：先停隔离 daemon（只操作 home/daemon.json 里登记的 pid），再删临时目录
    const cleanup = { stopAttempts: [], tmpRootRemoved: false };
    try {
      if (daemonPid && isPidAlive(daemonPid)) {
        const stop = runOnce(process.execPath, ['cli/bridge.mjs', 'daemon', 'stop', '--json'], { env, timeoutMs: 30_000 });
        cleanup.stopAttempts.push({ via: 'cli daemon stop --json', status: stop.status, stdout: stop.stdout.trim().slice(0, 300) });
        const deadline = Date.now() + 8_000;
        while (Date.now() < deadline && isPidAlive(daemonPid)) sleepSync(150);
        if (isPidAlive(daemonPid)) {
          const kill = runOnce('taskkill', ['/PID', String(daemonPid), '/T', '/F'], { timeoutMs: 20_000 });
          cleanup.stopAttempts.push({ via: 'taskkill /T /F', status: kill.status, stdout: kill.stdout.trim().slice(0, 300), stderr: kill.stderr.trim().slice(0, 300) });
          sleepSync(300);
        }
        cleanup.daemonPidAliveAfterStop = isPidAlive(daemonPid);
      } else {
        cleanup.stopAttempts.push({ via: 'none', note: 'daemon 未登记或已退出，无需停止' });
      }
    } catch (err) {
      cleanup.stopAttempts.push({ via: 'error', message: err && err.message ? err.message : String(err) });
    }
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
      cleanup.tmpRootRemoved = !fs.existsSync(tmpRoot);
    } catch (err) {
      cleanup.tmpRootRemoved = false;
      cleanup.tmpRootError = err && err.message ? err.message : String(err);
    }
    item.cleanup = cleanup;
  }
}

// ---------------------------------------------------------------------------
// 4. 包体：dist/ 下已有 BridgeDeck-cli-* 包（只读，不构建）
// ---------------------------------------------------------------------------

function collectPackages() {
  log('统计 dist/ 已有 BridgeDeck-cli-* 包体...');
  const distDir = path.join(REPO_ROOT, 'dist');
  if (!fs.existsSync(distDir)) {
    return { status: 'unavailable', reason: 'dist/ 目录不存在' };
  }
  const prefix = 'BridgeDeck-cli-';
  const entries = fs
    .readdirSync(distDir, { withFileTypes: true })
    .filter((d) => d.isFile() && d.name.startsWith(prefix))
    .map((d) => {
      const st = fs.statSync(path.join(distDir, d.name));
      return { name: d.name, bytes: st.size, mtime: st.mtime.toISOString() };
    })
    .sort((a, b) => b.bytes - a.bytes);
  if (!entries.length) {
    return { status: 'unavailable', reason: `dist/ 下没有 ${prefix}* 文件（Phase 0 不构建包）`, distDir: 'dist' };
  }
  const totalBytes = entries.reduce((a, b) => a + b.bytes, 0);
  const versions = [...new Set(entries.map((e) => (e.name.match(/^BridgeDeck-cli-(?:bundle-)?(\d+\.\d+\.\d+)/) || [])[1]).filter(Boolean))].sort();
  const win32 = entries.filter((e) => e.name.includes('win32-x64'));
  return {
    status: 'ok',
    dir: 'dist',
    pattern: `${prefix}*`,
    matchedCount: entries.length,
    totalBytes,
    totalMiB: round(totalBytes / (1024 * 1024), 2),
    versions,
    latestWin32: win32[0] ? { name: win32[0].name, bytes: win32[0].bytes } : null,
    files: entries,
    note: '只读统计 dist/ 里既有文件，未构建、未改动；当前版本 0.4.5 的 win32 包不存在（最新 win32 包为 0.3.4），0.4.5 只有 linux-x64 tarball，因此"包体"不能代表当前版本的发布产物。',
  };
}

// ---------------------------------------------------------------------------
// 5. 测试面：node --test tests/unit/*.test.mjs
// ---------------------------------------------------------------------------

function parseTapSummary(text) {
  const pick = (key) => {
    const m = text.match(new RegExp(`^# ${key} (\\d+)$`, 'm'));
    return m ? Number(m[1]) : null;
  };
  const dur = text.match(/^# duration_ms ([\d.]+)$/m);
  return {
    tests: pick('tests'),
    suites: pick('suites'),
    pass: pick('pass'),
    fail: pick('fail'),
    cancelled: pick('cancelled'),
    skipped: pick('skipped'),
    todo: pick('todo'),
    durationMs: dur ? Number(dur[1]) : null,
  };
}

function parseTapNotOk(text) {
  const names = [];
  for (const line of text.split(/\r?\n/)) {
    const m = line.match(/^not ok \d+ - (.+)$/);
    if (m) names.push(m[1]);
  }
  return names;
}

function collectUnitTests({ suiteTimeoutMs, perTestTimeoutMs }) {
  log('采集单测面（node --test tests/unit/*.test.mjs）...');
  const item = {
    status: 'unavailable',
    command: 'node --test --test-reporter=tap --test-timeout=<ms> "tests/unit/*.test.mjs"',
    packageScriptEquivalent: 'node --test tests/unit/*.test.mjs（package.json test:unit）',
    cwd: 'REPO_ROOT',
    envOverrides: {
      BB_HOME: 'OS 临时目录（隔离，避免任何测试误用真实 daemon/home）',
      BB_NO_PROBE: '1（同上）',
      BB_DAEMON_TRACE: '0',
      note: '单测自身会注入 BB_HOME/BB_NO_PROBE（12 个文件显式设置）；此处仅作兜底隔离。',
    },
    rawLog: path.relative(REPO_ROOT, TAP_LOG_PATH).split(path.sep).join('/'),
    counts: null,
    wallMs: null,
    failingTests: [],
    failingTestCount: 0,
    note: 'TAP 摘要口径：tests/pass/fail/skipped/cancelled/todo 取自 node test runner 末行 "# ..."。',
  };
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-baseline-tests-'));
  const home = path.join(tmpRoot, 'home');
  fs.mkdirSync(home, { recursive: true });
  const env = { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_DAEMON_TRACE: '0' };
  const start = process.hrtime.bigint();
  let fd = null;
  try {
    fd = fs.openSync(TAP_LOG_PATH, 'w');
    const res = spawnSync(
      process.execPath,
      ['--test', '--test-reporter=tap', `--test-timeout=${perTestTimeoutMs}`, 'tests/unit/*.test.mjs'],
      { cwd: REPO_ROOT, env, stdio: ['ignore', fd, fd], timeout: suiteTimeoutMs, windowsHide: true },
    );
    item.wallMs = round(hrtimeMs(start));
    item.exitCode = res.status;
    item.signal = res.signal;
    if (res.error) item.spawnError = { code: res.error.code || null, message: String(res.error.message || res.error) };
  } catch (err) {
    item.status = 'error';
    item.reason = `spawn 失败：${err && err.message ? err.message : String(err)}`;
    return item;
  } finally {
    if (fd !== null) {
      try {
        fs.closeSync(fd);
      } catch {
        /* 忽略 */
      }
    }
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    } catch {
      /* 忽略 */
    }
  }

  let text = '';
  try {
    text = fs.readFileSync(TAP_LOG_PATH, 'utf8');
  } catch (err) {
    item.status = 'error';
    item.reason = `无法读取 TAP 日志：${err.message}`;
    return item;
  }
  const counts = parseTapSummary(text);
  item.counts = counts;
  const notOk = parseTapNotOk(text);
  item.failingTestCount = notOk.length;
  item.failingTests = notOk.slice(0, 50);
  if (counts.tests === null) {
    item.status = 'partial';
    item.reason = item.spawnError
      ? `单测未跑完（spawn error=${item.spawnError.code}），摘要缺失；属"部分采集"`
      : `单测未跑完（signal=${item.signal}，exit=${item.exitCode}），摘要缺失；属"部分采集"`;
    return item;
  }
  item.status = 'ok';
  item.note += ` 本次 pass=${counts.pass}，fail=${counts.fail}；失败用例已列入 failingTests（最多 50 条）。`;
  return item;
}

// ---------------------------------------------------------------------------
// 6. flaky：3 个代表性单测文件各重复跑 3 次
// ---------------------------------------------------------------------------

function parseTapTests(text) {
  const tests = [];
  for (const line of text.split(/\r?\n/)) {
    const m = line.match(/^(ok|not ok) (\d+) - (.+)$/);
    if (m) tests.push({ ok: m[1] === 'ok', name: m[3] });
  }
  return tests;
}

function collectFlaky({ files, runs }) {
  log(`采集 flaky（${files.length} 文件 × ${runs} 次）...`);
  const item = {
    status: 'ok',
    runs,
    files,
    command: 'node --test --test-reporter=tap <file>',
    results: [],
    unstableCount: 0,
    totalUniqueTests: 0,
    flakyRate: 0,
    note: '不稳定用例 = 同一测试在 N 次重复运行中通过/失败结果不一致（或某次运行缺失）。',
  };
  for (const relFile of files) {
    const absFile = path.join(REPO_ROOT, relFile);
    const fileResult = {
      file: relFile,
      exists: fs.existsSync(absFile),
      perRun: [],
      unstable: [],
      uniqueTests: 0,
    };
    if (!fileResult.exists) {
      fileResult.reason = '文件不存在，跳过';
      item.results.push(fileResult);
      continue;
    }
    for (let i = 0; i < runs; i += 1) {
      const r = runOnce(process.execPath, ['--test', '--test-reporter=tap', relFile], { timeoutMs: 120_000 });
      const tests = parseTapTests(r.stdout);
      fileResult.perRun.push({
        run: i + 1,
        exitCode: r.status,
        signal: r.signal,
        wallMs: r.wallMs,
        testCount: tests.length,
        failCount: tests.filter((t) => !t.ok).length,
        error: r.error,
      });
      // 以"执行序号 + 用例名"作键，避免同名用例合并
      tests.forEach((t, idx) => {
        const key = `${idx}:${t.name}`;
        fileResult[key] = fileResult[key] || { index: idx, name: t.name, outcomes: [] };
        fileResult[key].outcomes.push(t.ok ? 'pass' : 'fail');
      });
    }
    const keys = Object.keys(fileResult).filter((k) => k.includes(':') && fileResult[k] && Array.isArray(fileResult[k].outcomes));
    fileResult.uniqueTests = keys.length;
    for (const key of keys) {
      const entry = fileResult[key];
      const uniq = [...new Set(entry.outcomes)];
      if (uniq.length > 1 || entry.outcomes.length !== runs) {
        fileResult.unstable.push({ name: entry.name, outcomes: entry.outcomes });
      }
    }
    item.unstableCount += fileResult.unstable.length;
    item.totalUniqueTests += fileResult.uniqueTests;
    item.results.push(fileResult);
  }
  item.flakyRate = item.totalUniqueTests ? round(item.unstableCount / item.totalUniqueTests, 4) : 0;
  return item;
}

// ---------------------------------------------------------------------------
// 7. BSK 对照：0.4.2 / 0.5.0 二进制冷启动；0.6.0 本地无二进制
// ---------------------------------------------------------------------------

function collectBsk(n) {
  log(`采集 BSK 二进制 --version 冷启动（n=${n}）...`);
  const targets = [
    { label: 'bsk 0.4.2', expectedVersion: '0.4.2', exe: path.join(REPO_ROOT, '.ref', 'cli', 'bsk.exe') },
    { label: 'bsk 0.5.0', expectedVersion: '0.5.0', exe: path.join(REPO_ROOT, 'ref', 'bsk-0.5.0-bin', 'bsk.exe') },
  ];
  const binaries = [];
  for (const t of targets) {
    const relExe = path.relative(REPO_ROOT, t.exe).split(path.sep).join('/');
    const rel = {
      label: t.label,
      expectedVersion: t.expectedVersion,
      path: relExe,
      status: 'unavailable',
      iterations: n,
      samples: [],
      stats: null,
      output: null,
    };
    if (!fs.existsSync(t.exe)) {
      rel.reason = `本地不存在 ${relExe}`;
      binaries.push(rel);
      continue;
    }
    const samples = [];
    const failures = [];
    for (let i = 0; i < n; i += 1) {
      const r = runOnce(t.exe, ['--version'], { timeoutMs: 60_000 });
      if (r.status === 0) {
        samples.push(r.wallMs);
        rel.output = r.stdout.trim();
      } else {
        failures.push({ i, status: r.status, signal: r.signal, error: r.error, stderr: r.stderr.slice(0, 200) });
      }
    }
    rel.samples = samples;
    rel.stats = stats(samples);
    rel.failures = failures;
    rel.versionMatchesExpected = rel.output === `bsk ${t.expectedVersion}`;
    rel.status = samples.length === n ? 'ok' : samples.length ? 'partial' : 'error';
    if (rel.status !== 'ok') rel.reason = `${n - samples.length}/${n} 次未成功`;
    binaries.push(rel);
  }

  const candidates060 = [
    '.ref/bsk-0.6.0-bin/bsk.exe',
    '.ref/cli/bsk-0.6.0.exe',
    '.ref/bsk-0.6.0/bsk.exe',
    'ref/bsk-0.6.0-bin/bsk.exe',
  ];
  const found060 = candidates060.filter((p) => fs.existsSync(path.join(REPO_ROOT, p)));
  const srcSnapshot = fs.existsSync(path.join(REPO_ROOT, '.ref', 'bsk-0.6.0-src'));
  return {
    status: binaries.some((b) => b.status === 'ok') ? 'ok' : 'unavailable',
    binaries,
    bsk060: {
      status: found060.length ? 'available' : 'unavailable',
      checkedPaths: candidates060,
      foundPaths: found060,
      sourceSnapshotAvailable: srcSnapshot,
      reason: found060.length
        ? '本地存在 0.6.0 可执行文件（见 foundPaths）'
        : '本地没有 BSK 0.6.0 可执行文件（仅有源码快照 .ref/bsk-0.6.0-src）；下载 .ref 外网被墙，行为差分推迟到 Phase 1（计划 §7 R4）。',
    },
    note: '对照口径：每次 spawn 全新进程并计时（spawn→exit）；未清空 OS 文件缓存，属"进程冷启动"。0.4.2/0.5.0 只做趋势对照，0.6.0 仅静态事实（由 daemon-agent 的 WP0.4 产出）。',
  };
}

// ---------------------------------------------------------------------------
// Gate G0-1 判定
// ---------------------------------------------------------------------------

function judgeGate(measurements) {
  const checks = [];
  const add = (item, status, evidence) => checks.push({ item, status, evidence });

  add(
    'CLI 冷启动 --version（n≥15，p50/p95）',
    measurements.cliColdStart.status === 'ok' ? 'PASS' : measurements.cliColdStart.status === 'partial' ? 'PARTIAL' : 'FAIL',
    measurements.cliColdStart.stats
      ? `n=${measurements.cliColdStart.stats.n} p50=${measurements.cliColdStart.stats.p50}ms p95=${measurements.cliColdStart.stats.p95}ms`
      : `status=${measurements.cliColdStart.status} reason=${measurements.cliColdStart.reason || '-'}`,
  );
  add(
    'warm status --json（隔离 daemon，n=10，p50/p95）',
    measurements.cliWarmStatus.status === 'ok' ? 'PASS' : measurements.cliWarmStatus.status === 'partial' ? 'PARTIAL' : 'FAIL',
    measurements.cliWarmStatus.stats
      ? `n=${measurements.cliWarmStatus.stats.n} p50=${measurements.cliWarmStatus.stats.p50}ms p95=${measurements.cliWarmStatus.stats.p95}ms`
      : `status=${measurements.cliWarmStatus.status} reason=${measurements.cliWarmStatus.reason || '-'}`,
  );
  add(
    'daemon RSS',
    measurements.daemonRss.status === 'ok' ? 'PASS' : 'UNAVAILABLE',
    measurements.daemonRss.status === 'ok'
      ? `RSS=${measurements.daemonRss.workingSetMiB}MiB（${measurements.daemonRss.method}）`
      : `unavailable：${measurements.daemonRss.reason}`,
  );
  add(
    '包体 dist/ BridgeDeck-cli-*（只读）',
    measurements.packages.status === 'ok' ? 'PASS' : 'UNAVAILABLE',
    measurements.packages.status === 'ok'
      ? `matched=${measurements.packages.matchedCount} total=${measurements.packages.totalBytes}B`
      : `unavailable：${measurements.packages.reason}`,
  );
  const ut = measurements.unitTests;
  add(
    '单测面 node --test tests/unit/*.test.mjs',
    ut.status === 'ok' ? 'PASS' : ut.status === 'partial' ? 'PARTIAL' : 'FAIL',
    ut.counts && ut.counts.tests !== null
      ? `tests=${ut.counts.tests} pass=${ut.counts.pass} fail=${ut.counts.fail} skipped=${ut.counts.skipped} duration=${ut.counts.durationMs}ms`
      : `status=${ut.status} reason=${ut.reason || '-'}`,
  );
  add(
    'flaky（3 文件 × 3 次）',
    measurements.flaky.status === 'ok' ? 'PASS' : 'FAIL',
    `unstable=${measurements.flaky.unstableCount}/${measurements.flaky.totalUniqueTests} unique tests`,
  );
  add(
    'BSK 0.4.2/0.5.0 --version（n=10）',
    measurements.bsk.binaries.every((b) => b.status === 'ok') ? 'PASS' : measurements.bsk.binaries.some((b) => b.status === 'ok') ? 'PARTIAL' : 'UNAVAILABLE',
    measurements.bsk.binaries
      .map((b) => `${b.label}: ${b.status}${b.stats ? ` p50=${b.stats.p50}ms` : ''}`)
      .join('; '),
  );
  add(
    'BSK 0.6.0 二进制对照',
    'DEFERRED',
    measurements.bsk.bsk060.reason,
  );

  const hardFail = checks.some((c) => c.status === 'FAIL');
  const status = hardFail ? 'FAIL' : 'PASS';
  return {
    id: 'G0-1',
    condition: '基线报告可用：node tools/migration/baseline.mjs --json 能产出 reports/phase0/baseline.json + baseline.md',
    status,
    note: hardFail
      ? '硬性采集项存在 FAIL，见 checks；未达标时应停在 Phase 0 并写 Blockers。'
      : '报告已产出；UNAVAILABLE/DEFERRED 项已在"未采集项"登记原因，不构成 G0-1 失败（计划 §5：G0-1 硬项判据是报告可复现）。',
    checks,
  };
}

// ---------------------------------------------------------------------------
// 未采集项汇总
// ---------------------------------------------------------------------------

function collectUncollected(measurements) {
  const items = [];
  const push = (item, reason) => items.push({ item, reason });
  if (measurements.daemonRss.status !== 'ok') push('daemon RSS', measurements.daemonRss.reason);
  if (measurements.bsk.bsk060.status === 'unavailable') push('BSK 0.6.0 二进制行为差分', measurements.bsk.bsk060.reason);
  if (measurements.unitTests.status === 'partial') push('单测全量采集', measurements.unitTests.reason);
  if (measurements.cliWarmStatus.status !== 'ok') push('warm status', measurements.cliWarmStatus.reason || '未采集');
  if (measurements.packages.status !== 'ok') push('包体', measurements.packages.reason);
  for (const r of measurements.flaky.results) {
    if (!r.exists) push(`flaky: ${r.file}`, r.reason);
  }
  push(
    'E2E 通过数 / 内置 Node 版包体（--no-node 两种口径）',
    '不在本轮 test-agent 的 WP0.1 采集清单内（本任务只要求 CLI/daemon/包体/单测/flaky/BSK 七项）；E2E 需要扩展+浏览器环境，Phase 0 不跑。',
  );
  if (measurements.cliColdStart.status === 'ok' && !measurements.cliColdStart.versionMatchesPackageJson) {
    push('CLI --version 与 package.json 一致', `--version 输出 ${measurements.cliColdStart.stdout} 与 package.json ${APP_VERSION} 不一致`);
  }
  return items;
}

// ---------------------------------------------------------------------------
// Markdown 报告
// ---------------------------------------------------------------------------

function fmtMs(v) {
  return v === null || v === undefined ? '-' : String(v);
}

function mdTable(headers, rows) {
  const head = `| ${headers.join(' | ')} |`;
  const sep = `| ${headers.map(() => '---').join(' | ')} |`;
  const body = rows.map((r) => `| ${r.map((c) => String(c).replace(/\|/g, '\\|')).join(' | ')} |`);
  return [head, sep, ...body].join('\n');
}

function buildMarkdown(report) {
  const m = report.measurements;
  const lines = [];
  lines.push('# Phase 0 基线报告（WP0.1 / Gate G0-1）');
  lines.push('');
  lines.push(`- 生成时间：${report.generatedAt}`);
  lines.push(`- 生成脚本：\`tools/migration/baseline.mjs\`（owner: test-agent，独占写入 \`tools/migration/baseline.mjs\` 与 \`reports/phase0/**\`）`);
  lines.push(`- 上游计划：\`docs/RUST-MIGRATION-PHASE0-PLAN.md\` §4 WP0.1 / §5 G0-1`);
  lines.push(`- 仓库版本：BridgeDeck ${report.env.appVersion}；版本控制 HEAD：${report.env.git.status === 'ok' ? `\`${report.env.git.head.slice(0, 12)}\`（${report.env.git.branch}，dirty ${report.env.git.dirtyFileCount} 项）` : `unavailable（${report.env.git.reason}）`}`);
  lines.push(`- **Gate G0-1 判定：${report.gateJudgement.status}** —— ${report.gateJudgement.note}`);
  lines.push('');

  lines.push('## 1. 环境');
  lines.push('');
  lines.push(
    mdTable(
      ['项', '值'],
      [
        ['OS', `${report.env.platform} ${report.env.osRelease}（${report.env.arch}）`],
        ['Node', report.env.node],
        ['Node 可执行文件', `\`${report.env.nodeExecPath}\``],
        ['CPU', `${report.env.cpuModel} × ${report.env.cpuCount}`],
        ['总内存', `${round(report.env.totalMemBytes / (1024 * 1024 * 1024), 2)} GiB`],
        ['仓库根', `\`${report.env.repoRoot}\``],
        ['git', report.env.git.status === 'ok' ? `\`${report.env.git.exe}\` HEAD=${report.env.git.head.slice(0, 12)} branch=${report.env.git.branch}` : `unavailable：${report.env.git.reason}`],
        ['总采集耗时', `${round(report.durationMs / 1000, 1)} s`],
      ],
    ),
  );
  lines.push('');

  lines.push('## 2. 核心指标');
  lines.push('');
  const rows = [];
  if (m.cliColdStart.stats) {
    rows.push([
      'CLI 冷启动 `--version`',
      `p50 **${m.cliColdStart.stats.p50} ms** / p95 **${m.cliColdStart.stats.p95} ms**`,
      `n=${m.cliColdStart.stats.n}（min ${m.cliColdStart.stats.min} / mean ${m.cliColdStart.stats.mean} / max ${m.cliColdStart.stats.max}）`,
      m.cliColdStart.status,
    ]);
  } else {
    rows.push(['CLI 冷启动 `--version`', 'unavailable', m.cliColdStart.reason || '-', m.cliColdStart.status]);
  }
  if (m.cliWarmStatus.stats) {
    rows.push([
      'warm `status --json`',
      `p50 **${m.cliWarmStatus.stats.p50} ms** / p95 **${m.cliWarmStatus.stats.p95} ms**`,
      `n=${m.cliWarmStatus.stats.n}，成功率 ${m.cliWarmStatus.successRate}，warm-up（含拉起 daemon）${m.cliWarmStatus.warmUp.wallMs} ms`,
      m.cliWarmStatus.status,
    ]);
  } else {
    rows.push(['warm `status --json`', 'unavailable', m.cliWarmStatus.reason || '-', m.cliWarmStatus.status]);
  }
  rows.push([
    'daemon RSS',
    m.daemonRss.status === 'ok' ? `**${m.daemonRss.workingSetMiB} MiB**（private ${m.daemonRss.privateMiB} MiB）` : 'unavailable',
    m.daemonRss.status === 'ok' ? `pid ${m.daemonRss.pid}（${m.daemonRss.processName}）` : m.daemonRss.reason,
    m.daemonRss.status,
  ]);
  rows.push([
    '单测面',
    m.unitTests.counts ? `tests **${m.unitTests.counts.tests}**，pass **${m.unitTests.counts.pass}**，fail **${m.unitTests.counts.fail}**，skipped ${m.unitTests.counts.skipped}，cancelled ${m.unitTests.counts.cancelled}` : 'unavailable',
    m.unitTests.counts ? `TAP duration ${m.unitTests.counts.durationMs} ms，wall ${m.unitTests.wallMs} ms` : (m.unitTests.reason || '-'),
    m.unitTests.status,
  ]);
  rows.push([
    'flaky（3×3）',
    `不稳定用例 **${m.flaky.unstableCount} / ${m.flaky.totalUniqueTests}**`,
    `flakyRate=${m.flaky.flakyRate}`,
    m.flaky.status,
  ]);
  rows.push([
    '包体 `dist/BridgeDeck-cli-*`',
    m.packages.status === 'ok' ? `**${m.packages.matchedCount}** 个，合计 **${m.packages.totalMiB} MiB**` : 'unavailable',
    m.packages.status === 'ok' ? `版本 ${m.packages.versions.join(', ')}` : m.packages.reason,
    m.packages.status,
  ]);
  lines.push(mdTable(['指标', '值', '口径/补充', '状态'], rows));
  lines.push('');
  lines.push('> 冷启动口径：每次 `spawn` 全新进程并计时（spawn→exit），**未清空 OS 文件缓存**，因此是"进程冷启动"，不是"磁盘冷启动"；这些数字只用于本机趋势对照，不跨机比较。');
  lines.push('');

  lines.push('## 3. CLI 冷启动原始样本（`node cli/bridge.mjs --version`）');
  lines.push('');
  lines.push(`- 输出：\`${m.cliColdStart.stdout || '-'}\`；与 package.json (${report.env.appVersion}) 一致：${m.cliColdStart.versionMatchesPackageJson ? '是' : '否'}`);
  lines.push(`- 样本（ms）：\`${m.cliColdStart.samples.join(', ')}\``);
  lines.push('');

  lines.push('## 4. warm `status --json`（隔离 daemon）');
  lines.push('');
  if (m.cliWarmStatus.daemonInfo) {
    lines.push(
      mdTable(
        ['项', '值'],
        [
          ['隔离方式', `\`BB_HOME\`=OS 临时目录（每个 run 新建并删除）、\`BB_PORT\`=随机空闲端口、\`BB_NO_PROBE=1\`（不探测 52900 段，**绝不触碰用户真实 daemon**）`],
          ['daemon pid / port', `${m.cliWarmStatus.daemonInfo.pid} / ${m.cliWarmStatus.daemonInfo.port}（requested=${m.cliWarmStatus.daemonInfo.requestedPort}，match=${m.cliWarmStatus.daemonInfo.portMatchesRequested}）`],
          ['daemon version', `${m.cliWarmStatus.daemonInfo.version}（tls=${m.cliWarmStatus.daemonInfo.tls}）`],
          ['warm-up（含拉起 daemon）', `${m.cliWarmStatus.warmUp.wallMs} ms，exit=${m.cliWarmStatus.warmUp.status}`],
          ['warm 样本（ms）', `\`${m.cliWarmStatus.samples.join(', ')}\``],
          ['清理', `daemon stop：${m.cliWarmStatus.cleanup.stopAttempts.map((s) => `${s.via}=${s.status}`).join('; ')}；pid 仍存活=${m.cliWarmStatus.cleanup.daemonPidAliveAfterStop ?? 'n/a'}；临时目录已删=${m.cliWarmStatus.cleanup.tmpRootRemoved}`],
        ],
      ),
    );
  } else {
    lines.push(`- status=${m.cliWarmStatus.status}；原因：${m.cliWarmStatus.reason || '-'}`);
    if (m.cliWarmStatus.daemonLogTail && m.cliWarmStatus.daemonLogTail.length) {
      lines.push(`- 隔离 daemon 日志尾部：\n\n\`\`\`\n${m.cliWarmStatus.daemonLogTail.join('\n')}\n\`\`\``);
    }
  }
  lines.push('');

  lines.push('## 5. daemon 内存（RSS）');
  lines.push('');
  if (m.daemonRss.status === 'ok') {
    lines.push(`- 采集方式：${m.daemonRss.method}`);
    lines.push(`- pid ${m.daemonRss.pid}（${m.daemonRss.processName}）：WorkingSet **${m.daemonRss.workingSetMiB} MiB**，PrivateMemorySize ${m.daemonRss.privateMiB} MiB。`);
    lines.push(`- 采样时机：隔离 daemon 服务过 ${m.cliWarmStatus.samples.length + 1} 次 "status" 请求之后（非峰值、非 RSS 曲线）。`);
    if (m.daemonRss.commandLine) lines.push(`- 命令行：\`${m.daemonRss.commandLine}\`（可见隔离端口，未使用用户 daemon 的 52900）。`);
  } else {
    lines.push(`- **unavailable**：${m.daemonRss.reason}`);
    if (m.daemonRss.attempts) lines.push(`- 失败尝试：\`${JSON.stringify(m.daemonRss.attempts).slice(0, 800)}\``);
  }
  lines.push('');

  lines.push('## 6. 包体（`dist/` 只读统计，未构建）');
  lines.push('');
  if (m.packages.status === 'ok') {
    lines.push(
      mdTable(
        ['文件', '字节', 'MiB', 'mtime'],
        m.packages.files.map((f) => [`\`${f.name}\``, f.bytes, round(f.bytes / (1024 * 1024), 2), f.mtime]),
      ),
    );
    lines.push('');
    lines.push(`- 合计 **${m.packages.totalBytes} 字节（${m.packages.totalMiB} MiB）**，匹配 glob "${m.packages.pattern}" 共 ${m.packages.matchedCount} 个文件。`);
    lines.push(`- 注意：${m.packages.note}`);
  } else {
    lines.push(`- **unavailable**：${m.packages.reason}`);
  }
  lines.push('');

  lines.push('## 7. 单测面');
  lines.push('');
  if (m.unitTests.counts) {
    lines.push(
      mdTable(
        ['tests', 'pass', 'fail', 'skipped', 'cancelled', 'todo', 'TAP duration'],
        [[m.unitTests.counts.tests, m.unitTests.counts.pass, m.unitTests.counts.fail, m.unitTests.counts.skipped, m.unitTests.counts.cancelled, m.unitTests.counts.todo, `${m.unitTests.counts.durationMs} ms`]],
      ),
    );
    lines.push('');
    lines.push(`- 运行环境：BB_HOME 隔离到临时目录 + BB_NO_PROBE=1（单测自身也会注入，见 JSON \`envOverrides\`）。`);
    lines.push(`- 原始 TAP 日志：\`${m.unitTests.rawLog}\`（体积较大，未内联）。`);
    if (m.unitTests.failingTestCount) {
      lines.push('');
      lines.push(`### 本次失败用例（${m.unitTests.failingTestCount} 条，最多列 50 条）`);
      lines.push('');
      for (const name of m.unitTests.failingTests) lines.push(`- \`${name}\``);
    }
  } else {
    lines.push(`- status=${m.unitTests.status}；原因：${m.unitTests.reason || '-'}`);
  }
  lines.push('');

  lines.push('## 8. flaky（3 个代表性文件 × 3 次）');
  lines.push('');
  lines.push(
    mdTable(
      ['文件', '执行次数', '用例数', '不稳定用例', '每次结果'],
      m.flaky.results.map((r) => [
        `\`${r.file}\``,
        r.exists ? r.perRun.length : 0,
        r.uniqueTests,
        r.unstable.length,
        r.perRun.map((p) => `run${p.run}: exit=${p.exitCode} fail=${p.failCount}/${p.testCount}`).join('；') || r.reason || '-',
      ]),
    ),
  );
  lines.push('');
  for (const r of m.flaky.results) {
    if (r.unstable.length) {
      lines.push(`- \`${r.file}\` 不稳定用例：${r.unstable.map((u) => `\`${u.name}\`（${u.outcomes.join('→')}）`).join('，')}`);
    }
  }
  lines.push(`- 结论：不稳定用例 **${m.flaky.unstableCount}** 个 / 去重用例 ${m.flaky.totalUniqueTests} 个（flakyRate=${m.flaky.flakyRate}）。`);
  lines.push('');

  lines.push('## 9. BSK 对照（`--version` 冷启动，n=10）');
  lines.push('');
  lines.push(
    mdTable(
      ['二进制', '路径', '实测输出', 'p50', 'p95', 'n', '状态'],
      m.bsk.binaries.map((b) => [
        b.label,
        `\`${b.path}\``,
        b.output ? `\`${b.output}\`` : '-',
        b.stats ? `${b.stats.p50} ms` : '-',
        b.stats ? `${b.stats.p95} ms` : '-',
        b.stats ? b.stats.n : 0,
        b.status,
      ]),
    ),
  );
  lines.push('');
  lines.push(`- 0.6.0：${m.bsk.bsk060.reason}`);
  lines.push(`  - 已检查路径：${m.bsk.bsk060.checkedPaths.map((p) => `\`${p}\``).join('、')}；源码快照存在=${m.bsk.bsk060.sourceSnapshotAvailable}`);
  lines.push(`- ${m.bsk.note}`);
  lines.push('');

  lines.push('## 10. 未采集项及原因');
  lines.push('');
  if (report.uncollected.length) {
    lines.push(mdTable(['项', '原因'], report.uncollected.map((u) => [u.item, u.reason])));
  } else {
    lines.push('- 无。');
  }
  lines.push('');

  lines.push('## 11. Gate G0-1 判定');
  lines.push('');
  lines.push(mdTable(['检查项', '结果', '证据/说明'], report.gateJudgement.checks.map((c) => [c.item, c.status, c.evidence])));
  lines.push('');
  lines.push(`- 综合：**${report.gateJudgement.status}** —— ${report.gateJudgement.note}`);
  lines.push('');

  lines.push('## 12. 复现命令');
  lines.push('');
  lines.push('> `reports/phase0/baseline.json` 就是 `--json` 模式打印的 JSON 载荷（脚本用同一对象序列化后既写盘又打印，已实测 stdout 与文件字节一致）。PowerShell 的 `>` 重定向会把它转成 UTF-16 并可能改写中文，要保留原始字节请用 `cmd /c "node ... 1> out.json"` 或直接读 `baseline.json`。');
  lines.push('');
  lines.push('```powershell');
  lines.push('# 环境（Node 不在 PATH 时）');
  lines.push('$env:PATH = "D:/tools/node;" + $env:PATH');
  lines.push('');
  lines.push('# 全量采集（写 reports/phase0/baseline.json + baseline.md，stdout 打印 JSON；G0-1 证据命令）');
  lines.push('node tools/migration/baseline.mjs --json');
  lines.push('');
  lines.push('# 只打印 markdown 摘要');
  lines.push('node tools/migration/baseline.mjs --md');
  lines.push('');
  lines.push('# 单项/快速复跑');
  lines.push('node tools/migration/baseline.mjs --skip=tests,flaky --json');
  lines.push('node tools/migration/baseline.mjs --n-cold=15 --n-warm=10 --n-bsk=10 --flaky-runs=3');
  lines.push('');
  lines.push('# 手工等价口径（本脚本内部用的就是这些命令）');
  lines.push('node cli/bridge.mjs --version');
  lines.push('# 隔离 daemon（绝不使用真实 BB_HOME）：');
  lines.push('$tmp = Join-Path $env:TEMP ("bb-manual-" + [guid]::NewGuid().ToString("N").Substring(0,8))');
  lines.push('$probeHome = Join-Path $tmp "home"; New-Item -ItemType Directory -Force $probeHome | Out-Null');
  lines.push('$env:BB_HOME=$probeHome; $env:BB_PORT="53917"; $env:BB_NO_PROBE="1"');
  lines.push('node cli/bridge.mjs status --json --port 53917   # 首次：拉起隔离 daemon');
  lines.push('node cli/bridge.mjs status --json                  # 之后：warm');
  lines.push('node cli/bridge.mjs daemon stop --json; Remove-Item -Recurse -Force $tmp');
  lines.push('Remove-Item Env:BB_HOME, Env:BB_PORT, Env:BB_NO_PROBE');
  lines.push('');
  lines.push('node --test --test-reporter=tap --test-timeout=120000 "tests/unit/*.test.mjs"');
  lines.push('& ".ref/cli/bsk.exe" --version        # bsk 0.4.2');
  lines.push('& "ref/bsk-0.5.0-bin/bsk.exe" --version  # bsk 0.5.0');
  lines.push('```');
  lines.push('');
  lines.push('## 13. 结论与限制');
  lines.push('');
  lines.push(`- BridgeDeck ${report.env.appVersion} 的基线已可复现：冷启动 p50 ${m.cliColdStart.stats ? m.cliColdStart.stats.p50 + ' ms' : 'unavailable'}、warm p50 ${m.cliWarmStatus.stats ? m.cliWarmStatus.stats.p50 + ' ms' : 'unavailable'}、daemon RSS ${m.daemonRss.status === 'ok' ? m.daemonRss.workingSetMiB + ' MiB' : 'unavailable'}。`);
  lines.push(`- 单测失败数 ${m.unitTests.counts ? m.unitTests.counts.fail : 'n/a'} 属**已知基线事实**，不是本次采集引入；Phase 1 的 Rust 实现以同一口径对比。`);
  lines.push('- 数字仅在当前机器、当前 Node、当前负载下可比；本报告取一轮完整采集，p95 对单次抖动敏感（每轮样本已原样列出），需要分布时请多次执行本脚本并对比 `counts`/`stats`。');
  lines.push('- BSK 0.6.0 只有源码快照，行为差分（cold/warm/RPC p50）推迟到 Phase 1；本轮只用 0.4.2/0.5.0 做趋势对照。');
  lines.push('');
  return lines.join('\n');
}

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

function parseArgs(argv) {
  const opts = {
    nCold: DEFAULTS.nCold,
    nWarm: DEFAULTS.nWarm,
    nBsk: DEFAULTS.nBsk,
    flakyRuns: DEFAULTS.flakyRuns,
    budgetMs: DEFAULTS.budgetMs,
    suiteTimeoutMs: DEFAULTS.suiteTimeoutMs,
    perTestTimeoutMs: DEFAULTS.perTestTimeoutMs,
    flakyFiles: [...DEFAULTS.flakyFiles],
    skip: new Set(),
    outDir: DEFAULTS.outDir,
    write: DEFAULTS.write,
    print: DEFAULTS.print,
    mdFrom: null,
  };
  for (const raw of argv) {
    const arg = String(raw);
    if (arg === '--json') opts.print = 'json';
    else if (arg === '--md') opts.print = 'md';
    else if (arg === '--no-write') opts.write = false;
    else if (arg === '--help' || arg === '-h') opts.help = true;
    else if (arg.startsWith('--n-cold=')) opts.nCold = Number(arg.slice('--n-cold='.length));
    else if (arg.startsWith('--n-warm=')) opts.nWarm = Number(arg.slice('--n-warm='.length));
    else if (arg.startsWith('--n-bsk=')) opts.nBsk = Number(arg.slice('--n-bsk='.length));
    else if (arg.startsWith('--flaky-runs=')) opts.flakyRuns = Number(arg.slice('--flaky-runs='.length));
    else if (arg.startsWith('--budget-ms=')) opts.budgetMs = Number(arg.slice('--budget-ms='.length));
    else if (arg.startsWith('--suite-timeout-ms=')) opts.suiteTimeoutMs = Number(arg.slice('--suite-timeout-ms='.length));
    else if (arg.startsWith('--per-test-timeout-ms=')) opts.perTestTimeoutMs = Number(arg.slice('--per-test-timeout-ms='.length));
    else if (arg.startsWith('--flaky-files=')) opts.flakyFiles = arg.slice('--flaky-files='.length).split(',').map((s) => s.trim()).filter(Boolean);
    else if (arg.startsWith('--skip=')) opts.skip = new Set(arg.slice('--skip='.length).split(',').map((s) => s.trim()).filter(Boolean));
    else if (arg.startsWith('--out=')) opts.outDir = path.resolve(REPO_ROOT, arg.slice('--out='.length));
    else if (arg.startsWith('--md-from=')) opts.mdFrom = arg.slice('--md-from='.length);
    else {
      process.stderr.write(`[baseline] 未知参数：${arg}（--help 查看用法）\n`);
      process.exitCode = 2;
    }
  }
  for (const key of ['nCold', 'nWarm', 'nBsk', 'flakyRuns', 'budgetMs', 'suiteTimeoutMs', 'perTestTimeoutMs']) {
    if (!Number.isFinite(opts[key]) || opts[key] <= 0) {
      process.stderr.write(`[baseline] 参数 ${key} 必须为正数（收到 ${opts[key]}）\n`);
      process.exitCode = 2;
    }
  }
  return opts;
}

function usage() {
  return [
    '用法：node tools/migration/baseline.mjs [--json|--md] [--no-write] [--skip=...] [选项]',
    '',
    '  输出：',
    '    --json                  stdout 打印完整 JSON（并写 reports/phase0/baseline.json + baseline.md）',
    '    --md                    仅打印 markdown 摘要（默认行为）',
    '    --no-write              不写文件',
    '    --out=<dir>             自定义报告目录（默认 reports/phase0）',
    '    --md-from=<json>        不采集，直接用既有 baseline.json 重建 baseline.md（改文案/排版时用）',
    '',
    '  采集参数：',
    '    --n-cold=15             CLI --version 冷启动次数',
    '    --n-warm=10             warm status --json 次数',
    '    --n-bsk=10              BSK 二进制 --version 次数',
    '    --flaky-runs=3          flaky 重复次数',
    '    --flaky-files=a,b,c     flaky 文件列表',
    '    --skip=tests,flaky     跳过某些采集项（cold,warm,rss,packages,tests,flaky,bsk）',
    '    --budget-ms=540000     总时间预算（默认 9 分钟）',
    '    --suite-timeout-ms=300000  单测整轮超时',
    '    --per-test-timeout-ms=120000  单测单用例超时',
    '',
    '退出码：0=报告已产出；1=硬性采集项 error；2=参数错误。',
  ].join('\n');
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------

const opts = parseArgs(process.argv.slice(2));
if (opts.help) {
  process.stdout.write(`${usage()}\n`);
  process.exit(0);
}
if (process.exitCode === 2) {
  process.stderr.write(`${usage()}\n`);
  process.exit(2);
}
if (opts.outDir !== REPORT_DIR) {
  // 允许自定义目录，但默认路径写死在 Phase 0 报告约定里
  process.stderr.write(`[baseline] 注意：--out 改变了报告目录（${opts.outDir}）\n`);
}
const outDir = opts.outDir;
const jsonPath = path.join(outDir, 'baseline.json');
const mdPath = path.join(outDir, 'baseline.md');

// --md-from：不采集，直接从既有 JSON 重建 markdown（保持报告文案可编辑、可复现）
if (opts.mdFrom) {
  const fromPath = path.resolve(REPO_ROOT, opts.mdFrom);
  let existing;
  try {
    existing = JSON.parse(fs.readFileSync(fromPath, 'utf8'));
  } catch (err) {
    process.stderr.write(`[baseline] 无法读取 --md-from 指定的报告：${fromPath}（${err && err.message ? err.message : String(err)}）\n`);
    process.exit(1);
  }
  const md = buildMarkdown(existing);
  if (opts.write) {
    fs.mkdirSync(outDir, { recursive: true });
    fs.writeFileSync(mdPath, md, 'utf8');
    process.stderr.write(`[baseline] 已用 ${path.relative(REPO_ROOT, fromPath)} 重建 ${path.relative(REPO_ROOT, mdPath)}\n`);
  }
  if (opts.print === 'json') process.stdout.write(`${JSON.stringify(existing, null, 2)}\n`);
  else process.stdout.write(`${md}\n`);
  process.exit(0);
}

const GLOBAL_DEADLINE = Date.now() + opts.budgetMs;
function remainingMs() {
  return GLOBAL_DEADLINE - Date.now();
}

const startedAt = nowIso();
const t0 = Date.now();

process.stderr.write(`[baseline] Phase 0 / WP0.1 基线采集开始（node ${process.version}，repo=${REPO_ROOT}）\n`);

const envInfo = collectEnv();
process.stderr.write(
  `[baseline] env: platform=${envInfo.platform}/${envInfo.arch} node=${envInfo.node} cpus=${envInfo.cpuCount} version=${envInfo.appVersion} git=${envInfo.git.status}\n`,
);

const measurements = {
  cliColdStart: { status: 'unavailable', reason: '未采集（--skip=cold）' },
  cliWarmStatus: { status: 'unavailable', reason: '未采集（--skip=warm）', stats: null, samples: [], rss: { status: 'unavailable', reason: 'warm 未采集' } },
  daemonRss: { status: 'unavailable', reason: 'warm 未采集，无法取到隔离 daemon pid' },
  packages: { status: 'unavailable', reason: '未采集（--skip=packages）' },
  unitTests: { status: 'unavailable', reason: '未采集（--skip=tests）', counts: null },
  flaky: { status: 'unavailable', reason: '未采集（--skip=flaky）', results: [], unstableCount: 0, totalUniqueTests: 0, flakyRate: 0 },
  bsk: { status: 'unavailable', reason: '未采集（--skip=bsk）', binaries: [], bsk060: { status: 'unavailable', reason: '未采集', checkedPaths: [], foundPaths: [], sourceSnapshotAvailable: false } },
};

try {
  if (!opts.skip.has('cold')) {
    measurements.cliColdStart = collectCliCold(opts.nCold);
  }
  if (!opts.skip.has('warm')) {
    const warm = await collectWarm(opts.nWarm);
    measurements.cliWarmStatus = warm;
    measurements.daemonRss = warm.rss;
  }
  if (!opts.skip.has('packages')) {
    measurements.packages = collectPackages();
  }
  if (!opts.skip.has('bsk')) {
    measurements.bsk = collectBsk(opts.nBsk);
  }

  const needTestsBudget = 120_000;
  if (!opts.skip.has('tests')) {
    if (remainingMs() < needTestsBudget) {
      measurements.unitTests = {
        status: 'unavailable',
        reason: `总时间预算剩余 ${Math.max(0, Math.round(remainingMs() / 1000))}s < ${needTestsBudget / 1000}s，跳过单测采集（如实登记为未采集）`,
        counts: null,
      };
    } else {
      measurements.unitTests = collectUnitTests({
        suiteTimeoutMs: Math.min(opts.suiteTimeoutMs, Math.max(30_000, remainingMs() - 30_000)),
        perTestTimeoutMs: opts.perTestTimeoutMs,
      });
    }
  }
  if (!opts.skip.has('flaky')) {
    if (remainingMs() < 20_000) {
      measurements.flaky = { status: 'unavailable', reason: '总时间预算不足 20s，跳过 flaky 采集', results: [], unstableCount: 0, totalUniqueTests: 0, flakyRate: 0 };
    } else {
      measurements.flaky = collectFlaky({ files: opts.flakyFiles, runs: opts.flakyRuns });
    }
  }
} catch (err) {
  process.stderr.write(`[baseline] 采集流程异常：${err && err.stack ? err.stack : String(err)}\n`);
  process.exitCode = 1;
}

const durationMs = Date.now() - t0;
const gateJudgement = judgeGate(measurements);
const report = {
  schema: 'bridge.baseline/1',
  gate: 'G0-1',
  wp: 'WP0.1',
  owner: 'test-agent',
  plan: 'docs/RUST-MIGRATION-PHASE0-PLAN.md',
  generatedAt: startedAt,
  generatedBy: 'tools/migration/baseline.mjs',
  durationMs,
  env: envInfo,
  options: {
    nCold: opts.nCold,
    nWarm: opts.nWarm,
    nBsk: opts.nBsk,
    flakyRuns: opts.flakyRuns,
    flakyFiles: opts.flakyFiles,
    budgetMs: opts.budgetMs,
    suiteTimeoutMs: opts.suiteTimeoutMs,
    perTestTimeoutMs: opts.perTestTimeoutMs,
    skip: [...opts.skip],
  },
  measurements,
  uncollected: [],
  gateJudgement,
};
report.uncollected = collectUncollected(measurements);

const markdown = buildMarkdown(report);

if (opts.write) {
  try {
    fs.mkdirSync(outDir, { recursive: true });
    fs.writeFileSync(jsonPath, `${JSON.stringify(report, null, 2)}\n`, 'utf8');
    fs.writeFileSync(mdPath, markdown, 'utf8');
    process.stderr.write(`[baseline] 已写入 ${path.relative(REPO_ROOT, jsonPath)} 与 ${path.relative(REPO_ROOT, mdPath)}\n`);
  } catch (err) {
    process.stderr.write(`[baseline] 写报告失败：${err && err.message ? err.message : String(err)}\n`);
    process.exitCode = 1;
  }
}

if (opts.print === 'json') process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
else if (opts.print === 'md') process.stdout.write(`${markdown}\n`);

// 硬性采集项 error 时 exit 1；unavailable（有原因登记）不算失败
const hardErrors = [
  measurements.cliColdStart.status === 'error' ? 'cliColdStart' : null,
  measurements.cliWarmStatus.status === 'error' ? 'cliWarmStatus' : null,
  measurements.unitTests.status === 'error' ? 'unitTests' : null,
].filter(Boolean);
if (hardErrors.length) {
  process.stderr.write(`[baseline] 硬性采集项 error：${hardErrors.join(', ')}（G0-1 不通过）\n`);
  process.exitCode = 1;
}
process.stderr.write(`[baseline] 完成：${round(durationMs / 1000, 1)}s，G0-1=${gateJudgement.status}\n`);
