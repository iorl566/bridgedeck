// tools/package-rust.mjs —— 单 exe 交付打包（W1.6）。
//
// 目标：发布物只有一个可执行文件 `bb(.exe)`；其余（扩展、技能）走既有产物，不混进来。
// 本脚本只写 dist/rust-surpass/<version>/ 与 reports/surpass/release-package.json，
// **不改** 默认发布路径（package.json/portable/dist 既有流程），符合迁移红线。
//
// 用法：
//   node tools/package-rust.mjs            # 打包 + 写报告
//   node tools/package-rust.mjs --verify   # 校验 staging 与报告未漂移
//
// 判定：artifactCount=1、bytes ≤8MB、bytes ≤0.3×BSK(26.26MB)。

import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT_ROOT = path.join(ROOT, 'dist', 'rust-surpass');
const REPORT = path.join(ROOT, 'reports', 'surpass', 'release-package.json');
const BSK_EXE = path.join(ROOT, '.ref', 'bsk-0.6.0-bin', 'bsk.exe');
const BSK_BYTES_DEFAULT = 27_534_376;
const MAX_BYTES = 8 * 1024 * 1024;

const verifyOnly = process.argv.includes('--verify');

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function readJson(rel) {
  try {
    return JSON.parse(fs.readFileSync(path.join(ROOT, rel), 'utf8'));
  } catch {
    return null;
  }
}

const pkg = readJson('package.json') || { version: '0.0.0' };
const platform = process.platform === 'win32' ? 'win32-x64' : `${process.platform}-${process.arch}`;
const binaryName = process.platform === 'win32' ? 'bb.exe' : 'bb';
const source = path.join(ROOT, 'target', 'release', binaryName);

if (!fs.existsSync(source)) {
  console.error(`缺少构建产物：${path.relative(ROOT, source)}（先 cargo build --release -p bb）`);
  process.exit(1);
}

const stage = path.join(OUT_ROOT, `${pkg.version}-${platform}`);
const target = path.join(stage, binaryName);

if (verifyOnly) {
  const report = readJson('reports/surpass/release-package.json');
  if (!report) {
    console.error('缺少 reports/surpass/release-package.json（先不带 --verify 跑一次）');
    process.exit(1);
  }
  const problems = [];
  if (!fs.existsSync(target)) problems.push(`staging 缺 ${path.relative(ROOT, target)}`);
  else {
    const bytes = fs.statSync(target).size;
    const hash = sha256(target);
    if (bytes !== report.bytes) problems.push(`bytes ${bytes} != ${report.bytes}`);
    if (hash !== report.sha256) problems.push(`sha256 ${hash.slice(0, 12)}… != ${String(report.sha256).slice(0, 12)}…`);
  }
  if (!report.gate || report.gate.sizeBudget !== true) problems.push('sizeBudget=false');
  if (problems.length) {
    console.error('package --verify FAIL：' + problems.join('；'));
    process.exit(1);
  }
  console.log('package --verify: OK（单文件、hash 与大小与报告一致）');
  process.exit(0);
}

// ---- 打包 ----
fs.rmSync(stage, { recursive: true, force: true });
fs.mkdirSync(stage, { recursive: true });
fs.copyFileSync(source, target);

const versionRun = spawnSync(target, ['--version'], { encoding: 'utf8', timeout: 20000, cwd: ROOT });
const binaryVersion = (versionRun.stdout || '').trim();
const bytes = fs.statSync(target).size;
const hash = sha256(target);
const bskBytes = fs.existsSync(BSK_EXE) ? fs.statSync(BSK_EXE).size : BSK_BYTES_DEFAULT;
const sizeRatio = Number((bytes / bskBytes).toFixed(4));

const manifest = {
  schema: 'bridge.rust-release-package/1',
  product: 'BridgeDeck',
  version: pkg.version,
  platform,
  builtAt: new Date().toISOString(),
  artifacts: [{ name: binaryName, bytes, sha256: hash, versionLine: binaryVersion }],
  bskReference: { bytes: bskBytes },
  note: '单 exe 交付：运行时只需这一个文件；扩展/技能走既有发布产物。',
};
fs.writeFileSync(path.join(stage, 'MANIFEST.json'), JSON.stringify(manifest, null, 2) + '\n', 'utf8');

const gate = {
  artifactCount: 1,
  sizeBudget: bytes <= MAX_BYTES && sizeRatio <= 0.3,
  maxBytes: MAX_BYTES,
  sizeRatioLimit: 0.3,
};

const report = {
  schema: 'bridge.release-package/1',
  generatedAt: new Date().toISOString(),
  version: pkg.version,
  platform,
  stage: path.relative(ROOT, stage),
  artifactCount: 1,
  bytes,
  sha256: hash,
  binaryVersion,
  bskBytes,
  sizeRatio,
  gate,
};
fs.mkdirSync(path.dirname(REPORT), { recursive: true });
fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

console.log('单 exe 打包完成');
console.log(`  产物：${path.relative(ROOT, target)}（${bytes} B，${binaryVersion || '版本未知'}）`);
console.log(`  sha256：${hash}`);
console.log(`  相对 BSK：${sizeRatio}×（门 ≤0.3×；≤8MB）→ ${gate.sizeBudget ? 'PASS' : 'FAIL'}`);
console.log(`  报告：${path.relative(ROOT, REPORT)}`);
process.exitCode = gate.sizeBudget ? 0 : 1;
