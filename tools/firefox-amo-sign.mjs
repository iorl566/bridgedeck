#!/usr/bin/env node
// tools/firefox-amo-sign.mjs —— AMO 签名提交（unlisted/listed），需要 AMO API 凭据。
// 用法：
//   AMO_JWT_ISSUER=... AMO_JWT_SECRET=... node tools/firefox-amo-sign.mjs --xpi dist/xxx.xpi --artifacts-dir dist/amo/signed
//   node tools/firefox-amo-sign.mjs --xpi dist/xxx.xpi --dry-run   # 仅校验包与解包，不签名
// 凭据也可用 --api-key/--api-secret 传入；本脚本不会把凭据写入仓库或报告。
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const argv = process.argv.slice(2);
const arg = (name, fallback = '') => {
  const index = argv.indexOf('--' + name);
  return index >= 0 && argv[index + 1] ? argv[index + 1] : fallback;
};
const flag = (name) => argv.includes('--' + name);
const xpi = path.resolve(ROOT, arg('xpi', path.join('dist', `BridgeDeck-extension-firefox-${pkg.version}.xpi`)));
const artifactsDir = path.resolve(ROOT, arg('artifacts-dir', path.join('dist', 'amo', 'signed')));
const channel = arg('channel', 'unlisted');
const reportPath = arg('report', '');
const dryRun = flag('dry-run');
const apiKey = arg('api-key', process.env.AMO_JWT_ISSUER || process.env.WEB_EXT_API_KEY || '');
const apiSecret = arg('api-secret', process.env.AMO_JWT_SECRET || process.env.WEB_EXT_API_SECRET || '');

if (!fs.existsSync(xpi)) {
  console.error('缺少 XPI：' + xpi);
  process.exit(1);
}
const sha256 = crypto.createHash('sha256').update(fs.readFileSync(xpi)).digest('hex');
const staging = fs.mkdtempSync(path.join(os.tmpdir(), 'bridge-amo-sign-'));
const tar = spawnSync('tar', ['-xf', xpi, '-C', staging], { encoding: 'utf8' });
if (tar.status !== 0) {
  console.error('解包 XPI 失败：' + (tar.stderr || tar.stdout));
  process.exit(1);
}
const manifestPath = path.join(staging, 'manifest.json');
if (!fs.existsSync(manifestPath)) {
  console.error('解包后缺少 manifest.json');
  process.exit(1);
}
const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
const baseReport = {
  ok: true,
  xpi: path.relative(ROOT, xpi).replace(/\\/g, '/'),
  sha256,
  bytes: fs.statSync(xpi).size,
  version: manifest.version,
  geckoId: manifest.browser_specific_settings?.gecko?.id,
  channel,
  at: new Date().toISOString(),
};
const writeReport = (extra) => {
  if (!reportPath) return;
  const target = path.resolve(ROOT, reportPath);
  fs.mkdirSync(path.dirname(target), { recursive: true });
  fs.writeFileSync(target, JSON.stringify({ schema: 'bridge.firefox-amo-sign/1', ...baseReport, ...extra }, null, 2) + '\n');
};
console.log(JSON.stringify(baseReport, null, 2));

if (dryRun) {
  console.log('dry-run：包校验完成；未请求 AMO 签名（需 AMO 凭据）。');
  writeReport({ dryRun: true, credentialsPresent: Boolean(apiKey && apiSecret), signed: false });
  fs.rmSync(staging, { recursive: true, force: true });
  process.exit(0);
}
if (!apiKey || !apiSecret) {
  console.error('AMO 签名需要凭据：设置 AMO_JWT_ISSUER/AMO_JWT_SECRET（或 --api-key/--api-secret）。本次未发起签名。');
  writeReport({ dryRun: false, credentialsPresent: false, signed: false, error: 'missing-credentials' });
  fs.rmSync(staging, { recursive: true, force: true });
  process.exit(2);
}
fs.mkdirSync(artifactsDir, { recursive: true });
// web-ext sign 需要解包目录；凭据通过命令行传给 web-ext（不落盘）。
const signed = spawnSync('npx', ['--yes', 'web-ext', 'sign', '--source-dir', staging, '--artifacts-dir', artifactsDir, '--channel', channel, '--api-key', apiKey, '--api-secret', apiSecret], { encoding: 'utf8', cwd: ROOT, env: { ...process.env } });
fs.rmSync(staging, { recursive: true, force: true });
if (signed.status !== 0) {
  console.error('AMO 签名失败：' + String(signed.stderr || signed.stdout || '').slice(-800));
  writeReport({ dryRun: false, credentialsPresent: true, signed: false, error: String(signed.stderr || signed.stdout || '').slice(-400) });
  process.exit(signed.status || 1);
}
console.log('AMO 签名完成，产物目录：' + artifactsDir);
console.log(String(signed.stdout || '').slice(-600));
writeReport({ dryRun: false, credentialsPresent: true, signed: true, artifactsDir: path.relative(ROOT, artifactsDir).replace(/\\/g, '/'), stdout: String(signed.stdout || '').slice(-400) });
