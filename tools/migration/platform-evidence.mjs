// tools/migration/platform-evidence.mjs —— D9 跨平台证据（每个 OS 一份 reports/surpass/platform-<os>.json）。
//
// 产出内容（同一脚本在三个平台各跑一次）：
//   - 平台事实：os / arch / node / rustc / cargo；
//   - 构建：cargo build --release -p bb 是否成功 + 产物 sha256 + 体积 + `bb --version` 冒烟；
//   - 测试：cargo test --workspace 是否通过（CI 三个 runner 各自独立跑）；
//   - 附加（本机有产物时）：冷启动比、发布包、浏览器扩展 E2E 的通过数。
//
// 用法：
//   node tools/migration/platform-evidence.mjs              # 本机：构建+测试+附加证据
//   node tools/migration/platform-evidence.mjs --ci        # CI runner：构建+测试（不要求本机浏览器）
//
// 退出码：0 = 该平台证据成立；1 = 不成立（缺构建/测试失败）。
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const CI = process.argv.includes('--ci');
const OUT_DIR = path.join(ROOT, 'reports', 'surpass');

const OS_NAME = process.platform === 'win32' ? 'windows' : process.platform === 'darwin' ? 'macos' : 'linux';

function toolchainEnv() {
  const cargoHome = path.join(ROOT, '.toolchains', 'cargo');
  const rustupHome = path.join(ROOT, '.toolchains', 'rustup');
  const toolchainBin = path.join(rustupHome, 'toolchains', 'stable-x86_64-pc-windows-gnu', 'lib', 'rustlib', 'x86_64-pc-windows-gnu', 'bin');
  const mingwBin = path.join(ROOT, '.toolchains', 'mingw', 'mingw64', 'bin');
  const parts = [path.join(cargoHome, 'bin'), toolchainBin, mingwBin, process.env.PATH || ''];
  return { ...process.env, CARGO_HOME: cargoHome, RUSTUP_HOME: rustupHome, PATH: parts.join(path.delimiter) };
}

const env = toolchainEnv();

// 本机 Windows 用仓库内的 cargo 包装脚本（.toolchains + subst + TMP 修正）；CI runner 没有它就直接用 cargo。
const WRAPPER = path.join(ROOT, '.tmp', 'bb-cargo.ps1');
const USE_WRAPPER = process.platform === 'win32' && !CI && fs.existsSync(WRAPPER);
function cargo(args) {
  if (!USE_WRAPPER) return run('cargo', args);
  return run('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', WRAPPER, ...args]);
}

function run(cmd, args, { timeout = 30 * 60 * 1000 } = {}) {
  const result = spawnSync(cmd, args, { cwd: ROOT, env, encoding: 'utf8', windowsHide: true, timeout });
  return {
    code: result.status,
    stdout: (result.stdout || '').trim(),
    stderr: (result.stderr || '').trim(),
  };
}

function version(cmd) {
  const result = run(cmd, ['--version'], { timeout: 30_000 });
  return result.code === 0 ? result.stdout.split(/\r?\n/)[0] : null;
}

function sha256(file) {
  const result = spawnSync(process.execPath, ['-e', `
const crypto=require('node:crypto');const fs=require('node:fs');
const h=crypto.createHash('sha256');h.update(fs.readFileSync(process.argv[1]));console.log(h.digest('hex'));
`, file], { encoding: 'utf8', windowsHide: true });
  return result.status === 0 ? result.stdout.trim() : null;
}

function readJson(rel) {
  const file = path.join(ROOT, rel);
  if (!fs.existsSync(file)) return null;
  try { return JSON.parse(fs.readFileSync(file, 'utf8')); } catch { return null; }
}

const report = {
  schema: 'bridge.platform-evidence/1',
  platform: OS_NAME,
  os: process.platform,
  arch: process.arch,
  ci: CI,
  capturedAt: new Date().toISOString(),
  node: process.version,
  rustc: version('rustc'),
  cargo: version('cargo'),
  build: null,
  tests: null,
  extras: {},
  ok: false,
};

// 1) 构建
const bin = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb.exe' : 'bb');
const build = cargo(['build', '--release', '-p', 'bb', '--locked']);
report.build = {
  ok: build.code === 0,
  exitCode: build.code,
  bytes: fs.existsSync(bin) ? fs.statSync(bin).size : 0,
  sha256: fs.existsSync(bin) ? sha256(bin) : null,
  version: null,
};
if (!report.build.ok) report.build.output = `${build.stdout}\n${build.stderr}`.slice(-2000);
else {
  const smoke = spawnSync(bin, ['--version'], { cwd: ROOT, env, encoding: 'utf8', windowsHide: true, timeout: 30_000 });
  report.build.version = smoke.status === 0 ? (smoke.stdout || '').trim().split(/\r?\n/)[0] : null;
  report.build.smokeOk = smoke.status === 0 && Boolean(report.build.version);
}

// 2) 测试（CI 与本机都跑；这是跨平台能力的最硬证据）
const tests = cargo(['test', '--workspace', '--locked']);
const passed = /(\d+) passed/.exec(`${tests.stdout}\n${tests.stderr}`);
report.tests = {
  ok: tests.code === 0,
  exitCode: tests.code,
  passed: passed ? Number(passed[1]) : null,
};
if (!report.tests.ok) report.tests.output = `${tests.stdout}\n${tests.stderr}`.slice(-4000);

// 3) 附加证据（本机产物存在时；CI 上通常没有）
if (!CI) {
  const spike = readJson('reports/surpass/single-exe-spike.json');
  if (spike && spike.verdict) {
    report.extras.coldStart = { finalGate: spike.verdict.finalGate === true, ratio: spike.verdict.ratioVsBsk ?? null };
  }
  const pkg = readJson('reports/surpass/release-package.json');
  if (pkg && pkg.verdict) report.extras.package = { pass: pkg.verdict.pass === true, bytes: pkg.verdict.bytes ?? null };
  const ext = readJson('reports/phase3/real-extension-e2e.json');
  if (ext) report.extras.browserE2e = { verdict: ext.verdict, passed: ext.passed, total: ext.total };
  const gate = readJson('reports/final-verification.json');
  if (gate) report.extras.finalVerification = { ok: gate.verdict === 'PASS', passed: gate.passed, total: gate.total };
}

report.ok = Boolean(
  report.build.ok &&
    report.build.smokeOk &&
    report.tests.ok &&
    (!report.extras.coldStart || report.extras.coldStart.finalGate) &&
    (!report.extras.package || report.extras.package.pass) &&
    (!report.extras.browserE2e || report.extras.browserE2e.verdict === 'PASS') &&
    (!report.extras.finalVerification || report.extras.finalVerification.ok),
);

fs.mkdirSync(OUT_DIR, { recursive: true });
const out = path.join(OUT_DIR, `platform-${OS_NAME}.json`);
fs.writeFileSync(out, `${JSON.stringify(report, null, 2)}\n`, 'utf8');
console.log(
  `platform=${OS_NAME} build=${report.build.ok ? 'PASS' : 'FAIL'} tests=${report.tests.ok ? 'PASS' : 'FAIL'} ` +
    `(${report.tests.passed ?? '?'} passed) smoke=${report.build.smokeOk ? 'PASS' : 'FAIL'} ok=${report.ok} → ${path.relative(ROOT, out)}`,
);
process.exit(report.ok ? 0 : 1);
