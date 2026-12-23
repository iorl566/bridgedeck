#!/usr/bin/env node
// rust/tools/bump-release-version.mjs —— 发布版本号变更助手。
//
// 把版本从 package.json 的当前值改到目标值，覆盖：
//   - package.json、extension/manifest.json、dsh-plugin/package.json；
//   - rust/ 下各 crate 的 Cargo.toml（包版本与 path 依赖里的版本）；
//   - rust/bb-cli/src/help-data.json 的帮助首行；
//   - rust/app-cases/*.stdout 中的版本输出，并重算这些用例在
//     rust/app-cases/rust-anything.cases.json 里的摘要。
//
// 不处理：Cargo.lock（随后运行 cargo build 自动更新）、README 的版本链接与下载文件名、
// docs/releases 的历史说明。脚本结束时会列出仍需人工确认的 README 行。
//
// 用法：
//   node rust/tools/bump-release-version.mjs <新版本> [--from <旧版本>] [--repo <目录>] [--dry-run] [--json]
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const DEFAULT_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const args = process.argv.slice(2);
const option = (name, fallback = '') => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};
const flag = (name) => args.includes(name);
const jsonMode = flag('--json');
const dryRun = flag('--dry-run');
const root = path.resolve(option('--repo', DEFAULT_ROOT));
const pkgPath = path.join(root, 'package.json');
const pkg = JSON.parse(fs.readFileSync(pkgPath, 'utf8'));
const from = option('--from', pkg.version);
const to = args.find((value, index) => !value.startsWith('--') && args[index - 1] !== '--from' && args[index - 1] !== '--repo');

function fail(message) {
  if (jsonMode) process.stdout.write(JSON.stringify({ ok: false, error: message }, null, 2) + '\n');
  else console.error(`bump-release-version: ${message}`);
  process.exit(1);
}

if (!to) fail('缺少目标版本：node rust/tools/bump-release-version.mjs <新版本>');
if (!/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(to)) fail(`版本号无效：${to}`);
if (from === to) fail(`当前已是 ${to}`);
if (pkg.version !== from) fail(`package.json 版本 ${pkg.version} 与 --from ${from} 不一致`);

const changed = [];
const warnings = [];

function replaceAll(rel, search, replacement) {
  const file = path.join(root, rel);
  if (!fs.existsSync(file)) return false;
  const before = fs.readFileSync(file, 'utf8');
  if (!before.includes(search)) return false;
  if (!dryRun) fs.writeFileSync(file, before.split(search).join(replacement), 'utf8');
  changed.push(rel);
  return true;
}

replaceAll('package.json', `"version": "${from}"`, `"version": "${to}"`);
replaceAll('extension/manifest.json', `"version": "${from}"`, `"version": "${to}"`);
replaceAll('dsh-plugin/package.json', `"version": "${from}"`, `"version": "${to}"`);

const rustRoot = path.join(root, 'rust');
for (const entry of fs.readdirSync(rustRoot, { withFileTypes: true })) {
  if (!entry.isDirectory() || entry.name.startsWith('.') || entry.name === 'target') continue;
  for (const rel of [`rust/${entry.name}/Cargo.toml`, `rust/${entry.name}/unit/Cargo.toml`]) {
    replaceAll(rel, `version = "${from}"`, `version = "${to}"`);
  }
}
replaceAll('rust/Cargo.toml', `version = "${from}"`, `version = "${to}"`);
replaceAll('rust/bb-cli/src/help-data.json', `BridgeDeck CLI v${from}（bridge）`, `BridgeDeck CLI v${to}（bridge）`);

// Recorded app cases that print the version (help/version output), then their digests.
const casesDir = path.join(root, 'rust', 'app-cases');
const stdoutChanged = [];
for (const name of fs.readdirSync(casesDir)) {
  if (!name.endsWith('.stdout')) continue;
  const file = path.join(casesDir, name);
  const before = fs.readFileSync(file, 'utf8');
  if (!before.includes(from)) continue;
  if (!dryRun) fs.writeFileSync(file, before.split(from).join(to), 'utf8');
  stdoutChanged.push(name.slice(0, -'.stdout'.length));
  changed.push(`rust/app-cases/${name}`);
}

const CASES = ['toml', 'stdin', 'stdout', 'stderr', 'removed', 'effects', 'body', 'in', 'out'];
function walk(dir) {
  const out = [];
  const stack = [dir];
  while (stack.length) {
    const current = stack.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) stack.push(full);
      else if (entry.isFile()) out.push(full);
    }
  }
  return out;
}
function digest(name) {
  const hash = crypto.createHash('sha256');
  const feed = (label, bytes) => {
    const labelBytes = Buffer.from(label, 'utf8');
    const header = Buffer.alloc(16);
    header.writeBigUInt64LE(BigInt(labelBytes.length), 0);
    header.writeBigUInt64LE(BigInt(bytes.length), 8);
    hash.update(header.subarray(0, 8));
    hash.update(labelBytes);
    hash.update(header.subarray(8));
    hash.update(bytes);
  };
  for (const ext of CASES) {
    const file = path.join(casesDir, `${name}.${ext}`);
    if (!fs.existsSync(file)) continue;
    const stat = fs.statSync(file);
    if (stat.isFile()) feed(ext, fs.readFileSync(file));
    else if (stat.isDirectory()) {
      if (ext === 'in' || ext === 'out') throw new Error(`用例 ${name} 含 ${ext}/ 目录；请用 app replay 核对后手动更新摘要`);
      for (const item of walk(file)) {
        feed(`${ext}/${path.relative(file, item).replaceAll('\\', '/')}`, fs.readFileSync(item));
      }
    }
  }
  return hash.digest('hex');
}

const digestPath = path.join(casesDir, 'rust-anything.cases.json');
const cases = JSON.parse(fs.readFileSync(digestPath, 'utf8'));
let updated = 0;
for (const name of stdoutChanged) {
  if (!cases.cases[name]) throw new Error(`rust-anything.cases.json 缺少用例 ${name}`);
  const next = digest(name);
  const record = cases.cases[name];
  if (record.digest !== next) {
    if (!dryRun) record.digest = next;
    updated += 1;
  }
}
if (!dryRun && updated > 0) fs.writeFileSync(digestPath, JSON.stringify(cases, null, 2) + '\n', 'utf8');
if (updated > 0) changed.push('rust/app-cases/rust-anything.cases.json');

// Version names in the README and release notes are release-specific: report, do not rewrite.
const readme = path.join(root, 'README.md');
if (fs.existsSync(readme)) {
  const lines = fs.readFileSync(readme, 'utf8').split(/\r?\n/);
  lines.forEach((line, index) => {
    if (line.includes(from)) warnings.push(`README.md:${index + 1} 仍写 ${from}，按发布物命名确认：${line.trim().slice(0, 120)}`);
  });
}

const summary = {
  ok: true,
  dryRun,
  from,
  to,
  changedFiles: changed.length,
  casesUpdated: updated,
  changed,
  warnings,
};
if (jsonMode) process.stdout.write(JSON.stringify(summary, null, 2) + '\n');
else {
  console.log(`版本 ${from} → ${to}${dryRun ? '（dry-run，未写入）' : ''}：${changed.length} 个文件，${updated} 条用例摘要`);
  for (const file of changed) console.log('  ' + file);
  if (warnings.length) {
    console.log('需人工确认：');
    for (const line of warnings) console.log('  ' + line);
  }
  console.log('下一步：cargo build（更新 Cargo.lock）、node tools/build-extension.mjs、node rust/tools/build-release.mjs、node tools/release.mjs');
}
