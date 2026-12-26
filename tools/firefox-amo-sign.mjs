#!/usr/bin/env node
// tools/firefox-amo-sign.mjs —— AMO 签名提交（unlisted/listed），需要 AMO API 凭据。
// 用法：
//   AMO_JWT_ISSUER=... AMO_JWT_SECRET=... node tools/firefox-amo-sign.mjs --xpi dist/xxx.xpi --artifacts-dir dist/amo/signed
//   node tools/firefox-amo-sign.mjs --xpi dist/xxx.xpi --dry-run   # 仅校验包与解包，不签名
// 凭据也可用 --api-key/--api-secret 传入；本脚本不会把凭据写入仓库或报告。
import crypto from 'node:crypto';
import { setDefaultResultOrder } from 'node:dns';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

// AMO 上传在部分网络下 IPv6 路径极慢/超时；优先 IPv4（与 curl -4 实测一致）。
setDefaultResultOrder('ipv4first');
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
const uploadUuidArg = arg('upload-uuid', '');
const addonIdArg = arg('addon-id', '');
const versionIdArg = arg('version-id', '');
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
// 直接调用 AMO API v5（不依赖 npm/web-ext；本环境无 npx）。
const b64u = (value) => Buffer.from(value).toString('base64url');
const issuedAt = Math.floor(Date.now() / 1000);
const jwt = [
  b64u(JSON.stringify({ alg: 'HS256', typ: 'JWT' })),
  b64u(JSON.stringify({ iss: apiKey, jti: crypto.randomUUID(), iat: issuedAt, exp: issuedAt + 300 })),
].join('.');
const jwtToken = jwt + '.' + crypto.createHmac('sha256', apiSecret).update(jwt).digest('base64url');
const authHeaders = () => ({ Authorization: 'JWT ' + jwtToken, Accept: 'application/json', 'User-Agent': 'BridgeDeck-AMO-Sign/1' });
const apiBase = 'https://addons.mozilla.org/api/v5/addons/';
async function api(pathname, { method = 'GET', body, form, timeoutMs = 120000 } = {}) {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(apiBase + pathname, {
      method,
      headers: form ? authHeaders() : { ...authHeaders(), 'Content-Type': 'application/json' },
      body: form || (body ? JSON.stringify(body) : undefined),
      signal: controller.signal,
    });
    const text = await response.text();
    let data = null;
    try { data = JSON.parse(text); } catch { /* ignore */ }
    if (!response.ok) {
      throw new Error('AMO API ' + method + ' ' + pathname + ' -> ' + response.status + ' ' + String(text || '').slice(0, 500));
    }
    return data;
  } finally {
    clearTimeout(timer);
  }
}
try {
  // 1) 上传（unlisted/listed）并轮询验证；--upload-uuid / --addon-id+--version-id 可接续。
  let uuid = uploadUuidArg;
  let addonId = addonIdArg;
  let versionId = versionIdArg;
  if (!addonId || !versionId) {
    if (!uuid) {
      const form = new FormData();
      form.set('channel', channel);
      form.set('upload', new File([fs.readFileSync(xpi)], path.basename(xpi)));
      const uploaded = await api('upload/', { method: 'POST', form, timeoutMs: 300000 });
      uuid = uploaded && uploaded.uuid;
      if (!uuid) throw new Error('upload 未返回 uuid：' + JSON.stringify(uploaded || {}).slice(0, 300));
    }
    let uploadDetail = null;
    const validationDeadline = Date.now() + 300000;
    while (Date.now() < validationDeadline) {
      uploadDetail = await api('upload/' + encodeURIComponent(uuid) + '/');
      if (uploadDetail && uploadDetail.processed) break;
      await new Promise((resolve) => setTimeout(resolve, 2000));
    }
    if (!uploadDetail || !uploadDetail.processed) throw new Error('AMO 验证超时（uuid=' + uuid + '）');
    if (uploadDetail.valid !== true) {
      throw new Error('AMO 验证失败：' + JSON.stringify(uploadDetail.validation || {}).slice(0, 1500));
    }
    // 2) 创建附加组件（第一版）。
    const created = await api('addon/', { method: 'POST', body: { version: { upload: uuid } }, timeoutMs: 180000 });
    addonId = created && (created.guid || created.id);
    versionId = created && created.version && created.version.id;
    if (!addonId || !versionId) throw new Error('创建附加组件未返回 id：' + JSON.stringify(created || {}).slice(0, 400));
  }
  // 3) 等待 AMO 审核/签名完成：unlisted 版本会先 unreviewed，审核通过后 file.status=public 且 URL 为签名 .xpi。
  let versionDetail = null;
  const signingDeadline = Date.now() + 900000;
  while (Date.now() < signingDeadline) {
    versionDetail = await api('addon/' + encodeURIComponent(addonId) + '/versions/' + encodeURIComponent(versionId) + '/');
    const file = versionDetail && versionDetail.file;
    if (file && file.url && file.status === 'public') break;
    await new Promise((resolve) => setTimeout(resolve, 3000));
  }
  if (!versionDetail || !versionDetail.file || !versionDetail.file.url || versionDetail.file.status !== 'public') {
    throw new Error('签名文件未就绪（尚未 public）：' + JSON.stringify((versionDetail && versionDetail.file) || {}).slice(0, 400));
  }
  // 4) 下载签名 XPI：优先 curl -4（慢/IPv6 网络下 fetch 可能卡住），否则 fetch。
  const fileUrl = versionDetail.file.url;
  const tmpPath = path.join(os.tmpdir(), 'bridge-amo-download-' + Date.now() + '.xpi');
  const curl = spawnSync('curl', ['-4', '-sS', '--max-time', '300', '-H', 'Authorization: JWT ' + jwtToken, '-H', 'Accept: application/octet-stream', '-o', tmpPath, fileUrl], { encoding: 'utf8' });
  let buffer;
  if (curl.status === 0 && fs.existsSync(tmpPath)) {
    buffer = fs.readFileSync(tmpPath);
    fs.rmSync(tmpPath, { force: true });
  } else {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), 300000);
    try {
      const fileResponse = await fetch(fileUrl, { headers: authHeaders(), signal: controller.signal });
      if (!fileResponse.ok) throw new Error('下载签名 XPI 失败：' + fileResponse.status);
      buffer = Buffer.from(await fileResponse.arrayBuffer());
    } finally {
      clearTimeout(timer);
    }
  }
  const fileName = path.basename(new URL(fileUrl).pathname) || ('signed-' + pkg.version + '.xpi');
  const signedPath = path.join(artifactsDir, fileName);
  fs.writeFileSync(signedPath, buffer);
  const signedSha = crypto.createHash('sha256').update(buffer).digest('hex');
  console.log('AMO 签名完成：' + signedPath);
  console.log(JSON.stringify({ addonId, versionId, fileStatus: versionDetail.file.status, bytes: buffer.length, sha256: signedSha }));
  writeReport({
    dryRun: false,
    credentialsPresent: true,
    signed: true,
    uploadUuid: uuid,
    addonId,
    versionId,
    fileStatus: versionDetail.file.status,
    reviewed: versionDetail.reviewed || null,
    artifact: path.relative(ROOT, signedPath).replace(/\\/g, '/'),
    artifactBytes: buffer.length,
    artifactSha256: signedSha,
  });
  fs.rmSync(staging, { recursive: true, force: true });
  process.exit(0);
} catch (error) {
  const message = String((error && error.message) || error);
  console.error('AMO 签名失败：' + message);
  writeReport({ dryRun: false, credentialsPresent: true, signed: false, error: message.slice(0, 900) });
  try { fs.rmSync(staging, { recursive: true, force: true }); } catch { /* ignore */ }
  process.exit(1);
}
