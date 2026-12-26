#!/usr/bin/env node
// tools/firefox-amo-package.mjs —— 生成 AMO 提交包（扩展 ZIP + 源码 ZIP + 零 eval 报告），不执行签名。
// 用法：node tools/firefox-amo-package.mjs [--xpi <path>] [--report <path>] [--out-dir <dir>]
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const index = argv.indexOf('--' + name);
  return index >= 0 && argv[index + 1] ? argv[index + 1] : fallback;
};
const xpi = path.resolve(ROOT, arg('xpi', path.join('dist', `BridgeDeck-extension-firefox-${pkg.version}.xpi`)));
const outDir = path.resolve(ROOT, arg('out-dir', 'dist/amo'));
const reportPath = arg('report', '');
if (!fs.existsSync(xpi)) {
  console.error('缺少 XPI：' + xpi + '（先运行 npm run firefox:build 或 build-firefox-extension.mjs）');
  process.exit(1);
}
const sha = (file) => crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
const zipDir = (sourceDir, destination, extra = []) => {
  // AMO source archives must use `/` entry separators; Windows Compress-Archive writes `\`.
  if (process.platform === 'win32') {
    const tar = spawnSync('tar.exe', ['-a', '-c', '-f', destination, '-C', sourceDir, '.'], { encoding: 'utf8' });
    if (tar.status !== 0) throw new Error('压缩失败：' + (tar.stderr || tar.stdout));
    return;
  }
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  fs.rmSync(destination, { force: true });
  const ps = spawnSync('powershell', ['-NoProfile', '-NonInteractive', '-Command',
    `Compress-Archive -Path '${String(path.join(sourceDir, '*')).replace(/'/g, "''")}' -DestinationPath '${String(destination).replace(/'/g, "''")}' -Force`], { encoding: 'utf8' });
  if (ps.status === 0) return;
  const zipped = spawnSync('zip', ['-qr', destination, '.'], { cwd: sourceDir, encoding: 'utf8' });
  if (zipped.status !== 0) throw new Error('压缩失败：' + (ps.stderr || ps.stdout || zipped.stderr));
};

fs.mkdirSync(outDir, { recursive: true });
const extZip = path.join(outDir, `bridgedeck-firefox-${pkg.version}.zip`);
fs.copyFileSync(xpi, extZip);

// AMO 人工审核源码包：extension 源码 + 构建脚本 + 清单/说明；不含 node_modules 与构建产物。
const sourceStaging = path.join(outDir, '.source-staging');
fs.rmSync(sourceStaging, { recursive: true, force: true });
fs.mkdirSync(sourceStaging, { recursive: true });
for (const entry of ['extension', 'tools', 'package.json', 'README.md']) {
  const from = path.join(ROOT, entry);
  if (!fs.existsSync(from)) continue;
  fs.cpSync(from, path.join(sourceStaging, entry), {
    recursive: true,
    filter: (src) => !/[\\/](node_modules|dist|\.firefox-extension-build)[\\/]/.test(src)
      && !src.endsWith('.xpi') && !src.endsWith('o200k_base.bin') && !src.endsWith('o200k_base.tiktoken'),
  });
}
const sourceZip = path.join(outDir, `bridgedeck-firefox-${pkg.version}-source.zip`);
zipDir(sourceStaging, sourceZip);
fs.rmSync(sourceStaging, { recursive: true, force: true });

const report = {
  schema: 'bridge.firefox-amo-package/1',
  generatedAt: new Date().toISOString(),
  version: pkg.version,
  extensionZip: { path: path.relative(ROOT, extZip).replace(/\\/g, '/'), bytes: fs.statSync(extZip).size, sha256: sha(extZip) },
  sourceZip: { path: path.relative(ROOT, sourceZip).replace(/\\/g, '/'), bytes: fs.statSync(sourceZip).size, sha256: sha(sourceZip) },
  zeroEval: 'run build-firefox-extension.mjs --report to record zero-eval evidence',
  signed: false,
  signing: 'NOT SIGNED：AMO 签名需要 AMO 开发者账号与 API 凭据（web-ext sign / AMO API）；本包为提交/审核就绪包，不含签名。',
};
if (reportPath) {
  fs.mkdirSync(path.dirname(path.resolve(reportPath)), { recursive: true });
  fs.writeFileSync(path.resolve(reportPath), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report, null, 2));
