#!/usr/bin/env node
/**
 * tools/migration/bsk-extract.mjs
 *
 * WP0.4：从只读快照 `.ref/bsk-0.6.0-src/` 提取 BSK 0.6.0 的**静态事实**，派生写出：
 *   - protocol/bsk0.6/meta.json     协议常量 / 模块规模 / schema 工具面计数 / 交叉校验
 *   - protocol/bsk0.6/catalog.json  方法清单（method.rs 派生）与工具清单（tool_*_params.json 派生）
 *
 * 约束（红线）：
 *   - 只用 Node 内置模块（node:fs / node:path / node:url）；
 *   - 只读 `.ref/`，不把 BSK 源码复制到仓库任何位置，只写派生 JSON；
 *   - 写入范围仅 `protocol/bsk0.6/`。
 *
 * 用法：
 *   node tools/migration/bsk-extract.mjs           # 打印摘要并写出两个 JSON
 *   node tools/migration/bsk-extract.mjs --json    # stdout 输出完整 JSON（同时写出两个文件）
 */

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, '..', '..');
const REF_REL = path.join('.ref', 'bsk-0.6.0-src');
const REF_ROOT = path.join(REPO_ROOT, REF_REL);
const OUT_REL = path.join('protocol', 'bsk0.6');
const OUT_DIR = path.join(REPO_ROOT, OUT_REL);

const GENERATOR = 'tools/migration/bsk-extract.mjs';

/** 任务给定的实测参考值（交叉校验用；不一致必须如实记录，不得掩盖）。 */
const REFERENCE = {
  rustFileCount: 222,
  totalLines: 119161,
  largestFile: { path: 'crates/bsk-cli/src/cli/mcp/tools.rs', bytes: 208371 },
  protocolVersion: '2.0',
  minCompatibleProtocol: '2.0',
  defaultDaemonPort: 52800,
  toolParamsCount: 55,
};

const WARNINGS = [];

function warn(message) {
  WARNINGS.push(message);
  process.stderr.write(`[bsk-extract] WARN: ${message}\n`);
}

function die(message) {
  process.stderr.write(`[bsk-extract] ERROR: ${message}\n`);
  process.exit(1);
}

function relFromRoot(abs) {
  return path.relative(REF_ROOT, abs).split(path.sep).join('/');
}

function refAbs(rel) {
  const abs = path.resolve(REF_ROOT, rel);
  const relCheck = path.relative(REF_ROOT, abs);
  if (relCheck.startsWith('..') || path.isAbsolute(relCheck)) {
    die(`拒绝读取 .ref 之外的路径: ${rel}`);
  }
  return abs;
}

function readRefText(rel) {
  const abs = refAbs(rel);
  try {
    return fs.readFileSync(abs, 'utf8');
  } catch (error) {
    die(`无法读取 ${relFromRoot(abs)}: ${error.message}`);
  }
}

function readRefJson(rel) {
  const text = readRefText(rel);
  try {
    return JSON.parse(text);
  } catch (error) {
    die(`JSON 解析失败 ${rel}: ${error.message}`);
  }
}

/* ------------------------------------------------------------------ */
/* Cargo.toml（workspace 版本 / edition / rust-version）              */
/* ------------------------------------------------------------------ */

function splitTomlSections(text) {
  const sections = new Map();
  let current = '';
  for (const line of text.split(/\r?\n/)) {
    const header = /^\s*\[([^\]]+)\]\s*$/.exec(line);
    if (header) {
      current = header[1].trim();
      if (!sections.has(current)) sections.set(current, []);
      continue;
    }
    if (current) sections.get(current).push(line);
  }
  return sections;
}

function sectionText(sections, name) {
  const lines = sections.get(name);
  return lines ? lines.join('\n') : null;
}

function tomlString(section, key) {
  if (section == null) return null;
  const match = new RegExp(`^\\s*${key}\\s*=\\s*"([^"]*)"`, 'm').exec(section);
  return match ? match[1] : null;
}

function tomlArray(section, key) {
  if (section == null) return null;
  const keyMatch = new RegExp(`^\\s*${key}\\s*=`, 'm').exec(section);
  if (!keyMatch) return null;
  const open = section.indexOf('[', keyMatch.index);
  if (open < 0) return null;
  let depth = 0;
  let close = -1;
  for (let i = open; i < section.length; i += 1) {
    if (section[i] === '[') depth += 1;
    else if (section[i] === ']') {
      depth -= 1;
      if (depth === 0) {
        close = i;
        break;
      }
    }
  }
  if (close < 0) return null;
  const body = section.slice(open + 1, close);
  return [...body.matchAll(/"([^"]*)"/g)].map((m) => m[1]);
}

function parseWorkspace() {
  const text = readRefText('Cargo.toml');
  const sections = splitTomlSections(text);
  const workspace = sectionText(sections, 'workspace');
  const pkg = sectionText(sections, 'workspace.package');
  if (pkg == null) die('Cargo.toml 缺少 [workspace.package]');
  return {
    version: tomlString(pkg, 'version'),
    edition: tomlString(pkg, 'edition'),
    rustVersion: tomlString(pkg, 'rust-version'),
    license: tomlString(pkg, 'license'),
    repository: tomlString(pkg, 'repository'),
    resolver: tomlString(workspace, 'resolver'),
    members: tomlArray(workspace, 'members') ?? [],
    defaultMembers: tomlArray(workspace, 'default-members') ?? [],
  };
}

/* ------------------------------------------------------------------ */
/* 协议常量（crates/bsk-protocol/src/catalog.rs）                      */
/* ------------------------------------------------------------------ */

function parseConst(raw) {
  const value = raw.trim().replace(/^\(|\)$/g, '').trim();
  const str = /^"([^"]*)"$/.exec(value);
  if (str) return str[1];
  const num = /^(-?\d+)(?:_[A-Za-z0-9]+)?$/.exec(value);
  if (num) return Number(num[1]);
  return value;
}

function parseProtocolConstants() {
  const rel = 'crates/bsk-protocol/src/catalog.rs';
  const text = readRefText(rel);
  const constants = {};
  const re = /pub const ([A-Z][A-Z0-9_]*)\s*:\s*[^=;]+?=\s*([^;]+);/g;
  let match;
  while ((match = re.exec(text))) {
    constants[match[1]] = parseConst(match[2]);
  }
  const required = [
    'PROTOCOL_VERSION',
    'MIN_COMPATIBLE_PROTOCOL',
    'DEFAULT_DAEMON_PORT',
    'DEFAULT_DAEMON_WS_URL',
  ];
  for (const key of required) {
    if (!(key in constants)) die(`${rel} 中未找到常量 ${key}`);
  }
  return { source: rel, constants };
}

/* ------------------------------------------------------------------ */
/* Rust 规模统计（.rs 文件数 / 行数 / 字节 / 最大文件）                 */
/* ------------------------------------------------------------------ */

function walkFiles(dir, predicate, out = []) {
  const entries = fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) =>
    a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
  );
  for (const entry of entries) {
    const abs = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === 'target' || entry.name === '.git') continue;
      walkFiles(abs, predicate, out);
    } else if (entry.isFile() && predicate(abs)) {
      out.push(abs);
    }
  }
  return out;
}

function countLines(text) {
  if (text.length === 0) return { physical: 0, nonBlank: 0 };
  const newlines = (text.match(/\n/g) ?? []).length;
  const physical = newlines + (text.endsWith('\n') ? 0 : 1);
  const lines = text.split('\n');
  if (lines[lines.length - 1] === '') lines.pop();
  let nonBlank = 0;
  for (const line of lines) if (line.trim() !== '') nonBlank += 1;
  return { physical, nonBlank };
}

function collectRustStats() {
  const files = walkFiles(REF_ROOT, (abs) => abs.endsWith('.rs'));
  const records = [];
  let bytes = 0;
  let physical = 0;
  let nonBlank = 0;
  const byCrate = new Map();

  for (const abs of files) {
    const rel = relFromRoot(abs);
    const text = fs.readFileSync(abs, 'utf8');
    const size = fs.statSync(abs).size;
    const lines = countLines(text);
    records.push({ path: rel, bytes: size, lines: lines.physical, nonBlankLines: lines.nonBlank });
    bytes += size;
    physical += lines.physical;
    nonBlank += lines.nonBlank;

    const segments = rel.split('/');
    const scope = segments[0] === 'crates' && segments.length > 1 ? `crates/${segments[1]}` : 'other';
    const crate = byCrate.get(scope) ?? { files: 0, bytes: 0, physicalLines: 0, nonBlankLines: 0 };
    crate.files += 1;
    crate.bytes += size;
    crate.physicalLines += lines.physical;
    crate.nonBlankLines += lines.nonBlank;
    byCrate.set(scope, crate);
  }

  records.sort((a, b) => b.bytes - a.bytes || (a.path < b.path ? -1 : 1));
  const largest = records.slice(0, 10);

  return {
    fileCount: files.length,
    bytes,
    totalLines: nonBlank, // 与计划文档“Rust 代码行数”口径对齐：非空行
    physicalLines: physical,
    countingRule:
      'totalLines = 非空行（对每行做 trim 后非空计数）；physicalLines = 物理行数（\\n 计数，末行无换行时 +1）；bytes = UTF-8 文件字节数之和',
    largestFiles: largest.map((r) => ({ path: r.path, bytes: r.bytes })),
    largestFile: largest[0] ? { path: largest[0].path, bytes: largest[0].bytes } : null,
    byCrate: Object.fromEntries(
      [...byCrate.entries()].sort((a, b) => (a[0] < b[0] ? -1 : 1)),
    ),
  };
}

/* ------------------------------------------------------------------ */
/* 方法清单（crates/bsk-protocol/src/method.rs）                       */
/* ------------------------------------------------------------------ */

const METHOD_ENTRY_RE = /^\s*(\w+)\s*=>\s*\(\s*"([^"]+)"\s*,\s*([A-Za-z0-9_]+)\s*,\s*([A-Za-z0-9_]+)\s*\)/gm;

function parseMethods(text, rel) {
  const start = text.indexOf('methods! {');
  if (start < 0) die(`${rel} 中未找到 methods! 宏块`);
  let end = text.indexOf('fn parse_debug_action', start);
  if (end < 0) end = text.indexOf('\n}\n', start);
  if (end < 0) die(`${rel} 中未找到 methods! 宏块结束位置`);

  const block = text.slice(start, end);
  const methods = [];
  const seen = new Set();
  let match;
  METHOD_ENTRY_RE.lastIndex = 0;
  while ((match = METHOD_ENTRY_RE.exec(block))) {
    const [, variant, wire, params, result] = match;
    if (seen.has(wire)) die(`${rel} 中方法 "${wire}" 重复声明`);
    seen.add(wire);
    methods.push({ name: wire, variant, paramsType: params, resultType: result });
  }
  if (methods.length === 0) die(`${rel} 中未解析出任何方法`);
  return methods;
}

/** 提取 `Self::X => method_spec!( ... )` 的参数体，含括号/字符串平衡。 */
function extractSpecArms(text, rel) {
  const start = text.indexOf('impl Method {');
  if (start < 0) die(`${rel} 中未找到 impl Method 块`);
  let end = text.indexOf('#[cfg(test)]', start);
  if (end < 0) end = text.length;
  const block = text.slice(start, end);
  const re = /Self::(\w+)\s*=>\s*method_spec!\(/g;

  const arms = [];
  let match;
  while ((match = re.exec(block))) {
    const open = block.indexOf('(', re.lastIndex - 1);
    let depth = 0;
    let inString = false;
    let close = -1;
    for (let i = open; i < block.length; i += 1) {
      const ch = block[i];
      if (inString) {
        if (ch === '\\') i += 1;
        else if (ch === '"') inString = false;
        continue;
      }
      if (ch === '"') inString = true;
      else if (ch === '(') depth += 1;
      else if (ch === ')') {
        depth -= 1;
        if (depth === 0) {
          close = i;
          break;
        }
      }
    }
    if (close < 0) die(`${rel} 中 method_spec! 括号不平衡（${match[1]}）`);
    arms.push({ variant: match[1], body: block.slice(open + 1, close) });
    re.lastIndex = close + 1;
  }
  if (arms.length === 0) die(`${rel} 中未解析出任何 MethodSpec`);
  return arms;
}

function identField(body, key) {
  const match = new RegExp(`\\b${key}:\\s*([A-Za-z_][A-Za-z0-9_]*)`).exec(body);
  return match ? match[1] : null;
}

function boolField(body, key) {
  const match = new RegExp(`\\b${key}:\\s*(true|false)\\b`).exec(body);
  return match ? match[1] === 'true' : null;
}

function auditKeyField(body) {
  const match = /\baudit_key:\s*(?:Some\("([^"]*)"\)|None)/.exec(body);
  if (!match) return { found: false, value: null };
  return { found: true, value: match[1] ?? null };
}

function recipeField(body) {
  const match = /\brecipe:\s*([A-Za-z_][A-Za-z0-9_]*)(?:\s*\{([^}]*)\})?/.exec(body);
  if (!match) return { found: false, value: null };
  const variant = match[1];
  const inner = match[2] ?? '';
  const value = { variant };
  const action = /action:\s*"([^"]*)"/.exec(inner);
  const reason = /reason:\s*"([^"]*)"/.exec(inner);
  if (action) value.action = action[1];
  if (reason) value.reason = reason[1];
  return { found: true, value };
}

function parseSpec(arm, rel) {
  const body = arm.body;
  const audit = auditKeyField(body);
  const recipe = recipeField(body);
  if (!audit.found) die(`${rel} 中 ${arm.variant} 缺少 audit_key`);
  if (!recipe.found) die(`${rel} 中 ${arm.variant} 缺少 recipe`);

  const spec = {
    owner: identField(body, 'owner'),
    effect: identField(body, 'effect'),
    action_metadata: identField(body, 'action_metadata'),
    deadline: identField(body, 'deadline'),
    response_grace: boolField(body, 'response_grace'),
    cancel_at_deadline: boolField(body, 'cancel_at_deadline'),
    outcome: identField(body, 'outcome'),
    wal_tracking: identField(body, 'wal'),
    dialog_gate: identField(body, 'dialog'),
    queue_mode: identField(body, 'queue'),
    implicit_session: identField(body, 'implicit_session'),
    auto_inject_context: identField(body, 'auto_inject'),
    tab_transition: boolField(body, 'tab_transition'),
    remote_allowed: boolField(body, 'remote_allowed'),
    background: identField(body, 'background'),
    resume_control: identField(body, 'resume'),
    opens_tabs: boolField(body, 'opens_tabs'),
    auto_borrow_write: boolField(body, 'auto_borrow_write'),
    cooperation: identField(body, 'cooperation'),
    dom_targeted: boolField(body, 'dom_targeted'),
    bootstrap_allowed: boolField(body, 'bootstrap'),
    debug_evidence: identField(body, 'debug_evidence'),
    audit_key: audit.value,
    recipe_step: recipe.value,
  };

  // audit_key / recipe_step 允许为 null（None），其“是否存在该字段”已单独校验
  const missing = Object.entries(spec)
    .filter(([key, value]) => value === null && key !== 'audit_key' && key !== 'recipe_step')
    .map(([key]) => key);
  if (missing.length > 0) die(`${rel} 中 ${arm.variant} 的 MethodSpec 字段解析失败: ${missing.join(', ')}`);
  return spec;
}

function collectMethods() {
  const rel = 'crates/bsk-protocol/src/method.rs';
  const text = readRefText(rel);
  const methods = parseMethods(text, rel);
  const arms = extractSpecArms(text, rel);

  const armByVariant = new Map();
  for (const arm of arms) {
    if (armByVariant.has(arm.variant)) die(`${rel} 中 MethodSpec 分支重复: ${arm.variant}`);
    armByVariant.set(arm.variant, arm);
  }
  const methodVariants = new Set(methods.map((m) => m.variant));
  const missingSpec = methods.filter((m) => !armByVariant.has(m.variant));
  const extraSpec = [...armByVariant.keys()].filter((variant) => !methodVariants.has(variant));
  if (missingSpec.length > 0) {
    die(`${rel} 中以下方法缺少 MethodSpec: ${missingSpec.map((m) => m.name).join(', ')}`);
  }
  if (extraSpec.length > 0) {
    die(`${rel} 中以下 MethodSpec 没有对应方法: ${extraSpec.join(', ')}`);
  }

  return methods.map((method) => ({
    ...method,
    spec: parseSpec(armByVariant.get(method.variant), rel),
  }));
}

/* ------------------------------------------------------------------ */
/* 工具清单（crates/bsk-protocol/schema/tool_*_params.json）           */
/* ------------------------------------------------------------------ */

function collectSchemas(methods) {
  const dirRel = 'crates/bsk-protocol/schema';
  const dirAbs = refAbs(dirRel);
  let entries;
  try {
    entries = fs.readdirSync(dirAbs, { withFileTypes: true });
  } catch (error) {
    die(`无法读取 ${dirRel}: ${error.message}`);
  }

  const files = entries
    .filter((entry) => entry.isFile())
    .map((entry) => entry.name)
    .sort();

  const methodNames = new Set(methods.map((m) => m.name));
  const tools = [];
  let bytes = 0;

  for (const file of files) {
    if (file.endsWith('.json')) bytes += fs.statSync(path.join(dirAbs, file)).size;
    if (!/^tool_.*_params\.json$/.test(file)) continue;
    const name = file.replace(/^tool_/, '').replace(/_params\.json$/, '');
    const schema = readRefJson(`${dirRel}/${file}`);
    const wire = `tool.${name}`;
    const matched = methodNames.has(wire);
    tools.push({
      name,
      method: matched ? wire : null,
      kind: matched ? 'method' : 'shared_params_type',
      schema_file: file,
      schema_title: typeof schema.title === 'string' ? schema.title : null,
      bytes: fs.statSync(path.join(dirAbs, file)).size,
    });
  }

  return {
    dir: dirRel,
    fileCount: files.length,
    bytes,
    toolParamsCount: tools.length,
    toolResultCount: files.filter((file) => /^tool_.*_result\.json$/.test(file)).length,
    tools,
  };
}

/* ------------------------------------------------------------------ */
/* 输出                                                               */
/* ------------------------------------------------------------------ */

function buildMeta({ workspace, protocol, rust, schema }) {
  const crossCheckItems = [
    {
      id: 'rust.fileCount',
      expected: REFERENCE.rustFileCount,
      actual: rust.fileCount,
      match: rust.fileCount === REFERENCE.rustFileCount,
    },
    {
      id: 'rust.totalLines',
      expected: REFERENCE.totalLines,
      actual: rust.totalLines,
      match: rust.totalLines === REFERENCE.totalLines,
      note:
        rust.totalLines === REFERENCE.totalLines
          ? undefined
          : `非空行口径实测 ${rust.totalLines}，参考值 ${REFERENCE.totalLines}，差 ${rust.totalLines - REFERENCE.totalLines} 行；物理行数 ${rust.physicalLines}（口径见 rust.countingRule）。以实测为准，参考值疑来自略有差异的快照或计数口径。`,
    },
    {
      id: 'rust.largestFile.path',
      expected: REFERENCE.largestFile.path,
      actual: rust.largestFile?.path ?? null,
      match: (rust.largestFile?.path ?? null) === REFERENCE.largestFile.path,
    },
    {
      id: 'rust.largestFile.bytes',
      expected: REFERENCE.largestFile.bytes,
      actual: rust.largestFile?.bytes ?? null,
      match: (rust.largestFile?.bytes ?? null) === REFERENCE.largestFile.bytes,
    },
    {
      id: 'protocol.PROTOCOL_VERSION',
      expected: REFERENCE.protocolVersion,
      actual: protocol.constants.PROTOCOL_VERSION,
      match: protocol.constants.PROTOCOL_VERSION === REFERENCE.protocolVersion,
    },
    {
      id: 'protocol.MIN_COMPATIBLE_PROTOCOL',
      expected: REFERENCE.minCompatibleProtocol,
      actual: protocol.constants.MIN_COMPATIBLE_PROTOCOL,
      match: protocol.constants.MIN_COMPATIBLE_PROTOCOL === REFERENCE.minCompatibleProtocol,
    },
    {
      id: 'protocol.DEFAULT_DAEMON_PORT',
      expected: REFERENCE.defaultDaemonPort,
      actual: protocol.constants.DEFAULT_DAEMON_PORT,
      match: protocol.constants.DEFAULT_DAEMON_PORT === REFERENCE.defaultDaemonPort,
    },
    {
      id: 'schema.toolParamsCount',
      expected: REFERENCE.toolParamsCount,
      actual: schema.toolParamsCount,
      match: schema.toolParamsCount === REFERENCE.toolParamsCount,
    },
  ].map((item) => (item.note ? item : { ...item, note: undefined }));
  // 清理 undefined，保持 JSON 稳定
  for (const item of crossCheckItems) if (item.note === undefined) delete item.note;

  const mismatches = crossCheckItems.filter((item) => !item.match);

  const methodRs = rust.largestFiles.find((f) => f.path === 'crates/bsk-protocol/src/method.rs');
  const documentedDrift = [
    {
      source: 'docs/RUST-MIGRATION-PHASE0-PLAN.md §1.3',
      claim: 'schema 目录 180+ 个 schema 文件',
      actual: schema.fileCount,
      match: schema.fileCount >= 180,
      note: `实测 schema 目录 ${schema.fileCount} 个文件（其中 tool_*_params.json ${schema.toolParamsCount} 个）。文档“180+”与实测不符，以实测为准。`,
    },
    {
      source: 'docs/RUST-MIGRATION-PHASE0-PLAN.md §1.3',
      claim: 'method.rs = 92,416 字节',
      actual: methodRs ? methodRs.bytes : null,
      match: methodRs ? methodRs.bytes === 92416 : false,
    },
  ];

  return {
    schema_version: 1,
    generator: GENERATOR,
    source: {
      ref: './.ref/bsk-0.6.0-src',
      snapshot: 'BSK 0.6.0 源码快照（只读输入，不复制源码进仓库）',
      language: 'rust',
    },
    workspace,
    protocol: {
      source: protocol.source,
      ...protocol.constants,
    },
    rust,
    schema,
    cross_check: {
      reference: REFERENCE,
      items: crossCheckItems,
      all_match: mismatches.length === 0,
      mismatch_count: mismatches.length,
      mismatches,
    },
    documented_drift: documentedDrift,
    warnings: [...WARNINGS],
  };
}

function groupCount(methods, pick) {
  const counts = {};
  for (const method of methods) {
    const key = pick(method);
    counts[key] = (counts[key] ?? 0) + 1;
  }
  return Object.fromEntries(Object.entries(counts).sort((a, b) => (a[0] < b[0] ? -1 : 1)));
}

function buildCatalog({ protocol, methods, schema }) {
  const toolMethods = methods.filter((method) => method.name.startsWith('tool.'));
  const schemaTools = schema.tools;
  const schemaToolNames = new Set(schemaTools.filter((tool) => tool.method).map((tool) => tool.method));
  const toolSchemaOnly = schemaTools.filter((tool) => !tool.method).map((tool) => tool.schema_file);
  const toolMethodsWithoutSchema = toolMethods.filter((method) => !schemaToolNames.has(method.name));

  const counts = {
    methods: methods.length,
    toolMethods: toolMethods.length,
    methodsByOwner: groupCount(methods, (method) => method.spec.owner),
    methodsByEffect: groupCount(methods, (method) => method.spec.effect),
    tools: schemaTools.length,
    toolsWithMethod: schemaTools.filter((tool) => tool.method).length,
    toolsSharedParamsTypes: schemaTools.filter((tool) => !tool.method).length,
    toolMethodsWithoutSchema: toolMethodsWithoutSchema.length,
  };

  return {
    schema_version: 1,
    generator: GENERATOR,
    source: {
      methods: 'crates/bsk-protocol/src/method.rs（methods! 宏 + Method::spec 的 MethodSpec 表）',
      tools: 'crates/bsk-protocol/schema/tool_*_params.json',
      ref: './.ref/bsk-0.6.0-src',
    },
    protocol: {
      PROTOCOL_VERSION: protocol.constants.PROTOCOL_VERSION,
      MIN_COMPATIBLE_PROTOCOL: protocol.constants.MIN_COMPATIBLE_PROTOCOL,
      DEFAULT_DAEMON_PORT: protocol.constants.DEFAULT_DAEMON_PORT,
    },
    methods,
    tools: schemaTools,
    counts,
    cross_check: {
      toolParamsCount: {
        expected: REFERENCE.toolParamsCount,
        actual: schemaTools.length,
        match: schemaTools.length === REFERENCE.toolParamsCount,
      },
      methodsCount: methods.length,
      toolMethodsCount: toolMethods.length,
      methodsWithoutSpec: 0,
      toolSchemaWithoutMethod: toolSchemaOnly,
      toolMethodsWithoutOwnSchemaFile: toolMethodsWithoutSchema.map((method) => method.name),
    },
    warnings: [...WARNINGS],
  };
}

function assertWriteScope() {
  const rel = path.relative(REPO_ROOT, OUT_DIR);
  if (rel.startsWith('..') || path.isAbsolute(rel)) die(`输出目录越界: ${OUT_DIR}`);
}

/**
 * 输出保持**字节确定性**：不写时间戳等易变字段，重复运行产物完全一致，
 * 便于 downstream 漂移门禁按 sha256 比对。
 */
function writeJson(fileName, value) {
  const abs = path.join(OUT_DIR, fileName);
  const text = `${JSON.stringify(value, null, 2)}\n`;
  fs.writeFileSync(abs, text, 'utf8');
  return { rel: `${OUT_REL.replace(/\\/g, '/')}/${fileName}`, bytes: Buffer.byteLength(text, 'utf8') };
}

/* ------------------------------------------------------------------ */
/* main                                                               */
/* ------------------------------------------------------------------ */

function main() {
  const argv = process.argv.slice(2);
  const unknown = argv.filter((arg) => arg !== '--json');
  if (unknown.length > 0) die(`未知参数: ${unknown.join(' ')}（支持：--json）`);

  if (!fs.existsSync(REF_ROOT)) {
    die(`缺少输入快照 ${REF_REL}（相对仓库根 ${REPO_ROOT}）`);
  }

  const workspace = parseWorkspace();
  const protocol = parseProtocolConstants();
  const rust = collectRustStats();
  const methods = collectMethods();
  const schema = collectSchemas(methods);

  // 快照一致性防止“新快照下静默解析到旧形状”
  if (rust.fileCount !== REFERENCE.rustFileCount) {
    warn(`.rs 文件数 ${rust.fileCount} 与参考值 ${REFERENCE.rustFileCount} 不同，可能不是同一快照`);
  }

  assertWriteScope();
  fs.mkdirSync(OUT_DIR, { recursive: true });

  const meta = buildMeta({ workspace, protocol, rust, schema });
  const catalog = buildCatalog({ protocol, methods, schema });

  const written = [writeJson('meta.json', meta), writeJson('catalog.json', catalog)];

  const result = { meta, catalog };

  if (argv.includes('--json')) {
    process.stdout.write(`${JSON.stringify(result, null, 2)}\n`);
  } else {
    const out = [];
    out.push(`[bsk-extract] source: ${REF_REL}`);
    out.push(
      `[bsk-extract] workspace: version=${workspace.version} edition=${workspace.edition} rust-version=${workspace.rustVersion}`,
    );
    out.push(
      `[bsk-extract] protocol: PROTOCOL_VERSION=${protocol.constants.PROTOCOL_VERSION} MIN_COMPATIBLE_PROTOCOL=${protocol.constants.MIN_COMPATIBLE_PROTOCOL} DEFAULT_DAEMON_PORT=${protocol.constants.DEFAULT_DAEMON_PORT}`,
    );
    out.push(
      `[bsk-extract] rust: files=${rust.fileCount} totalLines(non-blank)=${rust.totalLines} physicalLines=${rust.physicalLines} bytes=${rust.bytes} largest=${rust.largestFile.path} (${rust.largestFile.bytes}B)`,
    );
    out.push(
      `[bsk-extract] schema: files=${schema.fileCount} bytes=${schema.bytes} tool_*_params.json=${schema.toolParamsCount} tool_*_result.json=${schema.toolResultCount}`,
    );
    out.push(
      `[bsk-extract] catalog: methods=${catalog.counts.methods} (tool.*=${catalog.counts.toolMethods}) tools=${catalog.counts.tools}`,
    );
    for (const file of written) out.push(`[bsk-extract] wrote ${file.rel} (${file.bytes} bytes)`);
    const check = meta.cross_check;
    out.push(
      `[bsk-extract] cross-check: ${check.items.length - check.mismatch_count}/${check.items.length} matched` +
        (check.mismatch_count > 0
          ? `, mismatch: ${check.mismatches.map((item) => `${item.id}(expected=${item.expected}, actual=${item.actual})`).join('; ')}`
          : ''),
    );
    if (meta.documented_drift.some((item) => !item.match)) {
      out.push(
        `[bsk-extract] documented-drift: ${meta.documented_drift
          .filter((item) => !item.match)
          .map((item) => `${item.claim} -> 实测 ${item.actual}`)
          .join('; ')}`,
      );
    }
    process.stdout.write(`${out.join('\n')}\n`);
  }

  process.exit(0);
}

main();
