// rust/tools/gen-ui-doctor-cases.mjs —— UI/doctor 相关的 daemon/CLI 差分用例。
//
// 在隔离目录起 Node daemon + mock 扩展，抓 `browsers` / `status` / `doctor` 的
// 关键字段；再用同一 mock 扩展起 Rust daemon（bridge.exe，CLI 自动拉起），
// 重放同样的调用并逐项比较。覆盖：
//   - `browsers[].localAuth`（未配对连接应为 unpaired）；
//   - `status.compatibility.browsers[].features.*.obligations` 与 daemon 特性矩阵；
//   - `doctor` 的 token / browsers / extension-ui / version-skew / pairing 行与退出码。
//
// 运行：
//   node rust/tools/gen-ui-doctor-cases.mjs
//   node rust/tools/gen-ui-doctor-cases.mjs --bin X:\.tmp\e2e-bin-uidoctor\bridge.exe
//   node rust/tools/gen-ui-doctor-cases.mjs --json
//
// 约束：只写仓库内 `.tmp/ui-doctor-cases*`；不读用户目录、不占用 52900..52909；
// 结束时停掉 daemon/mock 并清理临时 home（--keep 可保留）。
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO = path.resolve(HERE, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(REPO, 'cli', 'bridge.mjs');
const NODE_DAEMON = path.join(REPO, 'daemon', 'server.mjs');
const MOCK = path.join(REPO, 'tests', 'cli', 'mock-extension.mjs');
const WORK = path.join(REPO, '.tmp', 'ui-doctor-cases');

const argv = process.argv.slice(2);
const flagValue = (name) => {
  const index = argv.indexOf(name);
  return index >= 0 && argv[index + 1] && !argv[index + 1].startsWith('--') ? argv[index + 1] : null;
};
const flag = (name) => argv.includes(name);
const OUT = path.resolve(REPO, flagValue('--out') || '.tmp/ui-doctor-cases.json');
const KEEP = flag('--keep');
const JSON_OUT = flag('--json');
const DEFAULT_BIN = [path.join(REPO, 'rust', 'app', 'target', 'release', 'bridge.exe'), path.join(REPO, 'rust', 'target', 'release', 'bridge.exe')]
  .find((candidate) => fs.existsSync(candidate));
const BIN = flagValue('--bin') ? path.resolve(flagValue('--bin')) : DEFAULT_BIN;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => (port >= 52900 && port <= 52909 ? resolve(freePort()) : resolve(port)));
    });
  });
}

function run(command, args, { env = {}, cwd = REPO, timeoutMs = 30000 } = {}) {
  return new Promise((resolve) => {
    const child = spawn(command, args, {
      cwd,
      env: { ...process.env, ...env },
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    child.stdout.setEncoding('utf8');
    child.stderr.setEncoding('utf8');
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    const timer = setTimeout(() => {
      timedOut = true;
      try { child.kill(); } catch { /* ignore */ }
    }, timeoutMs);
    const settle = (code) => {
      clearTimeout(timer);
      resolve({ code, stdout: stdout.trim(), stderr: stderr.trim(), timedOut });
    };
    child.on('error', (error) => { stderr += String((error && error.message) || error); settle(null); });
    child.on('close', (code) => settle(code));
  });
}

async function cliJson(command, args, env, timeoutMs = 30000) {
  const r = await run(command, args, { env, timeoutMs });
  let json = null;
  const line = r.stdout.split(/\r?\n/).filter((item) => item.trim().startsWith('{')).pop();
  if (line) {
    try { json = JSON.parse(line); } catch { /* 留给调用方报告原文 */ }
  }
  return { ...r, json };
}

async function waitFor(fn, label, timeoutMs = 30000, intervalMs = 300) {
  const deadline = Date.now() + timeoutMs;
  let last = null;
  while (Date.now() < deadline) {
    try {
      const value = await fn();
      if (value) return value;
      last = value;
    } catch (error) {
      last = String((error && error.message) || error);
    }
    await sleep(intervalMs);
  }
  throw new Error('等待 ' + label + ' 超时（最后一次：' + JSON.stringify(last) + '）');
}

function stopProcess(child) {
  if (!child || child.exitCode != null || child.killed) return;
  try { child.kill(); } catch { /* ignore */ }
}

function clearEnv() {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith('BB_')) delete env[key];
  }
  return env;
}

function workEnv(home, port, extra = {}) {
  return {
    ...clearEnv(),
    BB_HOME: home,
    BB_PORT: String(port),
    BB_NO_PROBE: '1',
    BB_SESSION_IDLE: '3600000',
    BB_E2E_SYNC_DOCS: '0',
    TMP: path.join(REPO, '.tmp'),
    TEMP: path.join(REPO, '.tmp'),
    ...extra,
  };
}

function pickDoctorRows(stdout) {
  const rows = {};
  for (const line of String(stdout || '').split(/\r?\n/)) {
    const match = /^\[(ok|warn|fail)\]\s+(\S+)\s+(.*)$/.exec(line.trim());
    if (!match) continue;
    const name = match[2];
    if (!['token', 'browsers', 'extension-ui', 'version-skew', 'pairing'].includes(name)) continue;
    rows[name] = { status: match[1], detail: match[3] };
  }
  return rows;
}

function capture(label, browsersBody, statusBody, doctor) {
  const browsers = (browsersBody && browsersBody.result && browsersBody.result.browsers) || [];
  const compat = (statusBody && statusBody.result && statusBody.result.compatibility) || {};
  const features = (compat.daemon && compat.daemon.features) || {};
  const compatibilityBrowsers = Array.isArray(compat.browsers) ? compat.browsers : [];
  return {
    label,
    browsers: {
      count: browsers.length,
      localAuth: browsers.map((item) => item.localAuth),
      protocol: browsers.map((item) => item.protocol),
      extVersion: browsers.map((item) => item.extVersion),
    },
    status: {
      daemonFeatureCount: Object.keys(features).length,
      videoObligations: features.video && features.video.obligations && features.video.obligations.counts,
      videoSupport: features.video && features.video.support,
      browserCount: compatibilityBrowsers.length,
      browserRows: compatibilityBrowsers.map((item) => ({
        protocol: item.protocol,
        harObligations: item.features && item.features.har && item.features.har.obligations && item.features.har.obligations.counts,
        videoObligations: item.features && item.features.video && item.features.video.obligations && item.features.video.obligations.counts,
        supportMonotone: item.features && item.features.video && item.features.video.support && item.features.video.support.monotone,
      })),
    },
    doctor: {
      exitCode: doctor.code,
      rows: pickDoctorRows(doctor.stdout),
    },
  };
}

async function startMock(port) {
  const child = spawn(NODE, [MOCK, '--port', String(port)], {
    cwd: REPO,
    env: { ...clearEnv(), BB_PORT: String(port), TMP: path.join(REPO, '.tmp'), TEMP: path.join(REPO, '.tmp') },
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout.on('data', () => {});
  child.stderr.on('data', () => {});
  return child;
}

function waitConnected(cli, env, count = 1) {
  return waitFor(async () => {
    const r = await cliJson(cli.command, [...cli.prefix, 'browsers', '--json'], env, 10000);
    const rows = r.json && r.json.ok && r.json.result && r.json.result.browsers;
    return Array.isArray(rows) && rows.length >= count ? rows : null;
  }, 'mock 扩展连接');
}

async function runNodeSide(home, port) {
  fs.rmSync(home, { recursive: true, force: true });
  fs.mkdirSync(home, { recursive: true });
  const env = workEnv(home, port);
  const daemon = spawn(NODE, [NODE_DAEMON, '--foreground', '--port', String(port)], {
    cwd: REPO,
    env,
    windowsHide: true,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  daemon.stdout.on('data', () => {});
  daemon.stderr.on('data', () => {});
  const cli = { command: NODE, prefix: [NODE_CLI] };
  let mock = null;
  try {
    await waitFor(async () => {
      const r = await cliJson(cli.command, [...cli.prefix, 'status', '--json'], env, 8000);
      return Boolean(r.json && r.json.ok && r.json.result && r.json.result.port === port);
    }, 'Node daemon 就绪');
    mock = await startMock(port);
    await waitConnected(cli, env, 1);
    const browsers = await cliJson(cli.command, [...cli.prefix, 'browsers', '--json'], env);
    const status = await cliJson(cli.command, [...cli.prefix, 'status', '--json'], env);
    const doctor = await run(cli.command, [...cli.prefix, 'doctor'], { env, timeoutMs: 30000 });
    return capture('node', browsers.json, status.json, doctor);
  } finally {
    try { await cliJson(cli.command, [...cli.prefix, 'daemon', 'stop'], env, 10000); } catch { /* ignore */ }
    stopProcess(mock);
    stopProcess(daemon);
    await sleep(400);
  }
}

async function runRustSide(home, port) {
  if (!BIN || !fs.existsSync(BIN)) throw new Error('找不到 Rust bridge 二进制（先构建 rust/app，或传 --bin）');
  fs.rmSync(home, { recursive: true, force: true });
  fs.mkdirSync(home, { recursive: true });
  const env = workEnv(home, port);
  const cli = { command: BIN, prefix: [] };
  let mock = null;
  try {
    // 与 E2E 相同：首个 CLI 调用自动拉起 daemon。
    const started = await cliJson(cli.command, ['status', '--json'], env, 30000);
    if (!started.json || !started.json.ok || !started.json.result) {
      throw new Error('Rust daemon 启动失败：' + JSON.stringify({ code: started.code, stdout: started.stdout.slice(0, 300), stderr: started.stderr.slice(0, 300) }));
    }
    mock = await startMock(port);
    await waitConnected(cli, env, 1);
    const browsers = await cliJson(cli.command, ['browsers', '--json'], env);
    const status = await cliJson(cli.command, ['status', '--json'], env);
    const doctor = await run(cli.command, ['doctor'], { env, timeoutMs: 30000 });
    return capture('rust', browsers.json, status.json, doctor);
  } finally {
    try { await cliJson(cli.command, ['daemon', 'stop'], env, 10000); } catch { /* ignore */ }
    stopProcess(mock);
    await sleep(400);
  }
}

const canonical = (value) => {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = canonical(value[key]);
    return out;
  }
  return value;
};

function compare(node, rust) {
  const cases = [];
  const add = (id, expected, actual) => {
    const pass = JSON.stringify(canonical(expected)) === JSON.stringify(canonical(actual));
    cases.push({ id, pass, expected, actual });
  };
  add('browsers.localAuth', node.browsers.localAuth, rust.browsers.localAuth);
  add('browsers.protocol', node.browsers.protocol, rust.browsers.protocol);
  add('browsers.extVersion', node.browsers.extVersion, rust.browsers.extVersion);
  add('browsers.count', node.browsers.count, rust.browsers.count);
  add('status.daemonFeatureCount', node.status.daemonFeatureCount, rust.status.daemonFeatureCount);
  add('status.videoObligations', node.status.videoObligations, rust.status.videoObligations);
  add('status.videoSupport', node.status.videoSupport, rust.status.videoSupport);
  add('status.browserRows', node.status.browserRows, rust.status.browserRows);
  add('doctor.exitCode', node.doctor.exitCode, rust.doctor.exitCode);
  for (const name of ['token', 'browsers', 'extension-ui', 'version-skew', 'pairing']) {
    add('doctor.' + name, node.doctor.rows[name], rust.doctor.rows[name]);
  }
  return cases;
}

function printReport(cases, node, rust) {
  console.log('UI/doctor 差分用例（Node vs Rust）');
  console.log('  node home  ' + node.label);
  console.log('  rust bin   ' + BIN);
  let passed = 0;
  for (const item of cases) {
    if (item.pass) passed += 1;
    console.log('  ' + (item.pass ? 'PASS' : 'FAIL') + '  ' + item.id);
    if (!item.pass) {
      console.log('    expected: ' + JSON.stringify(item.expected));
      console.log('    actual  : ' + JSON.stringify(item.actual));
    }
  }
  console.log('结果：' + passed + '/' + cases.length + ' 通过');
}

async function main() {
  if (!fs.existsSync(MOCK)) throw new Error('缺少 mock 扩展：' + MOCK);
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.rmSync(WORK, { recursive: true, force: true });
  fs.mkdirSync(WORK, { recursive: true });
  const nodePort = await freePort();
  let rustPort = await freePort();
  while (rustPort === nodePort) rustPort = await freePort();
  const nodeHome = path.join(WORK, 'node-home');
  const rustHome = path.join(WORK, 'rust-home');
  console.log('ui-doctor-cases: node port=' + nodePort + ', rust port=' + rustPort);
  const node = await runNodeSide(nodeHome, nodePort);
  const rust = await runRustSide(rustHome, rustPort);
  const cases = compare(node, rust);
  const report = {
    schema: 'bridge.ui-doctor-cases/1',
    generatedAt: new Date().toISOString(),
    node: { port: nodePort, ...node },
    rust: { port: rustPort, binary: BIN, ...rust },
    cases,
    summary: { total: cases.length, passed: cases.filter((item) => item.pass).length },
  };
  fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');
  if (!KEEP) {
    fs.rmSync(WORK, { recursive: true, force: true });
  }
  if (JSON_OUT) console.log(JSON.stringify(report.summary));
  else printReport(cases, node, rust);
  console.log('报告：' + OUT);
  return report.summary.passed === report.summary.total ? 0 : 1;
}

main()
  .then((code) => process.exit(code))
  .catch((error) => {
    console.error('ui-doctor-cases 失败：' + ((error && error.stack) || error));
    process.exit(1);
  });
