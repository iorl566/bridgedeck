// tools/lib/brand-scan.mjs —— 仓库/发布物的命名与内部引用扫描（单一实现：内部对照名称、第三方产品名称、过程引用与内部任务编号）。
// 范围：git 跟踪的文本文件（或回退遍历工作区），排除 vendor 第三方运行时目录；
// 第三方产品名称组额外排除 translation/（多语言词条可能天然包含同名普通词）。
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { BRAND_TERMS, BRAND_PATTERNS, brandMatcher } from './brand-tokens.mjs';

const SKIP_DIRS = new Set(['node_modules', '.git', 'dist', '.tmp', '.tmp-bench', '.ref', 'ref', 'vendor', 'target', '.output', '.wxt', 'coverage', 'reports', '.toolchains', '.cache', '__pycache__']);
// 无 git 时的回退遍历范围：只走产品目录，不扫本地产物/旧架构镜像/内部材料。
const PRODUCT_DIRS = ['bin', 'cli', 'daemon', 'docs', 'dsh-plugin', 'extension', 'lib', 'mcp', 'protocol', 'sdk', 'skill', 'tests', 'tools', 'translation', '.github'];
const ROOT_TEXT_FILES = new Set(['README.md', 'AGENT_INSTALL.md', 'LICENSE', 'LICENSE.md', 'package.json', '.gitignore', '.npmignore', '.gitattributes', 'uninstall.ps1', 'uninstall.sh', 'install.ps1', 'install.sh', 'install-online.ps1', 'install-online.sh']);
const LOCAL_ONLY_PREFIXES = ['tools/compare/', 'tools/migration/', 'docs/analysis/', 'docs/comparison/', 'docs/store-listing/', 'tests/browser/dist-overlays/', 'docs/assets/overlay-ui/', 'docs/assets/store/'];
const LOCAL_ONLY_FILES = new Set(['tools/bench-perf.mjs', 'tools/store-fill.mjs', 'tools/publish-edge.ps1', 'i18n.fixed.js', 'repo-clean-commands.txt', 'docs/OVERLAY-UI-REDESIGN.md', '.github/workflows/rust-ci.yml']);
const ASSET_ALLOW = new Set(['docs/assets/readme-banner.png', 'docs/assets/demo.gif', 'docs/assets/bridge-icon.png', 'docs/assets/trace-viewer.png']);
function isLocalOnly(file) {
  if (LOCAL_ONLY_FILES.has(file)) return true;
  if (LOCAL_ONLY_PREFIXES.some((prefix) => file.startsWith(prefix))) return true;
  if (file.startsWith('docs/assets/') && !ASSET_ALLOW.has(file)) return true;
  if (/^docs\/STORE-/i.test(file) || /^docs\/.*REMAINING-GAPS/i.test(file) || /^docs\/.*ALIGNMENT/i.test(file)) return true;
  return false;
}
const VENDOR_PREFIX = ['vendor/', 'extension/vendor/', 'cli/vendor/'];
const TEXT_EXT = new Set(['.md', '.mjs', '.js', '.cjs', '.ts', '.tsx', '.json', '.html', '.css', '.py', '.sh', '.ps1', '.yml', '.yaml', '.txt', '.part', '.toml', '.svg', '.xml', '.bat', '.cmd', '.rs']);
const TEXT_NAMES = new Set(['.gitignore', '.npmignore', '.gitattributes', 'LICENSE', 'LICENSE.md']);
const ARCHIVE_RE = /^BridgeDeck-(extension|cli|cli-bundle|dsh-plugin)-.*\.(zip|tar\.gz)$/;

const MATCHERS = (() => {
  const out = [];
  for (const [group, terms] of Object.entries(BRAND_TERMS)) {
    for (const term of terms) out.push({ group, term, re: brandMatcher(term) });
  }
  for (const pattern of BRAND_PATTERNS) out.push({ group: 'process', term: pattern, re: new RegExp(pattern) });
  return out;
})();

function isTextFile(file) {
  const base = path.basename(file);
  if (TEXT_NAMES.has(base)) return true;
  return TEXT_EXT.has(path.extname(file).toLowerCase());
}

function isVendor(file) {
  return VENDOR_PREFIX.some((prefix) => file.startsWith(prefix));
}

/** 扫描一段文本；返回 [{ group, term, line, text }]。 */
export function scanBrandText(text, { groups = ['reference', 'thirdParty', 'process'], file = '', skipThirdParty = false } = {}) {
  const hits = [];
  const lines = String(text).split(/\r?\n/);
  for (const { group, term, re } of MATCHERS) {
    if (!groups.includes(group)) continue;
    if (group === 'thirdParty' && skipThirdParty) continue;
    for (let i = 0; i < lines.length; i += 1) {
      if (re.test(lines[i])) hits.push({ group, term, line: i + 1, text: lines[i].trim().slice(0, 180), file });
    }
  }
  return hits;
}

function walk(dir, root, out) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (SKIP_DIRS.has(entry.name) || entry.name.startsWith('.tmp-')) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walk(full, root, out);
    else out.push(path.relative(root, full).replaceAll('\\', '/'));
  }
  return out;
}

/** 列出扫描候选：优先 git ls-files；无 git 时回退遍历。 */
export function listScanFiles(root) {
  let files = [];
  try {
    const raw = execFileSync('git', ['-c', 'core.quotepath=false', 'ls-files', '-z'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'ignore'] });
    files = raw.split('\0').filter(Boolean).map((f) => f.replaceAll('\\', '/'));
  } catch {
    // 无 git：只遍历产品目录 + 根文件（跳过旧架构镜像 apps/crates/packages 等本地目录）。
    files = [];
    for (const dir of PRODUCT_DIRS) {
      const abs = path.join(root, dir);
      if (fs.existsSync(abs)) walk(abs, root, files);
    }
    for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
      if (entry.isFile() && ROOT_TEXT_FILES.has(entry.name)) files.push(entry.name);
    }
  }
  return files
    .filter((file) => !isVendor(file))
    .filter((file) => !file.startsWith('docs/analysis/'))
    .filter((file) => !isLocalOnly(file))
    .filter((file) => isTextFile(file))
    .filter((file) => {
      try { return fs.statSync(path.join(root, file)).size <= 2 * 1024 * 1024; } catch { return false; }
    });
}

/** 扫描仓库跟踪文件（默认两组都扫）。 */
export function scanTrackedBrands(root, { groups = ['reference', 'thirdParty', 'process'] } = {}) {
  const files = listScanFiles(root);
  const hits = [];
  for (const file of files) {
    let text;
    try { text = fs.readFileSync(path.join(root, file), 'utf8'); } catch { continue; }
    hits.push(...scanBrandText(text, { groups, file, skipThirdParty: file.startsWith('translation/') }));
  }
  return { files: files.length, hits };
}

/** 解压出的目录/文件补上可读权限（Windows 生成的 zip 经 unzip 解压后可能带 000/只读位）。 */
function makeTreeReadable(dir) {
  try { fs.chmodSync(dir, 0o755); } catch { /* 非 POSIX 或已可读 */ }
  let entries = [];
  try { entries = fs.readdirSync(dir, { withFileTypes: true }); } catch { return; }
  for (const entry of entries) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) makeTreeReadable(full);
    else { try { fs.chmodSync(full, 0o644); } catch { /* 忽略 */ } }
  }
}

/** 解压发布压缩包并扫描其中文本文件。 */
export function scanArchiveBrands(archive, { groups = ['reference', 'thirdParty'] } = {}) {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'brand-scan-'));
  const hits = [];
  let scanned = 0;
  const isZip = /\.zip$/i.test(archive);
  const extractedCount = () => {
    try { return walk(tmp, tmp, []).length; } catch { return 0; }
  };
  const extractors = [['tar', ['-xf', archive, '-C', tmp]]];
  if (isZip) {
    // Linux 的 GNU tar 不支持 zip；优先用 python3 标准库（对 Windows 生成的反斜杠路径更稳），
    // 再退回 unzip/bsdtar。unzip 对 Windows zip 可能只给 warning（exit 1）但文件已完整解出。
    extractors.push(['python3', ['-m', 'zipfile', '-e', archive, tmp]]);
    extractors.push(['unzip', ['-q', archive, '-d', tmp]]);
    extractors.push(['bsdtar', ['-xf', archive, '-C', tmp]]);
  }
  try {
    let ok = false;
    let errorText = '';
    for (const [cmd, args] of extractors) {
      let r;
      try { r = spawnSync(cmd, args, { windowsHide: true }); } catch (error) { errorText = String((error && error.message) || error); continue; }
      if (r.error) { errorText = r.error.message || String(r.error); continue; }
      if (r.status === 0 || extractedCount() > 0) { ok = true; break; }
      errorText = String(r.stderr || r.stdout || '').trim() || ('exit ' + r.status);
    }
    if (!ok) {
      return { scanned: 0, hits: [{ group: 'archive', term: '(unreadable)', line: 0, text: path.basename(archive) + (errorText ? ' (' + errorText.slice(0, 120) + ')' : ''), file: archive }] };
    }
    makeTreeReadable(tmp);
    const files = walk(tmp, tmp, []);
    for (const file of files) {
      if (!isTextFile(file)) continue;
      let text;
      try { text = fs.readFileSync(path.join(tmp, file), 'utf8'); } catch { continue; }
      scanned += 1;
      hits.push(...scanBrandText(text, { groups, file: path.basename(archive) + '!' + file }));
    }
  } finally {
    try { fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 3, retryDelay: 100 }); } catch { /* 忽略临时目录清理失败 */ }
  }
  return { scanned, hits };
}

/** 扫描 dist/ 下已构建发布包（若存在）。 */
export function scanDistBrands(root, { groups = ['reference', 'thirdParty'] } = {}) {
  const dist = path.join(root, 'dist');
  const hits = [];
  let archives = 0;
  if (!fs.existsSync(dist)) return { archives, hits };
  for (const name of fs.readdirSync(dist)) {
    if (!ARCHIVE_RE.test(name)) continue;
    archives += 1;
    hits.push(...scanArchiveBrands(path.join(dist, name), { groups }).hits);
  }
  return { archives, hits };
}
