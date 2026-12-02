// tools/migration/security-audit.mjs —— D6 安全门禁的 deny/audit 证据（本地可复现）。
//
// 为什么单独成脚本：
//   - 本机没有 Rust 工具链的 cargo-deny/cargo-audit 子命令（离线环境），但用户提供了独立二进制；
//   - cargo-deny 的 advisories 检查要联网 git clone RustSec DB（本机无 git），而 cargo-audit 支持
//     `--db <本地目录> --no-fetch`，所以分工是：
//       deny  → bans / licenses / sources（依赖图/许可/来源）
//       audit → advisories（已知漏洞/已撤回版本，用本地 RustSec DB）
//   两边都通过才算 D6 的 deny/audit 证据成立；缺任何一边都如实写 SKIP 原因，不假装通过。
//
// 用法：
//   node tools/migration/security-audit.mjs
//   CARGO_DENY_BIN=... CARGO_AUDIT_BIN=... RUSTSEC_DB=... node tools/migration/security-audit.mjs
//
// 依赖（缺则 SKIP）：cargo-deny.exe、cargo-audit.exe、RustSec advisory-db 目录、cargo（cargo-deny 需要
// `cargo metadata`；脚本会把仓库内 .toolchains 拼到 PATH）。
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const OUT = path.join(ROOT, 'reports', 'surpass', 'ci-security.json');
const TOOLS = path.join(ROOT, '.tmp', 'tools');

function firstExisting(candidates) {
  for (const item of candidates) {
    if (item && fs.existsSync(item)) return item;
  }
  return null;
}

function findIn(dir, fileName) {
  if (!fs.existsSync(dir)) return null;
  const stack = [dir];
  while (stack.length) {
    const current = stack.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) stack.push(full);
      else if (entry.name.toLowerCase() === fileName.toLowerCase()) return full;
    }
  }
  return null;
}

const denyBin = firstExisting([process.env.CARGO_DENY_BIN]) || findIn(TOOLS, 'cargo-deny.exe');
const auditBin = firstExisting([process.env.CARGO_AUDIT_BIN]) || findIn(TOOLS, 'cargo-audit.exe');

function findAdvisoryDb() {
  if (process.env.RUSTSEC_DB && fs.existsSync(process.env.RUSTSEC_DB)) return process.env.RUSTSEC_DB;
  if (!fs.existsSync(TOOLS)) return null;
  const dir = fs.readdirSync(TOOLS).find((name) => /rustsec-advisory-db/i.test(name));
  return dir ? path.join(TOOLS, dir) : null;
}

const advisoryDb = findAdvisoryDb();

function cargoEnv() {
  const cargoHome = path.join(ROOT, '.toolchains', 'cargo');
  const rustupHome = path.join(ROOT, '.toolchains', 'rustup');
  const toolchainBin = path.join(
    rustupHome,
    'toolchains',
    'stable-x86_64-pc-windows-gnu',
    'lib',
    'rustlib',
    'x86_64-pc-windows-gnu',
    'bin',
  );
  return {
    ...process.env,
    CARGO_HOME: cargoHome,
    RUSTUP_HOME: rustupHome,
    PATH: [path.join(cargoHome, 'bin'), toolchainBin, process.env.PATH || ''].join(path.delimiter),
  };
}

function run(bin, args) {
  const result = spawnSync(bin, args, {
    cwd: ROOT,
    env: cargoEnv(),
    encoding: 'utf8',
    windowsHide: true,
    timeout: 10 * 60 * 1000,
  });
  const output = `${result.stdout || ''}${result.stderr || ''}`.trim();
  return { code: result.status, output, timedOut: result.error?.code === 'ETIMEDOUT' };
}

const report = {
  schema: 'bridge.ci-security/1',
  capturedAt: new Date().toISOString(),
  deny: null,
  audit: null,
  advisoriesSource: advisoryDb ? path.relative(ROOT, advisoryDb) : null,
  allOk: false,
};

if (!denyBin) {
  report.deny = { ok: false, skipped: true, reason: '未找到 cargo-deny 二进制（CARGO_DENY_BIN 或 .tmp/tools）' };
} else {
  const result = run(denyBin, ['check', 'bans', 'licenses', 'sources']);
  // 末行形如 "bans ok, licenses ok, sources ok" 或 "bans FAILED, licenses ok, sources ok"。
  const lines = result.output.split(/\r?\n/).filter((line) => /(ok|FAILED)/.test(line));
  const summary = lines.at(-1) || '';
  report.deny = {
    ok: result.code === 0,
    skipped: false,
    binary: path.relative(ROOT, denyBin),
    checks: summary,
    advisoriesNote: 'advisories are covered by cargo-audit; cargo-deny advisories requires a network git clone of the RustSec DB',
    exitCode: result.code,
  };
  if (!report.deny.ok) report.deny.output = result.output.slice(-2000);
}

if (!auditBin) {
  report.audit = { ok: false, skipped: true, reason: '未找到 cargo-audit 二进制（CARGO_AUDIT_BIN 或 .tmp/tools）' };
} else if (!advisoryDb) {
  report.audit = { ok: false, skipped: true, reason: '未找到本地 RustSec advisory-db 目录（RUSTSEC_DB 或 .tmp/tools/rustsec-advisory-db-*）' };
} else {
  const result = run(auditBin, ['audit', '--file', 'Cargo.lock', '--db', advisoryDb, '--no-fetch']);
  const loaded = /Loaded (\d+) security advisories/.exec(result.output);
  const scanned = /Scanning Cargo.lock for vulnerabilities \((\d+) crate/.exec(result.output);
  const found = /Found (\d+) vulnerabilit/.exec(result.output);
  report.audit = {
    ok: result.code === 0,
    skipped: false,
    binary: path.relative(ROOT, auditBin),
    advisoriesLoaded: loaded ? Number(loaded[1]) : null,
    scannedCrates: scanned ? Number(scanned[1]) : null,
    vulnerabilities: found ? Number(found[1]) : result.code === 0 ? 0 : null,
    exitCode: result.code,
  };
  if (!report.audit.ok) report.audit.output = result.output.slice(-2000);
}

report.allOk = Boolean(report.deny?.ok && report.audit?.ok);
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, `${JSON.stringify(report, null, 2)}\n`, 'utf8');
console.log(
  `deny=${report.deny.skipped ? 'SKIP' : report.deny.ok ? 'PASS' : 'FAIL'} audit=${
    report.audit.skipped ? 'SKIP' : report.audit.ok ? 'PASS' : 'FAIL'
  } allOk=${report.allOk} → ${path.relative(ROOT, OUT)}`,
);
if (!report.allOk) {
  if (report.deny && !report.deny.skipped && !report.deny.ok) console.log('deny 输出：\n' + report.deny.output);
  if (report.audit && !report.audit.skipped && !report.audit.ok) console.log('audit 输出：\n' + report.audit.output);
}
process.exit(report.allOk ? 0 : 1);
