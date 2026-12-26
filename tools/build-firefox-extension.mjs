#!/usr/bin/env node
// tools/build-firefox-extension.mjs — 把 extension/ 打包成 Firefox 可安装的 XPI。
//
// Firefox 临时安装（webExtension.install / about:debugging）对脚本位置有以下限制：
//   1. 背景页需要单文件 ESM bundle（子目录里的模块导入会失败）；
//   2. 被 scripting.executeScript 注入的脚本必须位于扩展根目录（子目录会报 Unable to load script）；
//   3. manifest 不能带 default_locale / 未实现的权限，CSP 需要允许扩展自身脚本；
//   4. 需要 gecko id 与最低版本。
// 本脚本在暂存目录做这些变换后调用 esbuild 打包背景页，再压成 XPI。
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

// 自写确定性 ZIP 写入器：AMO 要求归档条目使用 '/' 分隔（Windows Compress-Archive 会写入 '\'，
// 导致 AMO 验证报 "Invalid file name in archive: content\bootstrap.js"）。
const CRC_TABLE = new Int32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
  return c;
});
function crc32(buffer) {
  let c = 0xffffffff;
  for (let i = 0; i < buffer.length; i += 1) c = CRC_TABLE[(c ^ buffer[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function writeZip(dir, outFile) {
  const files = [];
  const walk = (current, prefix) => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      const rel = prefix ? prefix + '/' + entry.name : entry.name;
      if (entry.isDirectory()) walk(full, rel);
      else if (entry.isFile()) files.push({ full, rel });
    }
  };
  walk(dir, '');
  files.sort((a, b) => a.rel.localeCompare(b.rel));
  const now = new Date();
  const time = ((now.getHours() << 11) | (now.getMinutes() << 5) | (now.getSeconds() >> 1)) & 0xffff;
  const day = (((now.getFullYear() - 1980) << 9) | ((now.getMonth() + 1) << 5) | now.getDate()) & 0xffff;
  const chunks = [];
  const central = [];
  let offset = 0;
  for (const file of files) {
    const name = Buffer.from(file.rel.replace(/\\/g, '/'), 'utf8');
    const data = fs.readFileSync(file.full);
    const crc = crc32(data);
    const compressed = zlib.deflateRawSync(data, { level: 9 });
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6);
    local.writeUInt16LE(8, 8);
    local.writeUInt16LE(time, 10);
    local.writeUInt16LE(day, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    chunks.push(local, name, compressed);
    const cen = Buffer.alloc(46);
    cen.writeUInt32LE(0x02014b50, 0);
    cen.writeUInt16LE(0x0014, 4);
    cen.writeUInt16LE(20, 6);
    cen.writeUInt16LE(0x0800, 8);
    cen.writeUInt16LE(8, 10);
    cen.writeUInt16LE(time, 12);
    cen.writeUInt16LE(day, 14);
    cen.writeUInt32LE(crc, 16);
    cen.writeUInt32LE(compressed.length, 20);
    cen.writeUInt32LE(data.length, 24);
    cen.writeUInt16LE(name.length, 28);
    cen.writeUInt16LE(0, 30);
    cen.writeUInt16LE(0, 32);
    cen.writeUInt16LE(0, 34);
    cen.writeUInt16LE(0, 36);
    cen.writeUInt32LE(0, 38);
    cen.writeUInt32LE(offset, 42);
    central.push(cen, name);
    offset += 30 + name.length + compressed.length;
  }
  const centralBuf = Buffer.concat(central);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(files.length, 8);
  eocd.writeUInt16LE(files.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  fs.writeFileSync(outFile, Buffer.concat([...chunks, centralBuf, eocd]));
}

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const EXT = path.join(ROOT, 'extension');
const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));

function parseArgs(argv) {
  const out = { out: null, port: null, bidiPort: null, esbuild: null, dryRun: false, force: false, amo: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--out') out.out = argv[++i];
    else if (arg === '--port') out.port = Number(argv[++i]);
else if (arg === '--bidi-port') out.bidiPort = Number(argv[++i]);
    else if (arg === '--esbuild') out.esbuild = argv[++i];
    else if (arg === '--dry-run') out.dryRun = true;
    else if (arg === '--force') out.force = true;
    else if (arg === '--amo') out.amo = true;
    else if (arg === '--report') out.report = argv[++i];
    else throw new Error('未知参数：' + arg);
  }
  return out;
}

function findEsbuild(explicit) {
  const candidates = [];
  if (explicit) candidates.push(explicit);
  if (process.env.ESBUILD) candidates.push(process.env.ESBUILD);
  candidates.push(
    path.join(ROOT, 'node_modules', '.bin', process.platform === 'win32' ? 'esbuild.cmd' : 'esbuild'),
    path.join(ROOT, 'node_modules', 'esbuild', 'bin', 'esbuild'),
  );
  for (const candidate of candidates) {
    if (candidate && fs.existsSync(candidate)) return candidate;
  }
  const probe = spawnSync('esbuild', ['--version'], { encoding: 'utf8' });
  if (probe.status === 0) return 'esbuild';
  throw new Error('找不到 esbuild。请安装 esbuild，或用 --esbuild <path> / ESBUILD 环境变量指定。');
}

const options = parseArgs(process.argv.slice(2));
const out = options.out
  ? path.resolve(ROOT, options.out)
  : path.join(ROOT, 'dist', `BridgeDeck-extension-firefox-${pkg.version}.xpi`);
const staging = path.join(path.dirname(out), '.firefox-extension-build');
const esbuild = findEsbuild(options.esbuild);

if (!fs.existsSync(path.join(EXT, 'manifest.json'))) throw new Error('extension/manifest.json 不存在');
if (options.dryRun) {
  console.log(JSON.stringify({ ok: true, dryRun: true, out, esbuild, version: pkg.version }, null, 2));
  process.exit(0);
}
if (fs.existsSync(out) && !options.force) {
  // 允许覆盖构建产物，但先移除旧文件，避免压缩进旧内容。
  fs.rmSync(out, { force: true });
}

fs.rmSync(staging, { recursive: true, force: true });
fs.mkdirSync(staging, { recursive: true });
for (const entry of fs.readdirSync(EXT)) {
  if (entry === 'node_modules' || entry === '.git') continue;
  fs.cpSync(path.join(EXT, entry), path.join(staging, entry), { recursive: true });
}
// 临时安装（非 AMO）不保留 _locales：manifest 删除 default_locale 后，_locales 存在会被
// Firefox/AMO 判为无效（AMO 报 default_locale missing；Firefox 报 Extension is invalid）。
if (!options.amo) fs.rmSync(path.join(staging, '_locales'), { recursive: true, force: true });
// o200k 运行时优先加载 .bin；.tiktoken 仅兜底文本词表（~1.7MB 压缩）。AMO 上传在慢链路
// 上会因 60s 网关超时返回 503，故省略 .tiktoken、保留 .bin（功能不变）。
fs.rmSync(path.join(staging, 'vendor', 'o200k', 'o200k_base.tiktoken'), { force: true });

// manifest：Firefox 适配
const manifestPath = path.join(staging, 'manifest.json');
const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
// 临时安装（RemoteAgent）对 default_locale 有限制，E2E 构建删除；
// AMO 提交要求保留 default_locale（与 _locales 配套），且需 data_collection_permissions。
if (!options.amo) delete manifest.default_locale;
manifest.name = 'BridgeDeck';
manifest.description = 'BridgeDeck Firefox build';
manifest.permissions = (manifest.permissions || []).filter(
  (perm) => !['debugger', 'tabCapture', 'offscreen', 'tabGroups', 'declarativeNetRequest'].includes(perm),
);
for (const extra of ['webRequest', 'webRequestBlocking', 'webRequestFilterResponse', 'sessions']) {
  if (!manifest.permissions.includes(extra)) manifest.permissions.push(extra);
}
manifest.background = { scripts: ['background-bundle.js'], type: 'module' };
manifest.browser_specific_settings = {
  gecko: {
    id: 'bridge@bridgedeck.local',
    strict_min_version: '153.0',
    ...(options.amo ? { data_collection_permissions: { required: ['none'] } } : {}),
  },
};
manifest.content_security_policy = { extension_pages: "script-src 'self'" };
// 零静态内容脚本：Firefox 构建不声明 content_scripts，页面脚本全部按需经 scripting 注入。
delete manifest.content_scripts;
for (const contentScript of manifest.content_scripts || []) {
  contentScript.js = (contentScript.js || []).map((file) => path.basename(file));
  delete contentScript.world;
}
fs.writeFileSync(manifestPath, JSON.stringify(manifest, null, 2));

// 扁平原先位于子目录、会被注入/加载的脚本
const flattened = [
  'injected/page-lib.js',
  'injected/main-console.js',
  'injected/main-console-restore.js',
  'content/bootstrap.js',
  'content/human-watch.js',
  'content/cooperation.js',
  'content/record-capture.js',
];
for (const rel of flattened) {
  const from = path.join(staging, rel);
  if (fs.existsSync(from)) fs.copyFileSync(from, path.join(staging, path.basename(rel)));
}

// Firefox 构建零 eval：页面主世界 evaluate 替换为零 eval stub；Enhanced 的 evaluate 走 BiDi script.evaluate。
const evalStubPath = path.join(staging, 'src', 'eval-main.js');
if (fs.existsSync(evalStubPath)) {
  fs.writeFileSync(
    evalStubPath,
    "// Firefox build: zero-eval stub. Enhanced Mode evaluate uses BiDi script.evaluate.\n"
    + "export function evalMainFunc() {\n"
    + "  return { ok: false, error: { code: 'E_USER_ABORTED', message: 'evaluate 需要 Enhanced Mode（BiDi script.evaluate）' } };\n"
    + "}\n",
  );
}

// 重写脚本内对子目录文件的引用
function walk(dir, files = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, files);
    else if (entry.name.endsWith('.js')) files.push(full);
  }
  return files;
}
for (const file of walk(path.join(staging, 'src'))) {
  let text = fs.readFileSync(file, 'utf8');
  const before = text;
  for (const rel of flattened) {
    const base = path.basename(rel);
    text = text.replaceAll(`'${rel}'`, `'${base}'`);
  }
  if (text !== before) fs.writeFileSync(file, text);
}

// 测试用：把扩展探测端口改到指定值（默认为产品端口段）
if (Number.isInteger(options.port) && options.port > 0) {
  const wsPath = path.join(staging, 'src', 'ws-client.js');
  const source = fs.readFileSync(wsPath, 'utf8');
  const patched = source.replace(/const PORTS = \[[^\]]*\];/, `const PORTS = [${options.port}];`);
  if (patched === source) throw new Error('无法改写 src/ws-client.js 的 PORTS');
  fs.writeFileSync(wsPath, patched);
}

// Enhanced Mode：本地 BiDi 代理端口（默认 9346；测试可用 --bidi-port 指定）
if (Number.isInteger(options.bidiPort) && options.bidiPort > 0) {
  const bidiPath = path.join(staging, 'src', 'firefox-bidi.js');
  if (!fs.existsSync(bidiPath)) throw new Error('缺少 src/firefox-bidi.js');
  const source = fs.readFileSync(bidiPath, 'utf8');
  const patched = source.replace(/const BIDI_PORT = \d+;/, `const BIDI_PORT = ${options.bidiPort};`);
  if (patched === source) {
    if (!source.includes(`const BIDI_PORT = ${options.bidiPort};`)) throw new Error('无法改写 src/firefox-bidi.js 的 BIDI_PORT');
  } else {
    fs.writeFileSync(bidiPath, patched);
  }
}

// 背景页单文件 bundle
const bundle = path.join(staging, 'background-bundle.js');
const built = spawnSync(
  esbuild,
  [
    path.join(staging, 'src', 'bridge.js'),
    '--bundle',
    '--format=esm',
    '--platform=browser',
    '--target=firefox115',
    `--outfile=${bundle}`,
  ],
  { encoding: 'utf8' },
);
if (built.status !== 0) {
  throw new Error('esbuild 打包失败：' + (built.stderr || built.stdout));
}
{
  const bundleSource = fs.readFileSync(bundle, 'utf8');
  if (/(^|[^A-Za-z0-9_$.])eval\s*\(|new\s+Function\s*\(/.test(bundleSource)) {
    throw new Error('Firefox bundle 零 eval 检查失败：包含 eval/new Function');
  }
}

// 视频编码承载页同样需要单文件 bundle（Firefox 临时安装不能加载子目录模块）
const offscreenSource = path.join(staging, 'offscreen.js');
if (fs.existsSync(offscreenSource)) {
  const offscreen = spawnSync(
    esbuild,
    [
      offscreenSource,
      '--bundle',
      '--format=esm',
      '--platform=browser',
      '--target=firefox115',
      `--outfile=${path.join(staging, 'offscreen-bundle.js')}`,
    ],
    { encoding: 'utf8' },
  );
  if (offscreen.status !== 0) {
    throw new Error('esbuild 打包 offscreen 失败：' + (offscreen.stderr || offscreen.stdout));
  }
  // 仅 Firefox 构建把承载页指向单文件 bundle；Chrome 产品页仍加载 offscreen.js。
  const offscreenHtml = path.join(staging, 'offscreen.html');
  if (fs.existsSync(offscreenHtml)) {
    const html = fs.readFileSync(offscreenHtml, 'utf8');
    fs.writeFileSync(offscreenHtml, html.replace('src="offscreen.js"', 'src="offscreen-bundle.js"'));
  }
}

// 零 eval 门：扫描所有会被 Firefox 加载的 JS（bundle + 注入脚本）。
const zeroEvalScan = { scanned: [], hits: [] };
const zeroEvalTargets = ['background-bundle.js', 'offscreen-bundle.js', 'page-lib.js', 'main-console.js', 'main-console-restore.js', 'bootstrap.js', 'content-bootstrap.js'];
for (const name of zeroEvalTargets) {
  const file = path.join(staging, name);
  if (!fs.existsSync(file)) continue;
  const source = fs.readFileSync(file, 'utf8');
  zeroEvalScan.scanned.push(name);
  const pattern = /(^|[^A-Za-z0-9_$.])eval\s*\(|new\s+Function\s*\(/g;
  let match;
  while ((match = pattern.exec(source))) {
    zeroEvalScan.hits.push({ file: name, at: match.index, sample: source.slice(Math.max(0, match.index - 40), match.index + 60) });
  }
}
if (zeroEvalScan.hits.length) {
  throw new Error('Firefox 零 eval 检查失败：' + JSON.stringify(zeroEvalScan.hits.slice(0, 5)));
}

// 压缩为 XPI（zip 容器）：条目统一 '/' 分隔，AMO 验证要求。
fs.mkdirSync(path.dirname(out), { recursive: true });
fs.rmSync(out, { force: true });
writeZip(staging, out);

const listed = spawnSync('tar', ['-tf', out], { encoding: 'utf8' });
if (listed.status !== 0) throw new Error('无法读取 XPI 列表：' + (listed.stderr || listed.stdout));
const entries = new Set(String(listed.stdout).split(/\r?\n/).filter(Boolean));
const backslashEntries = [...entries].filter((entry) => entry.includes('\\'));
if (backslashEntries.length) {
  throw new Error('XPI 条目含反斜杠（AMO 会拒绝）：' + backslashEntries.slice(0, 5).join(', '));
}
for (const required of ['manifest.json', 'background-bundle.js', 'page-lib.js', 'bootstrap.js', 'offscreen-bundle.js']) {
  if (!entries.has(required)) throw new Error('XPI 缺少文件：' + required);
}
const sha256 = crypto.createHash('sha256').update(fs.readFileSync(out)).digest('hex');
const bytes = fs.statSync(out).size;
if (options.report) {
  const report = {
    schema: 'bridge.firefox-zero-eval/1',
    generatedAt: new Date().toISOString(),
    xpi: path.basename(out),
    bytes,
    sha256,
    version: pkg.version,
    zeroEval: zeroEvalScan.hits.length === 0,
    scanned: zeroEvalScan.scanned,
    hits: zeroEvalScan.hits,
    staticContentScripts: Array.isArray(manifest.content_scripts) ? manifest.content_scripts.length : 0,
    csp: manifest.content_security_policy && manifest.content_security_policy.extension_pages || null,
    evaluate: 'Enhanced: BiDi script.evaluate; Standard: E_USER_ABORTED',
  };
  fs.mkdirSync(path.dirname(path.resolve(options.report)), { recursive: true });
  fs.writeFileSync(path.resolve(options.report), JSON.stringify(report, null, 2) + '\n');
}
fs.rmSync(staging, { recursive: true, force: true });
console.log(JSON.stringify({ ok: true, out: path.relative(ROOT, out).replace(/\\/g, '/'), bytes, sha256, version: pkg.version }, null, 2));
