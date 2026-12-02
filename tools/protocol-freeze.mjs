#!/usr/bin/env node
// tools/protocol-freeze.mjs —— Phase 0 / WP0.2 契约冻结生成器与漂移门禁。
//
// 依赖方向（单向，不得反向）：
//   lib/method-catalog.mjs / mcp/tool-methods.mjs / lib/error-codes.mjs
//     → tools/protocol-freeze.mjs（只读单一源）
//       → protocol/{methods,tools,errors,features}.json + manifest.json
//
// protocol/ 下的 JSON 一律由本脚本生成，禁止手写；本脚本也不被运行时代码 import。
//
// 用法：
//   node tools/protocol-freeze.mjs           生成 protocol/*.json
//   node tools/protocol-freeze.mjs --check   重新生成并与磁盘逐字节比较，漂移 exit 1
//
// 逐字节可复现口径：UTF-8、2 空格缩进、LF 换行、文件末尾单个换行、对象键递归稳定排序。
// manifest.generatedAt 是唯一允许的时间戳；--check 复用磁盘 manifest 里的 generatedAt
// 再逐字节比较，因此时间戳不会造成假漂移，而其他任何字节差异都会被判定为漂移。

import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ROOT = resolve(HERE, '..');
const PROTOCOL_DIR = join(ROOT, 'protocol');
const GENERATOR = 'tools/protocol-freeze.mjs';
const SCHEMA_VERSION = 1;

// 冻结口径的硬计数：契约被冻结在这五个数字上。
// 源文件合法演进导致计数变化时，必须显式修改这里并重新生成，否则生成和校验都会失败
// （不允许静默放过契约变化，也不允许为了让门禁变绿而放宽）。
const EXPECTED_COUNTS = Object.freeze({
  aliases: 27,
  errorCodes: 161,
  features: 15,
  methods: 165,
  tools: 100,
});

// 单一源文件清单；sha256 写进 manifest.sources。
const SOURCE_FILES = Object.freeze([
  'lib/error-codes.mjs',
  'lib/method-catalog.mjs',
  'mcp/tool-methods.mjs',
]);

// 生成物清单（manifest.json 自身不入 artifacts，避免自引用哈希）。
const CONTRACT_FILES = Object.freeze([
  'errors.json',
  'features.json',
  'methods.json',
  'tools.json',
]);

const USAGE = [
  '用法：',
  '  node tools/protocol-freeze.mjs           生成 protocol/*.json（from 单一源）',
  '  node tools/protocol-freeze.mjs --check   逐字节校验协议契约，漂移 exit 1',
].join('\n');

const compareStrings = (a, b) => (a < b ? -1 : a > b ? 1 : 0);

/** 递归稳定排序对象键；数组保持原顺序（目录/工具/错误码的声明顺序本身是语义）。 */
function stabilize(value) {
  if (Array.isArray(value)) return value.map(stabilize);
  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.keys(value).sort(compareStrings).map((key) => [key, stabilize(value[key])]),
    );
  }
  return value;
}

/** 统一渲染器：2 空格缩进 + LF + 末尾换行，保证逐字节可复现。 */
function renderJson(value) {
  return `${JSON.stringify(stabilize(value), null, 2)}\n`;
}

function sha256Bytes(bytes) {
  return createHash('sha256').update(bytes).digest('hex');
}

function sha256Text(text) {
  return sha256Bytes(Buffer.from(text, 'utf8'));
}

function readSourceFile(relPath) {
  const abs = join(ROOT, relPath);
  if (!existsSync(abs)) throw new Error(`单一源缺失：${relPath}`);
  return readFileSync(abs);
}

async function loadModule(relPath) {
  const abs = join(ROOT, relPath);
  if (!existsSync(abs)) throw new Error(`单一源缺失：${relPath}`);
  return import(pathToFileURL(abs).href);
}

/** 取磁盘 manifest 的 generatedAt，供 --check 归一化时间戳。 */
function readDiskGeneratedAt() {
  const abs = join(PROTOCOL_DIR, 'manifest.json');
  if (!existsSync(abs)) return null;
  try {
    const parsed = JSON.parse(readFileSync(abs, 'utf8'));
    return typeof parsed.generatedAt === 'string' && parsed.generatedAt ? parsed.generatedAt : null;
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// 1. 读取单一源
// ---------------------------------------------------------------------------
const catalog = await loadModule('lib/method-catalog.mjs');
const toolModule = await loadModule('mcp/tool-methods.mjs');
const errorModule = await loadModule('lib/error-codes.mjs');

const methodNames = [...catalog.METHOD_NAMES];
const methodCount = catalog.METHOD_COUNT;
const effectTable = catalog.METHOD_EFFECT_TABLE;
const ownerTable = catalog.METHOD_OWNER_TABLE;
const methodFeature = catalog.METHOD_FEATURE;
const methodFeatureFloor = catalog.METHOD_FEATURE_FLOOR;
const idempotentTable = catalog.METHOD_IDEMPOTENT;
const stateTable = catalog.METHOD_STATE;
const featureNames = [...catalog.FEATURE_NAMES];
const featureFloors = catalog.FEATURE_FLOORS;
const toolMethods = toolModule.TOOL_METHODS;
const errorCodeList = errorModule.ERROR_CODE_LIST;
const errorAliases = errorModule.ERROR_CODE_ALIASES;
const errorRecovery = errorModule.ERROR_RECOVERY;
const errorCodeSet = errorModule.ERROR_CODE_SET;

// ---------------------------------------------------------------------------
// 2. 单一源自洽校验：表之间必须互相覆盖，任何不一致都拒绝生成
// ---------------------------------------------------------------------------
const problems = [];

if (typeof methodCount !== 'number' || methodCount !== methodNames.length) {
  problems.push(`METHOD_COUNT=${methodCount} 与 METHOD_NAMES.length=${methodNames.length} 不一致`);
}
for (const [label, table] of [
  ['METHOD_EFFECT_TABLE', effectTable],
  ['METHOD_OWNER_TABLE', ownerTable],
  ['METHOD_IDEMPOTENT', idempotentTable],
  ['METHOD_STATE', stateTable],
]) {
  const keys = Object.keys(table || {});
  if (keys.length !== methodNames.length) {
    problems.push(`${label} 键数 ${keys.length} ≠ 方法数 ${methodNames.length}`);
  }
}
for (const name of methodNames) {
  for (const [label, table] of [
    ['METHOD_EFFECT_TABLE', effectTable],
    ['METHOD_OWNER_TABLE', ownerTable],
    ['METHOD_IDEMPOTENT', idempotentTable],
    ['METHOD_STATE', stateTable],
  ]) {
    if (!table || !(name in table)) problems.push(`${label} 缺少方法 ${name}`);
  }
  if (typeof idempotentTable?.[name] !== 'boolean') {
    problems.push(`METHOD_IDEMPOTENT[${name}] 不是布尔值`);
  }
}
for (const [name, feature] of Object.entries(methodFeature || {})) {
  if (!methodNames.includes(name)) problems.push(`METHOD_FEATURE 引用了目录外方法 ${name}`);
  if (!featureNames.includes(feature)) problems.push(`METHOD_FEATURE[${name}] 指向未知 feature ${feature}`);
}
for (const name of Object.keys(methodFeatureFloor || {})) {
  if (!(name in (methodFeature || {}))) {
    problems.push(`METHOD_FEATURE_FLOOR 含无方法级门的方法 ${name}`);
  }
}
for (const name of featureNames) {
  if (typeof featureFloors?.[name] !== 'string' || !featureFloors[name]) {
    problems.push(`FEATURE_FLOORS 缺少 feature ${name} 的 floor`);
  }
}
const toolNames = Object.keys(toolMethods || {}).sort(compareStrings);
for (const toolName of toolNames) {
  const mapped = toolMethods[toolName];
  if (!Array.isArray(mapped)) problems.push(`TOOL_METHODS[${toolName}] 不是数组`);
  else if (mapped.some((method) => typeof method !== 'string' || !method)) {
    problems.push(`TOOL_METHODS[${toolName}] 含非法方法名`);
  }
}
const aliasNames = Object.keys(errorAliases || {}).sort(compareStrings);
for (const alias of aliasNames) {
  const target = errorAliases[alias];
  if (!errorCodeSet || !errorCodeSet.has(target)) {
    problems.push(`ERROR_CODE_ALIASES[${alias}] 指向未知错误码 ${target}`);
  }
}
for (const code of errorCodeList || []) {
  if (typeof code !== 'string' || !code) problems.push('ERROR_CODE_LIST 含非法项');
}

if (problems.length > 0) {
  console.error('protocol-freeze: 单一源自洽校验失败（拒绝生成契约）：');
  for (const problem of problems) console.error(`  - ${problem}`);
  process.exitCode = 1;
}

// ---------------------------------------------------------------------------
// 3. 组装契约数据（全部从单一源派生，无手写清单）
// ---------------------------------------------------------------------------
const methodRows = methodNames.map((name) => ({
  name,
  owner: ownerTable[name],
  effect: effectTable[name],
  feature: methodFeature?.[name] ?? null,
  floor: methodFeatureFloor?.[name] ?? null,
  idempotent: Boolean(idempotentTable?.[name]),
  state: stateTable?.[name] ?? null,
}));

const ownerCounts = { instance: 0, local: 0, session: 0 };
for (const row of methodRows) {
  if (row.owner in ownerCounts) ownerCounts[row.owner] += 1;
}
const idempotentCount = methodRows.filter((row) => row.idempotent).length;

const methodsPayload = {
  schemaVersion: SCHEMA_VERSION,
  protocolCurrent: catalog.PROTOCOL_CURRENT,
  minCompatible: catalog.MIN_COMPATIBLE_PROTOCOL,
  protocolBaseline: catalog.PROTOCOL_BASELINE,
  count: methodRows.length,
  idempotentCount,
  ownerCounts,
  methodNames,
  effectTable,
  ownerTable,
  featureTable: methodFeature,
  featureFloorTable: methodFeatureFloor,
  idempotentTable,
  methods: methodRows,
};

const mappedMethods = new Set();
const methodToTools = {};
for (const toolName of toolNames) {
  for (const method of toolMethods[toolName]) {
    mappedMethods.add(method);
    (methodToTools[method] ||= []).push(toolName);
  }
}
for (const method of Object.keys(methodToTools)) {
  methodToTools[method] = [...new Set(methodToTools[method])].sort(compareStrings);
}
const methodsNotInCatalog = [...mappedMethods].filter((method) => !methodNames.includes(method)).sort(compareStrings);
for (const method of Object.keys(methodToTools)) {
  methodToTools[method].sort(compareStrings);
}

const toolsPayload = {
  schemaVersion: SCHEMA_VERSION,
  count: toolNames.length,
  toolNames,
  mappedMethodCount: mappedMethods.size,
  methodsNotInCatalog,
  methodToTools,
  tools: toolNames.map((name) => ({ name, methods: [...toolMethods[name]] })),
};

const recoveryNames = Object.keys(errorRecovery || {}).sort(compareStrings);
const recoveryCount = recoveryNames.length;

const errorsPayload = {
  schemaVersion: SCHEMA_VERSION,
  codeCount: errorCodeList.length,
  aliasCount: aliasNames.length,
  recoveryCount,
  codes: [...errorCodeList],
  aliases: errorAliases,
  recovery: errorRecovery,
};

const featuresPayload = {
  schemaVersion: SCHEMA_VERSION,
  count: featureNames.length,
  featureNames,
  floors: featureFloors,
  methodFeature,
  methodFeatureFloor,
  features: featureNames.map((name) => ({ name, floor: featureFloors[name] ?? null })),
};

// ---------------------------------------------------------------------------
// 4. 文档漂移登记：文档说法 vs 本次实测值（实测值全部来自单一源，不手写）
// ---------------------------------------------------------------------------
const driftEntries = [
  {
    id: 'drift-01-method-count-172',
    doc: 'docs/RUST-MIGRATION-PLAN.md',
    locator: 'L103, L277',
    claim: '172 方法（原文：“冻结 protocol/ schema 与 172 方法/95 工具映射”）',
    measured: `methods=${methodNames.length}（METHOD_COUNT=${methodCount}，METHOD_NAMES=${catalog.METHOD_NAMES.length}，CATALOG_BY_METHOD=${Object.keys(catalog.CATALOG_BY_METHOD).length}）`,
    verdict: 'documented-stale',
    remediation:
      '契约以 lib/method-catalog.mjs 实测 165 为唯一口径；172 疑为含 alias/legacy 的旧口径，不得用于冻结。docs/RUST-MIGRATION-PLAN.md 由 lead 修订，WP0.2 对该文档只读。',
  },
  {
    id: 'drift-02-wire-version-1.9',
    doc: 'docs/BSK-0.6-ALIGNMENT.md',
    locator: 'L28',
    claim:
      '“BridgeDeck 当前 wire version 为 1.9”（并据此认为直接 bump 到 2.0 是破坏性变更）',
    measured: `PROTOCOL_CURRENT=${catalog.PROTOCOL_CURRENT}，MIN_COMPATIBLE_PROTOCOL=${catalog.MIN_COMPATIBLE_PROTOCOL}，PROTOCOL_BASELINE=${catalog.PROTOCOL_BASELINE}`,
    verdict: 'documented-stale',
    remediation:
      '兼容矩阵按 2.0 重算；1.9 只是兼容基线（PROTOCOL_BASELINE），不是当前 wire version。BSK-0.6-ALIGNMENT §协议 2.0 的“未 bump”结论作废，文档由 lead 修订。',
  },
  {
    id: 'drift-03-error-codes-158',
    doc: 'crates/bridge-cli/README.md',
    locator: 'L14, L77, L106, L107',
    claim: '158 码 + 48 条恢复建议',
    measured: `ERROR_CODE_LIST=${errorCodeList.length}，ERROR_CODE_ALIASES=${aliasNames.length}，ERROR_RECOVERY=${recoveryCount}`,
    verdict: 'documented-stale',
    remediation:
      'crates/bridge-cli/src/generated/error_codes.rs 为旧快照，需按本契约重新生成；README 应改为 161 码 + 27 alias + 51 条恢复建议。该 crate 在 Phase 0 只读，本 WP 只登记漂移、不修改。',
  },
  {
    id: 'drift-04-feature-floors-9',
    doc: 'crates/bridge-cli/README.md',
    locator: 'L78, L106, L108',
    claim: '9 feature floor（原文：“9 floors”“9 个 feature floor”）',
    measured: `FEATURE_NAMES=${featureNames.length}，FEATURE_FLOORS=${Object.keys(featureFloors || {}).length}，METHOD_FEATURE_FLOOR=${Object.keys(methodFeatureFloor || {}).length}`,
    verdict: 'documented-stale',
    remediation:
      'feature floor 以 FEATURE_NAMES/FEATURE_FLOORS 实测 15 为准（其中 6 个为 0.5.0 兼容对齐门）；README 的 9 floors 需更新。',
  },
];
driftEntries.sort((a, b) => compareStrings(a.id, b.id));

// ---------------------------------------------------------------------------
// 5. 生成所有产物；manifest.artifacts 记录其余契约文件的 sha256
// ---------------------------------------------------------------------------
const counts = {
  aliases: aliasNames.length,
  errorCodes: errorCodeList.length,
  features: featureNames.length,
  methods: methodNames.length,
  tools: toolNames.length,
};

function buildContractFiles(generatedAt) {
  const files = {
    'methods.json': renderJson(methodsPayload),
    'tools.json': renderJson(toolsPayload),
    'errors.json': renderJson(errorsPayload),
    'features.json': renderJson(featuresPayload),
  };

  const sources = SOURCE_FILES.map((relPath) => {
    const bytes = readSourceFile(relPath);
    return { path: relPath, bytes: bytes.length, sha256: sha256Bytes(bytes) };
  }).sort((a, b) => compareStrings(a.path, b.path));

  const artifacts = CONTRACT_FILES.map((name) => {
    const text = files[name];
    return {
      path: `protocol/${name}`,
      bytes: Buffer.byteLength(text, 'utf8'),
      sha256: sha256Text(text),
    };
  }).sort((a, b) => compareStrings(a.path, b.path));

  const manifest = {
    schemaVersion: SCHEMA_VERSION,
    generator: GENERATOR,
    generatedAt,
    protocolCurrent: catalog.PROTOCOL_CURRENT,
    minCompatible: catalog.MIN_COMPATIBLE_PROTOCOL,
    counts,
    sources,
    artifacts,
    documentedDrift: driftEntries,
  };
  files['manifest.json'] = renderJson(manifest);
  return files;
}

// ---------------------------------------------------------------------------
// 6. 计数校验（硬口径，失败即阻断，两种模式都执行）
// ---------------------------------------------------------------------------
const countFailures = [];
for (const [key, expected] of Object.entries(EXPECTED_COUNTS)) {
  if (counts[key] !== expected) countFailures.push(`${key}=${counts[key]}（冻结值 ${expected}）`);
}

// ---------------------------------------------------------------------------
// 7. 主流程
// ---------------------------------------------------------------------------
const args = process.argv.slice(2);
if (args.includes('--help') || args.includes('-h')) {
  console.log(USAGE);
  process.exit(0);
}
const unknownArgs = args.filter((arg) => arg !== '--check');
if (unknownArgs.length > 0) {
  console.error(`protocol-freeze: 未知参数 ${unknownArgs.join(' ')}`);
  console.error(USAGE);
  process.exit(2);
}
const checkMode = args.includes('--check');

if (problems.length > 0) {
  console.error(`protocol-freeze: 自洽校验未通过（${problems.length} 项），未写任何文件。`);
  process.exit(1);
}
if (countFailures.length > 0) {
  console.error('protocol-freeze: 契约计数与冻结口径不一致，拒绝生成/校验：');
  for (const failure of countFailures) console.error(`  - ${failure}`);
  process.exit(1);
}

const generatedAt = (checkMode ? readDiskGeneratedAt() : null) ?? new Date().toISOString();
const files = buildContractFiles(generatedAt);
const allNames = ['manifest.json', ...CONTRACT_FILES].sort(compareStrings);

function describeFirstDiff(diskText, expectedText) {
  if (diskText === expectedText) return '文本一致但字节不同（疑似换行/BOM 差异）';
  const diskLines = diskText.split('\n');
  const expectedLines = expectedText.split('\n');
  const total = Math.max(diskLines.length, expectedLines.length);
  const clip = (line) => {
    if (line === undefined) return '<EOF>';
    return line.length > 120 ? `${line.slice(0, 117)}...` : line;
  };
  for (let index = 0; index < total; index += 1) {
    if (diskLines[index] !== expectedLines[index]) {
      return `第 ${index + 1} 行：磁盘 ${JSON.stringify(clip(diskLines[index]))} ≠ 生成 ${JSON.stringify(clip(expectedLines[index]))}`;
    }
  }
  return '内容一致';
}

if (checkMode) {
  console.log(`protocol-freeze --check: 单一源读取完成（methods=${counts.methods} tools=${counts.tools} errorCodes=${counts.errorCodes} aliases=${counts.aliases} features=${counts.features}）`);
  console.log(`protocol-freeze --check: 比对 ${allNames.length} 个契约文件（generatedAt 取磁盘值归一：${generatedAt}）`);
  const drift = [];
  const identical = [];
  for (const name of allNames) {
    const abs = join(PROTOCOL_DIR, name);
    const expectedText = files[name];
    if (!existsSync(abs)) {
      drift.push({ name, detail: '文件缺失' });
      continue;
    }
    const diskBytes = readFileSync(abs);
    const expectedBytes = Buffer.from(expectedText, 'utf8');
    if (diskBytes.equals(expectedBytes)) {
      identical.push(name);
      console.log(`protocol-freeze --check: OK   protocol/${name}（sha256 ${sha256Bytes(expectedBytes).slice(0, 16)}…）`);
    } else {
      const detail = describeFirstDiff(diskBytes.toString('utf8'), expectedText);
      drift.push({ name, detail });
      console.error(`protocol-freeze --check: DRIFT protocol/${name} —— ${detail}`);
    }
  }
  if (drift.length > 0) {
    console.error(
      `protocol-freeze --check: FAIL —— ${drift.length}/${allNames.length} 个文件漂移：${drift.map((item) => `protocol/${item.name}`).join(', ')}`,
    );
    console.error('protocol-freeze --check: 修复后在仓库根运行 `node tools/protocol-freeze.mjs` 重新生成。');
    process.exit(1);
  }
  console.log(`protocol-freeze --check: OK —— ${identical.length}/${allNames.length} 个契约文件逐字节一致（exit 0）`);
  process.exit(0);
}

mkdirSync(PROTOCOL_DIR, { recursive: true });
for (const name of allNames) {
  const abs = join(PROTOCOL_DIR, name);
  const text = files[name];
  writeFileSync(abs, text, 'utf8');
  console.log(`protocol-freeze: 写入 protocol/${name}（${Buffer.byteLength(text, 'utf8')} 字节，sha256 ${sha256Text(text).slice(0, 16)}…）`);
}
console.log(`protocol-freeze: counts methods=${counts.methods} tools=${counts.tools} errorCodes=${counts.errorCodes} aliases=${counts.aliases} features=${counts.features}`);
console.log(`protocol-freeze: protocolCurrent=${catalog.PROTOCOL_CURRENT} minCompatible=${catalog.MIN_COMPATIBLE_PROTOCOL} documentedDrift=${driftEntries.length} 条`);
console.log(`protocol-freeze: generatedAt=${generatedAt}`);
console.log('protocol-freeze: OK —— 契约已生成；用 `node tools/protocol-freeze.mjs --check` 做漂移门禁。');
