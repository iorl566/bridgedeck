// tools/product-name-check.mjs —— 发布物命名检查：产品代码注释/文档不得出现内部参考实现名称。
//
// 规则（用户要求）：发布的产品代码注释与 md 文档不得出现以下名称/中性替代词（大小写不敏感）：
//   BSK / BrowserSkill / browserskill / browser-skill / 参考实现 / 上游实现
//
// 扫描范围 = 会随产品发布的代码与文档；内部迁移/审计/对比资料不扫描（见 .npmignore）。
// 用法：node tools/product-name-check.mjs [--json]
// 退出码：0 干净；1 有命中。

import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const FORBIDDEN = /BSK|BrowserSkill|browserskill|browser-skill|参考实现|上游实现/i;

const CODE_ROOTS = [
  'crates',
  'cli',
  'lib',
  'mcp',
  'extension/src',
  'apps/extension/src',
  'apps/extension/tests',
];
const CODE_EXT = new Set(['.rs', '.js', '.mjs', '.cjs', '.ts', '.tsx']);
const SKIP_DIRS = new Set(['node_modules', 'target', 'dist', '.output', '.wxt', 'coverage', '.git', 'vendor']);

const MD_FILES = ['README.md', 'AGENT_INSTALL.md'];
const MD_DIRS = ['protocol', 'extension', 'docs/releases'];
const SHIPPED_EXTRA = ['tools/install-update.mjs', 'tools/make-cert.ps1'];
const MD_SKIP = [/BSK-/i, /MIGRATION/i, /MCP-PARAM/i, /MCP-SURFACE/i, /PHASE\d/i, /RUST-MIGRATION/i, /PERF-/i, /SOAK-/i, /^analysis$/i, /^comparison$/i, /REMAINING-GAPS/i, /^R\d+-REPORT/i, /DECISIONS/i, /OVERLAY-UI/i];

function walk(dir, out) {
  if (!fs.existsSync(dir)) return;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (SKIP_DIRS.has(entry.name)) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full, out);
      continue;
    }
    out.push(full);
  }
}

function collect() {
  const files = [];
  for (const root of CODE_ROOTS) walk(path.join(ROOT, root), files);
  for (const file of [...MD_FILES, ...SHIPPED_EXTRA]) files.push(path.join(ROOT, file));
  for (const dir of MD_DIRS) walk(path.join(ROOT, dir), files);
  // docs 根下的产品文档：排除内部迁移/审计/对比资料。
  const docs = path.join(ROOT, 'docs');
  if (fs.existsSync(docs)) {
    for (const entry of fs.readdirSync(docs, { withFileTypes: true })) {
      if (entry.isDirectory()) continue;
      if (!entry.name.endsWith('.md')) continue;
      if (MD_SKIP.some((pattern) => pattern.test(entry.name))) continue;
      files.push(path.join(docs, entry.name));
    }
  }
  return [...new Set(files)].filter((file) => {
    const ext = path.extname(file).toLowerCase();
    return CODE_EXT.has(ext) || ext === '.md';
  });
}

export function scanProductNames(root = ROOT) {
  const hits = [];
  for (const file of collect()) {
    const relative = path.relative(root, file);
    let text;
    try {
      text = fs.readFileSync(file, 'utf8');
    } catch {
      continue;
    }
    text.split('\n').forEach((line, index) => {
      if (FORBIDDEN.test(line)) {
        hits.push({ file: relative, line: index + 1, text: line.trim().slice(0, 160) });
      }
    });
  }
  return { files: collect().length, hits };
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(import.meta.filename)) {
  const asJson = process.argv.includes('--json');
  const result = scanProductNames();
  if (asJson) {
    process.stdout.write(JSON.stringify(result, null, 2) + '\n');
  } else if (result.hits.length === 0) {
    console.log(`product-name-check: OK（扫描 ${result.files} 个发布文件，0 命中）`);
  } else {
    console.log(`product-name-check: FAIL（${result.hits.length} 处命中）`);
    for (const hit of result.hits) console.log(`  ${hit.file}:${hit.line}  ${hit.text}`);
  }
  process.exitCode = result.hits.length ? 1 : 0;
}
