#!/usr/bin/env node
// tools/migration/extension-baseline.mjs —— WP0.6 扩展注入面基线（只读工具）。
//
// 目的：把「扩展给用户浏览每个站点打多少静态税、按需注入多大」变成可复现的数字，
// 而不是文档里手写的「约几百字节」。工具只读 extension/ 与可选的 BSK 参考快照，
// 不写任何文件；`--json` 输出机器可读结果，`--check` 对已冻结的基线做漂移判定。
//
// 统计口径（与 docs/RUST-MIGRATION-PHASE0-PLAN.md §1.1 / §4 WP0.6 对齐）：
//   1. manifest.json 静态 content_scripts：条目数、js 文件字节、run_at、all_frames、matches 数；
//   2. 按需注入（chrome.scripting.executeScript 的 files: 实参）：解析到具体文件与字节；
//   3. 内联函数注入（func:/args:）只登记调用点数与所属模块，不解析函数体字节；
//   4. injected/page-lib.js 与 injected/parts/*.part 的合并一致性（tools/build-page-lib.mjs 规则：按名排序直接拼接）；
//   5. 可选：BSK 0.6.0 参考快照的按需注入面（.ref/bsk-0.6.0-src）与其历史构建产物（.ref/ext，实测版本见输出）。
//
// 用法：
//   node tools/migration/extension-baseline.mjs            # 人读摘要
//   node tools/migration/extension-baseline.mjs --json     # JSON
//   node tools/migration/extension-baseline.mjs --check    # 漂移判定（不一致 exit 1）
//   node tools/migration/extension-baseline.mjs --bsk-ref .ref/bsk-0.6.0-src --bsk-built .ref/ext
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const EXT = path.join(ROOT, 'extension');

const argv = process.argv.slice(2);
const flag = (name) => argv.includes(name);
const option = (name, fallback) => {
  const i = argv.indexOf(name);
  return i >= 0 && argv[i + 1] ? path.resolve(ROOT, argv[i + 1]) : fallback;
};
const opts = {
  json: flag('--json'),
  check: flag('--check'),
  bskRef: option('--bsk-ref', path.join(ROOT, '.ref', 'bsk-0.6.0-src')),
  bskBuilt: option('--bsk-built', path.join(ROOT, '.ref', 'ext')),
};

// 冻结口径（来自 Phase 0 计划 §1.1「扩展静态注入 = 1 个文件 / 392 字节」）。
const EXPECTED_STATIC = { entries: 1, files: ['content/bootstrap.js'], totalBytes: 392 };
// 冻结口径（本工具首次实测于 2026-12-01；`--check` 用它发现注入面漂移）。
const EXPECTED_ON_DEMAND = [
  'content/cooperation.js',
  'content/human-watch.js',
  'content/record-capture.js',
  'injected/main-console-restore.js',
  'injected/main-console.js',
  'injected/page-lib.js',
];

// ── 文件与文本工具 ───────────────────────────────────────────────────────────

const toPosix = (p) => p.split(path.sep).join('/');
const relFrom = (base, p) => toPosix(path.relative(base, p));
const isFile = (p) => { try { return fs.statSync(p).isFile(); } catch { return false; } };
const isDir = (p) => { try { return fs.statSync(p).isDirectory(); } catch { return false; } };
const fileSize = (p) => { try { return fs.statSync(p).size; } catch { return null; } };
const lineOf = (text, index) => text.slice(0, index).split('\n').length;

function walkFiles(dir, predicate, skipDirs = new Set(['node_modules', 'vendor', 'dist', '.git'])) {
  const out = [];
  const visit = (d) => {
    let entries;
    try { entries = fs.readdirSync(d, { withFileTypes: true }); } catch { return; }
    for (const e of entries) {
      const full = path.join(d, e.name);
      if (e.isDirectory()) { if (!skipDirs.has(e.name)) visit(full); continue; }
      if (e.isFile() && predicate(e.name)) out.push(full);
    }
  };
  visit(dir);
  return out.sort();
}

// 跳过字符串/模板字面量（不做 ${} 展开，够用：注入点里没有嵌套模板）。
function skipQuoted(text, i) {
  const quote = text[i];
  if (quote === '`') {
    i += 1;
    while (i < text.length) {
      if (text[i] === '\\') { i += 2; continue; }
      if (text[i] === '`') return i + 1;
      i += 1;
    }
    return i;
  }
  i += 1;
  while (i < text.length) {
    if (text[i] === '\\') { i += 2; continue; }
    if (text[i] === quote) return i + 1;
    i += 1;
  }
  return i;
}

function skipComment(text, i) {
  if (text[i] === '/' && text[i + 1] === '/') {
    const nl = text.indexOf('\n', i);
    return nl === -1 ? text.length : nl + 1;
  }
  if (text[i] === '/' && text[i + 1] === '*') {
    const end = text.indexOf('*/', i + 2);
    return end === -1 ? text.length : end + 2;
  }
  return -1;
}

/** 从 openIndex（必须是开括号）起返回匹配闭括号下标；失败返回 -1。 */
function matchBracket(text, openIndex) {
  const pairs = { '{': '}', '[': ']', '(': ')' };
  const open = text[openIndex];
  const close = pairs[open];
  if (!close) return -1;
  let depth = 0;
  let i = openIndex;
  while (i < text.length) {
    const ch = text[i];
    if (ch === "'" || ch === '"' || ch === '`') { i = skipQuoted(text, i); continue; }
    const skip = skipComment(text, i);
    if (skip !== -1) { i = skip; continue; }
    if (ch === open) depth += 1;
    else if (ch === close) { depth -= 1; if (depth === 0) return i; }
    i += 1;
  }
  return -1;
}

/** 按顶层逗号切分（忽略括号与字面量内部的逗号）。 */
function splitTopLevel(slice) {
  const parts = [];
  let depth = 0;
  let start = 0;
  let i = 0;
  while (i < slice.length) {
    const ch = slice[i];
    if (ch === "'" || ch === '"' || ch === '`') { i = skipQuoted(slice, i); continue; }
    const skip = skipComment(slice, i);
    if (skip !== -1) { i = skip; continue; }
    if (ch === '{' || ch === '[' || ch === '(') depth += 1;
    else if (ch === '}' || ch === ']' || ch === ')') depth -= 1;
    else if (ch === ',' && depth === 0) { parts.push(slice.slice(start, i)); start = i + 1; }
    i += 1;
  }
  parts.push(slice.slice(start));
  return parts.map((p) => p.trim()).filter(Boolean);
}

/** 对象字面量顶层键值（只收 `key: value`，`...spread` 与简写键忽略）。 */
function topLevelEntries(objectInner) {
  const out = new Map();
  for (const part of splitTopLevel(objectInner)) {
    const colon = part.indexOf(':');
    if (colon <= 0) continue;
    const key = part.slice(0, colon).trim();
    if (!/^[A-Za-z_$][\w$]*$/.test(key)) continue;
    out.set(key, part.slice(colon + 1).trim());
  }
  return out;
}

/** 取 `const|let|var NAME = '...' | ['...', ...]` 的字符串字面量集合。 */
function stringConsts(text) {
  const map = new Map();
  const re = /\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*(\[[^\]]*\]|'[^']*'|"[^"]*")\s*;/g;
  let m;
  while ((m = re.exec(text))) {
    const value = m[2];
    const literals = [...value.matchAll(/'([^']*)'|"([^"]*)"/g)].map((x) => x[1] ?? x[2]);
    if (literals.length) map.set(m[1], literals);
  }
  return map;
}

const isJsPath = (s) => /^[A-Za-z0-9_./-]+\.js$/.test(s);

/** 解析 files: [...] 里的一个元素：字面量 / 同文件字符串常量 / 同名集合常量。 */
function resolveElement(element, consts) {
  const literal = /^'([^']*)'$|^"([^"]*)"$/.exec(element);
  if (literal) {
    const value = literal[1] ?? literal[2];
    return isJsPath(value) ? { literals: [value], via: 'literal' } : { literals: [], via: 'literal-nonpath' };
  }
  if (consts.has(element)) return { literals: consts.get(element), via: 'const:' + element };
  return { literals: [], via: 'unresolved', identifier: element };
}

/** 找到 index 之后最近的 `enclosing` 定义之前的函数（用于把 `files: [file]` 反解到调用点）。 */
function enclosingFunction(text, index) {
  const re = /(?:async\s+)?function\s+([A-Za-z_$][\w$]*)\s*\(([^()]*)\)/g;
  let last = null;
  let m;
  while ((m = re.exec(text)) && m.index < index) last = m;
  if (!last) return null;
  return {
    name: last[1],
    params: last[2].split(',').map((s) => s.trim()).filter(Boolean),
    defIndex: last.index,
  };
}

/** 参数名在被调用时实参的字面量集合（支持 `COLL.map((x) => sink(a, x))` 形态）。 */
function resolveCallArgument(text, callIndex, sinkParams, paramName, consts) {
  const callStart = text.indexOf('(', callIndex);
  if (callStart < 0) return [];
  const callEnd = matchBracket(text, callStart);
  if (callEnd < 0) return [];
  const args = splitTopLevel(text.slice(callStart + 1, callEnd));
  const argIndex = sinkParams.indexOf(paramName);
  if (argIndex < 0 || argIndex >= args.length) return [];
  const arg = args[argIndex];
  const resolved = resolveElement(arg, consts);
  if (resolved.literals.length) return resolved.literals;
  // 形如 COLL.map((item) => sink(tab, item))：把集合常量展开。
  const binding = /([A-Za-z_$][\w$]*)\.(?:map|flatMap|forEach|filter)\s*\(\s*(?:async\s*)?\(?\s*([A-Za-z_$][\w$]*)/g;
  let last = null;
  let m;
  while ((m = binding.exec(text)) && m.index < callStart) last = m;
  if (last && last[2] === arg && consts.has(last[1])) return consts.get(last[1]);
  return [];
}

// ── 注入点扫描 ───────────────────────────────────────────────────────────────

/**
 * 扫描一个扩展目录里所有 chrome.scripting.executeScript 调用点。
 * dir 是扩展根（含 extension 目录结构）；extensions 默认只看 .js，BSK 参考树要看 .ts。
 * 返回调用点、按文件聚合的注入面、API 使用计数。
 */
function scanInjection(dir, { extensions = ['.js'], includeTests = false } = {}) {
  let modules = walkFiles(dir, (name) => extensions.some((ext) => name.endsWith(ext)));
  if (!includeTests) {
    modules = modules.filter((p) => !/(\.browser)?\.test\./.test(path.basename(p)) && !/[\\/]__tests__[\\/]/.test(p));
  }
  const callSites = [];
  const apiUsage = { executeScript: 0, registerContentScripts: 0, updateContentScripts: 0, removeContentScripts: 0, insertCSS: 0 };

  for (const file of modules) {
    const text = fs.readFileSync(file, 'utf8');
    const module = relFrom(dir, file);

    for (const [apiName, re] of Object.entries({
      executeScript: /\bexecuteScript\s*\(\s*\{/g,
      registerContentScripts: /\bregisterContentScripts\s*\(/g,
      updateContentScripts: /\bupdateContentScripts\s*\(/g,
      removeContentScripts: /\bremoveContentScripts\s*\(/g,
      insertCSS: /\binsertCSS\s*\(/g,
    })) {
      const count = (text.match(re) || []).length;
      apiUsage[apiName] += count;
    }

    const consts = stringConsts(text);
    const callRe = /\b(executeScript|executeScriptBounded)\s*\(\s*\{/g;
    let m;
    while ((m = callRe.exec(text))) {
      const braceIndex = text.indexOf('{', m.index);
      const end = matchBracket(text, braceIndex);
      if (end < 0) continue;
      const objectText = text.slice(braceIndex, end + 1);
      const entries = topLevelEntries(objectText.slice(1, -1));
      const world = (entries.get('world') || '').replace(/['"]/g, '') || null;
      const target = entries.get('target') || '';
      const hasFunc = /\bfunc\b/.test(objectText);
      const hasArgs = /\bargs\b/.test(objectText);
      const filesRaw = entries.get('files');

      const site = {
        module,
        line: lineOf(text, m.index),
        api: m[1],
        world,
        hasFunc,
        hasArgs,
        injectImmediately: /\binjectImmediately\b/.test(objectText),
        target: {
          tabId: /\btabId\b/.test(target),
          allFrames: /\ballFrames\b/.test(target),
          frameIds: /\bframeIds\b/.test(target),
          documentIds: /\bdocumentIds\b/.test(target),
        },
        files: [],
        unresolved: [],
      };

      if (filesRaw && filesRaw.startsWith('[')) {
        const close = matchBracket(filesRaw, 0);
        const inner = close > 0 ? filesRaw.slice(1, close) : filesRaw.slice(1, -1);
        for (const element of splitTopLevel(inner)) {
          const resolved = resolveElement(element, consts);
          if (resolved.literals.length) { site.files.push(...resolved.literals); continue; }
          // 形参转发：把 files: [param] 反解到同文件里该函数的调用点。
          const fn = enclosingFunction(text, m.index);
          if (fn && fn.params.includes(element)) {
            const callRe2 = new RegExp('\\b' + fn.name + '\\s*\\(', 'g');
            let call;
            let found = false;
            while ((call = callRe2.exec(text))) {
              if (call.index < fn.defIndex) continue;
              const lits = resolveCallArgument(text, call.index, fn.params, element, consts);
              if (lits.length) { site.files.push(...lits); found = true; }
            }
            if (found) continue;
          }
          site.unresolved.push(element);
        }
      }
      site.files = [...new Set(site.files)];
      callSites.push(site);
    }
  }

  // 按被注入文件聚合（同一文件可能被多个调用点注入）。
  const byFile = new Map();
  for (const site of callSites) {
    for (const file of site.files) {
      if (!byFile.has(file)) byFile.set(file, []);
      byFile.get(file).push({ module: site.module, line: site.line, world: site.world, api: 'executeScript(files)' });
    }
  }
  const fileInjections = [...byFile.entries()]
    .map(([file, sites]) => ({
      path: file,
      bytes: fileSize(path.join(dir, file)),
      exists: isFile(path.join(dir, file)),
      sites,
    }))
    .sort((a, b) => a.path.localeCompare(b.path));

  const inlineFuncSites = callSites.filter((s) => s.hasFunc && s.files.length === 0);

  return { modulesScanned: modules.length, callSites, fileInjections, inlineFuncSites, apiUsage };
}

// ── manifest 与 page-lib ─────────────────────────────────────────────────────

function manifestFacts() {
  const manifestPath = path.join(EXT, 'manifest.json');
  const manifest = JSON.parse(fs.readFileSync(manifestPath, 'utf8'));
  const entries = Array.isArray(manifest.content_scripts) ? manifest.content_scripts : [];
  const files = [];
  for (const entry of entries) {
    for (const js of entry.js || []) {
      files.push({
        path: js,
        bytes: fileSize(path.join(EXT, js)),
        runAt: entry.run_at || 'document_idle',
        allFrames: entry.all_frames === true,
        world: entry.world || 'ISOLATED',
        matches: entry.matches || [],
      });
    }
  }
  const totalBytes = files.reduce((sum, f) => sum + (f.bytes || 0), 0);
  return {
    manifestPath: relFrom(ROOT, manifestPath),
    manifestVersion: manifest.manifest_version,
    version: manifest.version,
    minimumChromeVersion: manifest.minimum_chrome_version || null,
    defaultLocale: manifest.default_locale || null,
    permissionsCount: (manifest.permissions || []).length,
    hostPermissions: manifest.host_permissions || [],
    background: manifest.background
      ? {
          serviceWorker: manifest.background.service_worker || null,
          type: manifest.background.type || null,
          bytes: manifest.background.service_worker ? fileSize(path.join(EXT, manifest.background.service_worker)) : null,
        }
      : null,
    contentScripts: {
      entries: entries.length,
      jsFiles: files.length,
      matchesCount: entries.reduce((sum, e) => sum + (e.matches || []).length, 0),
      runAt: [...new Set(files.map((f) => f.runAt))],
      allFrames: [...new Set(files.map((f) => f.allFrames))],
      worlds: [...new Set(files.map((f) => f.world))],
      totalBytes,
      files,
    },
  };
}

/** injected/page-lib.js 与其分块：tools/build-page-lib.mjs 的规则是 parts 按文件名排序后直接拼接。 */
function pageLibFacts() {
  const partsDir = path.join(EXT, 'injected', 'parts');
  const target = path.join(EXT, 'injected', 'page-lib.js');
  const parts = isDir(partsDir)
    ? fs.readdirSync(partsDir).filter((n) => n.endsWith('.part')).sort()
        .map((name) => ({ name, bytes: fileSize(path.join(partsDir, name)) }))
    : [];
  const partsSumBytes = parts.reduce((sum, p) => sum + (p.bytes || 0), 0);
  const targetBytes = fileSize(target);
  const built = parts.map((p) => fs.readFileSync(path.join(partsDir, p.name), 'utf8')).join('');
  return {
    file: relFrom(EXT, target),
    bytes: targetBytes,
    partsCount: parts.length,
    partsSumBytes,
    concatMatches: targetBytes != null && built === fs.readFileSync(target, 'utf8'),
    parts,
  };
}

// ── BSK 0.6.0 参考（可选） ───────────────────────────────────────────────────

/** 从 wxt entrypoint 源码里取 defineContentScript 的注册事实（只登记事实，不复制源码）。 */
function bskEntrypoints(ekDir) {
  if (!isDir(ekDir)) return [];
  const files = walkFiles(ekDir, (name) => name.endsWith('.ts'))
    .filter((p) => !p.includes('.test.') && !/[\\/]__tests__[\\/]/.test(p));
  const out = [];
  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    const at = text.search(/\bdefineContentScript\s*\(\s*\{/);
    if (at < 0) continue;
    const braceIndex = text.indexOf('{', at);
    const end = matchBracket(text, braceIndex);
    if (end < 0) continue;
    const entries = topLevelEntries(text.slice(braceIndex + 1, end));
    out.push({
      entry: relFrom(ekDir, file),
      registration: (entries.get('registration') || '').replace(/['"]/g, '') || 'manifest',
      matches: (entries.get('matches') || '').match(/['"][^'"]+['"]/g)?.map((s) => s.slice(1, -1)) || [],
      runAt: (entries.get('runAt') || '').replace(/['"]/g, '') || null,
      allFrames: (entries.get('allFrames') || '') === 'true',
      matchAboutBlank: (entries.get('matchAboutBlank') || '') === 'true',
    });
  }
  return out.sort((a, b) => a.entry.localeCompare(b.entry));
}

/** 从 chrome.scripting.RegisteredContentScript 常量里取运行时注册事实。 */
function bskRegisteredScripts(file) {
  if (!isFile(file)) return [];
  const text = fs.readFileSync(file, 'utf8');
  const consts = stringConsts(text);
  const out = [];
  const re = /const\s+([A-Za-z_$][\w$]*)\s*:\s*chrome\.scripting\.RegisteredContentScript\s*=\s*\{/g;
  let m;
  while ((m = re.exec(text))) {
    const braceIndex = text.indexOf('{', m.index);
    const end = matchBracket(text, braceIndex);
    if (end < 0) continue;
    const entries = topLevelEntries(text.slice(braceIndex + 1, end));
    const jsRaw = entries.get('js') || '';
    const js = [];
    const close = jsRaw.startsWith('[') ? matchBracket(jsRaw, 0) : -1;
    const inner = close > 0 ? jsRaw.slice(1, close) : '';
    for (const element of splitTopLevel(inner)) {
      const resolved = resolveElement(element, consts);
      js.push(...resolved.literals);
    }
    out.push({
      name: m[1],
      id: (entries.get('id') || '').replace(/['"]/g, '') || null,
      js,
      matches: (entries.get('matches') || '').match(/['"][^'"]+['"]/g)?.length || 0,
      runAt: (entries.get('runAt') || '').replace(/['"]/g, '') || null,
      allFrames: (entries.get('allFrames') || '') === 'true',
      persistAcrossSessions: (entries.get('persistAcrossSessions') || '') === 'true',
    });
  }
  return out;
}

function bskFacts() {
  const appDir = path.join(opts.bskRef, 'apps', 'extension');
  const facts = { refAvailable: isDir(appDir), refPath: toPosix(path.relative(ROOT, opts.bskRef)) };
  if (!facts.refAvailable) return facts;

  try {
    const pkg = JSON.parse(fs.readFileSync(path.join(appDir, 'package.json'), 'utf8'));
    facts.version = pkg.version || null;
  } catch { facts.version = null; }
  facts.entrypoints = bskEntrypoints(path.join(appDir, 'src', 'entrypoints'));
  facts.registeredContentScripts = bskRegisteredScripts(path.join(appDir, 'src', 'lib', 'runtime-content-scripts.ts'));

  // 扫描同样只读：files: 里的路径是构建产物路径（content-scripts/*.js），源码树里不存在，
  // 因此 bytes 用历史构建产物（.ref/ext，实测版本见下）里的同名文件做参考值，并明确标注。
  const scan = scanInjection(appDir, { extensions: ['.ts', '.js'] });
  const builtDir = opts.bskBuilt;
  facts.executeScriptCallSites = scan.callSites.filter((s) => s.files.length > 0).map((s) => ({
    module: s.module,
    line: s.line,
    api: s.api,
    files: s.files,
    injectImmediately: s.injectImmediately,
    target: s.target,
  }));
  facts.fileInjections = scan.fileInjections.map((f) => {
    const builtPath = path.join(builtDir, f.path);
    return {
      path: f.path,
      bytesInBuiltArtifact: fileSize(builtPath),
      builtArtifactHasFile: isFile(builtPath),
      sites: f.sites,
    };
  });
  facts.inlineFuncCallSites = scan.inlineFuncSites.length;
  facts.apiUsage = scan.apiUsage;

  // 历史构建产物（0.4.2）：用于对照「静态 content_scripts 时代」的注入税，不当作 0.6.0 事实。
  const builtManifestPath = path.join(builtDir, 'manifest.json');
  if (isFile(builtManifestPath)) {
    const builtManifest = JSON.parse(fs.readFileSync(builtManifestPath, 'utf8'));
    const entries = Array.isArray(builtManifest.content_scripts) ? builtManifest.content_scripts : [];
    const js = [];
    for (const entry of entries) {
      for (const file of entry.js || []) js.push({ path: file, bytes: fileSize(path.join(builtDir, file)) });
    }
    facts.builtArtifact = {
      path: toPosix(path.relative(ROOT, builtManifestPath)),
      version: builtManifest.version || null,
      note: '历史构建产物：版本号以 manifest 实测为准，不是 0.6.0',
      contentScriptEntries: entries.length,
      jsFiles: js.length,
      jsTotalBytes: js.reduce((sum, f) => sum + (f.bytes || 0), 0),
      js,
    };
  }
  return facts;
}

// ── 汇总 ─────────────────────────────────────────────────────────────────────

const manifest = manifestFacts();
const pageLib = pageLibFacts();
const injection = scanInjection(EXT);
const onDemandFiles = injection.fileInjections;
const onDemandTotalBytes = onDemandFiles.reduce((sum, f) => sum + (f.bytes || 0), 0);
const manifestFiles = manifest.contentScripts.files.map((f) => f.path);

const checks = [
  {
    name: '静态 content_scripts 条目数',
    expected: EXPECTED_STATIC.entries,
    actual: manifest.contentScripts.entries,
    ok: manifest.contentScripts.entries === EXPECTED_STATIC.entries,
  },
  {
    name: '静态注入文件清单',
    expected: EXPECTED_STATIC.files,
    actual: manifestFiles,
    ok: manifestFiles.length === EXPECTED_STATIC.files.length
      && manifestFiles.every((f, i) => f === EXPECTED_STATIC.files[i]),
  },
  {
    name: '静态注入总字节',
    expected: EXPECTED_STATIC.totalBytes,
    actual: manifest.contentScripts.totalBytes,
    ok: manifest.contentScripts.totalBytes === EXPECTED_STATIC.totalBytes,
  },
  {
    name: '按需注入文件清单',
    expected: EXPECTED_ON_DEMAND,
    actual: onDemandFiles.map((f) => f.path),
    ok: onDemandFiles.length === EXPECTED_ON_DEMAND.length
      && onDemandFiles.every((f, i) => f.path === EXPECTED_ON_DEMAND[i]),
  },
  {
    name: 'page-lib 合并产物与分块一致',
    expected: true,
    actual: pageLib.concatMatches,
    ok: pageLib.concatMatches === true,
  },
  {
    name: '按需注入文件均可解析',
    expected: [],
    actual: onDemandFiles.filter((f) => !f.exists).map((f) => f.path),
    ok: onDemandFiles.every((f) => f.exists),
  },
];
const ok = checks.every((c) => c.ok);

const report = {
  tool: 'tools/migration/extension-baseline.mjs',
  generatedAt: new Date().toISOString(),
  repoRoot: toPosix(ROOT),
  extension: {
    manifest,
    pageLib,
    onDemand: {
      fileCount: onDemandFiles.length,
      totalBytes: onDemandTotalBytes,
      files: onDemandFiles,
    },
    inlineFuncInjections: {
      callSites: injection.inlineFuncSites.length,
      modules: [...new Set(injection.inlineFuncSites.map((s) => s.module))].sort(),
    },
    apiUsage: injection.apiUsage,
    modulesScanned: injection.modulesScanned,
  },
  bsk: bskFacts(),
  checks,
  ok,
};

// ── 输出 ─────────────────────────────────────────────────────────────────────

if (opts.json) {
  console.log(JSON.stringify(report, null, 2));
} else {
  const pct = (a, b) => (b ? ((a / b) * 100).toFixed(1) + '%' : '—');
  console.log('扩展注入面基线（WP0.6）');
  console.log('生成时间：' + report.generatedAt);
  console.log('');
  console.log('[1] extension/manifest.json');
  console.log('  manifest_version          = ' + manifest.manifestVersion);
  console.log('  version                   = ' + manifest.version);
  console.log('  minimum_chrome_version    = ' + (manifest.minimumChromeVersion ?? '—'));
  console.log('  permissions / host        = ' + manifest.permissionsCount + ' / ' + manifest.hostPermissions.length);
  console.log('  background.service_worker = ' + (manifest.background?.serviceWorker ?? '—')
    + ' (' + (manifest.background?.bytes ?? '—') + ' B, type=' + (manifest.background?.type ?? '—') + ')');
  console.log('');
  console.log('[2] 静态 content_scripts（每个 frame/每个 document 都注入）');
  console.log('  条目数 = ' + manifest.contentScripts.entries
    + '；js 文件数 = ' + manifest.contentScripts.jsFiles
    + '；matches 数 = ' + manifest.contentScripts.matchesCount);
  console.log('  run_at = ' + manifest.contentScripts.runAt.join(',')
    + '；all_frames = ' + manifest.contentScripts.allFrames.join(',')
    + '；world = ' + manifest.contentScripts.worlds.join(','));
  for (const f of manifest.contentScripts.files) {
    console.log('   - ' + f.path + '  ' + f.bytes + ' B  run_at=' + f.runAt + ' all_frames=' + f.allFrames + ' world=' + f.world);
  }
  console.log('  静态注入总字节 = ' + manifest.contentScripts.totalBytes + ' B');
  console.log('');
  console.log('[3] injected/page-lib.js（合并产物）');
  console.log('  ' + pageLib.file + ' = ' + pageLib.bytes + ' B；分块 ' + pageLib.partsCount
    + ' 个，分块合计 ' + pageLib.partsSumBytes + ' B；拼接一致 = ' + pageLib.concatMatches);
  console.log('');
  console.log('[4] 按需注入（chrome.scripting.executeScript 的 files:）');
  console.log('  文件数 = ' + onDemandFiles.length + '；按需注入总字节 = ' + onDemandTotalBytes
    + '（相对静态 ' + pct(onDemandTotalBytes, manifest.contentScripts.totalBytes) + '）');
  for (const f of onDemandFiles) {
    console.log('   - ' + f.path + '  ' + f.bytes + ' B  exists=' + f.exists);
    for (const s of f.sites) console.log('       ← ' + s.module + ':' + s.line + '  world=' + (s.world ?? 'ISOLATED'));
  }
  console.log('');
  console.log('[5] 内联函数注入（func:/args:）');
  console.log('  调用点 = ' + injection.inlineFuncSites.length);
  for (const module of report.extension.inlineFuncInjections.modules) console.log('   - ' + module);
  console.log('');
  console.log('[6] chrome.scripting API 使用计数');
  for (const [api, count] of Object.entries(injection.apiUsage)) console.log('  ' + api.padEnd(24) + ' = ' + count);
  console.log('');
  console.log('[7] BSK 0.6.0 参考（可选）');
  if (!report.bsk.refAvailable) {
    console.log('  参考快照不可用：' + report.bsk.refPath + '（跳过）');
  } else {
    console.log('  版本 = ' + (report.bsk.version ?? '—') + '；ref = ' + report.bsk.refPath);
    console.log('  content script entrypoints = ' + report.bsk.entrypoints.length);
    for (const e of report.bsk.entrypoints) {
      console.log('   - ' + e.entry + '  registration=' + e.registration + ' runAt=' + e.runAt
        + ' allFrames=' + e.allFrames + ' matches=' + e.matches.length);
    }
    console.log('  chrome.scripting.registerContentScripts 注册常量 = ' + report.bsk.registeredContentScripts.length);
    for (const r of report.bsk.registeredContentScripts) {
      console.log('   - ' + r.id + '  js=' + r.js.join(',') + ' runAt=' + r.runAt
        + ' allFrames=' + r.allFrames + ' persistAcrossSessions=' + r.persistAcrossSessions);
    }
    console.log('  文件注入调用点 = ' + report.bsk.executeScriptCallSites.length
      + '；内联 func 调用点 = ' + report.bsk.inlineFuncCallSites);
    for (const f of report.bsk.fileInjections) {
      console.log('   - ' + f.path + '  builtArtifact=' + (f.bytesInBuiltArtifact ?? '—') + ' B'
        + (f.builtArtifactHasFile ? '' : '（构建产物无此文件）'));
    }
    if (report.bsk.builtArtifact) {
      const b = report.bsk.builtArtifact;
      console.log('  历史构建产物 ' + b.path + '：version=' + b.version
        + ' content_scripts 条目=' + b.contentScriptEntries + ' js 文件=' + b.jsFiles
        + ' 合计=' + b.jsTotalBytes + ' B（不是 0.6.0 事实，仅作演进对照）');
    }
  }
  console.log('');
  console.log('[8] 基线判定');
  for (const c of checks) {
    console.log('  ' + (c.ok ? 'PASS' : 'FAIL') + '  ' + c.name
      + '  expected=' + JSON.stringify(c.expected) + ' actual=' + JSON.stringify(c.actual));
  }
  console.log('');
  console.log(ok ? '结论：基线一致（PASS）' : '结论：基线漂移（FAIL）');
}

if (opts.check && !ok) process.exit(1);
