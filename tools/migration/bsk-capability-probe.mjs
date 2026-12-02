// tools/migration/bsk-capability-probe.mjs —— 把"BSK 有没有 X"变成可复跑检查。
//
// 背景：对照文档曾把"BSK 有租约仲裁 / recipe if-loop / 100 个策略字段"当成差距，
// 复核发现前两条源码里不存在、第三条只是 4 个字段名。为避免再靠人读源码下结论，
// 本探针用固定规则扫描 BSK 0.6.0 源码/二进制，输出可引用的能力清单。
//
// 用法：node tools/migration/bsk-capability-probe.mjs [--json]
// 产出：reports/surpass/bsk-capability.json
// 退出码：0 = 所有断言都符合预期（探测成功）；1 = 有断言与预期不符（BSK 版本/源码变了，需更新文档）。

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const SRC = path.join(ROOT, '.ref', 'bsk-0.6.0-src');
const EXE = path.join(ROOT, '.ref', 'bsk-0.6.0-bin', 'bsk.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'bsk-capability.json');

const asJson = process.argv.includes('--json');

function walk(dir, filter, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === 'node_modules' || entry.name === 'target') continue;
      walk(full, filter, out);
    } else if (filter(full)) {
      out.push(full);
    }
  }
  return out;
}

function countMatches(files, regex) {
  let total = 0;
  const hits = [];
  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    const matches = text.match(regex);
    if (matches) {
      total += matches.length;
      hits.push({ file: path.relative(ROOT, file), count: matches.length });
    }
  }
  return { total, hits: hits.slice(0, 8) };
}

/** 去掉 Rust 行注释/块注释后再匹配，避免把说明文字当成实现（探针只认代码符号）。 */
function stripRustComments(source) {
  return source
    .replace(/\/\*[\s\S]*?\*\//g, '')
    .split('\n')
    .map((line) => line.replace(/\/\/.*$/, ''))
    .join('\n');
}

function countCodeMatches(files, regex) {
  let total = 0;
  const hits = [];
  for (const file of files) {
    const text = stripRustComments(fs.readFileSync(file, 'utf8'));
    const matches = text.match(regex);
    if (matches) {
      total += matches.length;
      hits.push({ file: path.relative(ROOT, file), count: matches.length, samples: matches.slice(0, 3) });
    }
  }
  return { total, hits: hits.slice(0, 8) };
}

const rustFiles = walk(path.join(SRC, 'crates'), (file) => file.endsWith('.rs'));
const daemonQueue = path.join(SRC, 'crates', 'bsk-cli', 'src', 'daemon', 'queue.rs');
const daemonDir = path.join(SRC, 'crates', 'bsk-cli', 'src', 'daemon');
const recipeDir = path.join(SRC, 'crates', 'bsk-cli', 'src', 'cli', 'recipe');
const recipeModel = path.join(recipeDir, 'model.rs');
const updateDir = path.join(SRC, 'crates', 'bsk-cli', 'src', 'cli');
const paramsDir = path.join(SRC, 'crates', 'bsk-protocol', 'schema');

const claims = [];

function claim(id, question, expectation, observed, ok, evidence, impact) {
  claims.push({ id, question, expectation, observed, ok, evidence, impact });
}

// 1) daemon 是否实现"租约仲裁"（对照文档曾声称有 115KB lease-arbitration/registry）
{
  const m = countMatches(rustFiles, /arbitration|LeaseRegistry/gi);
  claim(
    'daemon-lease-arbitration',
    'BSK daemon 是否实现租约仲裁（arbitration/registry）',
    '不存在（0 命中）',
    `${m.total} 命中`,
    m.total === 0,
    { pattern: 'arbitration|LeaseRegistry', hits: m.hits },
    '若为 0：对照文档"抄完整 scopes/lease 仲裁"不成立，我方 tab_control 已超出；真差距改为 scope 路由/队列语义/WAL 闸门/设备代际',
  );
}

// 2) 队列是否有 priority/fairness/metrics（只认代码，不认注释）
{
  const m = countCodeMatches(
    fs.existsSync(daemonQueue) ? [daemonQueue] : [],
    /struct\s+\w*Priority|enum\s+\w*(Priority|Fair)|priority\s*:\s*(u8|u16|u32|u64|i32|i64)|fairness|starvation/,
  );
  claim(
    'queue-priority-fairness',
    'BSK 命令队列是否支持优先级/公平性/指标',
    '不存在（0 命中；注释里的 "priority" 不算）',
    `${m.total} 命中`,
    m.total === 0,
    { pattern: 'struct/enum Priority|priority: <int>|fairness|starvation（去注释）', hits: m.hits },
    '若为 0：队列公平性指标（W2.3 超越项）是 BSK 无法复现能力',
  );
}

// 3) recipe 是否有 if/loop/branch 语法（只认类型定义，不认 Rust 运行时 loop）
{
  const m = countCodeMatches(
    walk(recipeDir, (file) => file.endsWith('.rs')),
    /enum\s+Block\b|IfThen|struct\s+\w*Branch\b|enum\s+\w*(Loop|Branch)\b/,
  );
  const version = fs.existsSync(recipeModel)
    ? (fs.readFileSync(recipeModel, 'utf8').match(/RECIPE_VERSION:\s*u32\s*=\s*(\d+)/) || [])[1] || null
    : null;
  claim(
    'recipe-block-syntax',
    'BSK recipe 是否支持 if/loop/branch 块语法',
    '不存在（0 命中类型定义），RECIPE_VERSION=1',
    `${m.total} 命中，RECIPE_VERSION=${version}`,
    m.total === 0 && String(version) === '1',
    { pattern: 'enum Block|IfThen|struct/enum Branch|enum Loop（去注释）', hits: m.hits, recipeVersion: version },
    '若为 0：BSK 是线性 segments/steps；Rust CLI 的块引擎对齐自家 Node 后即超越',
  );
}

// 4) 升级是否只有 sha256（无 ed25519/hmac）
{
  const files = walk(updateDir, (file) => file.endsWith('.rs'));
  const m = countMatches(files, /ed25519|hmac/gi);
  claim(
    'update-signing',
    'BSK 升级验签算法',
    '只有 sha256（0 命中 ed25519/hmac）',
    `${m.total} 命中 ed25519/hmac`,
    m.total === 0,
    { pattern: 'ed25519|hmac', hits: m.hits },
    '若为 0：我方 sha256+hmac+ed25519 三验签是更严的升级信任根',
  );
}

// 5) 策略字段：tool_*_params.json 里出现的策略字段名
{
  const files = walk(paramsDir, (file) => file.endsWith('.json'));
  const names = ['context_id', 'observation_id', 'expect', 'depends_on'];
  const counts = {};
  for (const name of names) {
    const m = countMatches(files, new RegExp(`"${name}"`, 'g'));
    counts[name] = m.total;
  }
  const total = Object.values(counts).reduce((sum, value) => sum + value, 0);
  claim(
    'policy-fields',
    '所谓 100 个策略参数实际是几个字段名',
    '4 个字段名 × 工具参数（不是 100 个独立字段）',
    `字段命中 ${JSON.stringify(counts)}；合计 ${total}`,
    Object.values(counts).filter((value) => value > 0).length === 4,
    { fields: counts, files: files.length },
    '若成立：协议层补齐 4 个字段 + 差分即可，无需复刻 100 个独立参数',
  );
}

// 6) 单二进制实况（版本/体积/sha256）
{
  let version = null;
  let bytes = null;
  if (fs.existsSync(EXE)) {
    bytes = fs.statSync(EXE).size;
    const r = spawnSync(EXE, ['--version'], { encoding: 'utf8', timeout: 20000 });
    version = (r.stdout || '').trim();
  }
  claim(
    'single-binary',
    'BSK 交付形态',
    '单 exe，版本 bsk 0.6.0',
    version ? `${version} / ${bytes} B` : '缺少 bsk.exe',
    Boolean(version && bytes),
    { exe: path.relative(ROOT, EXE), bytes, version },
    '单 exe 体积/冷启动对比的分母',
  );
}

// 7) daemon 模块分布（用于说明真差距在 scope/sessions/browsers 而不是仲裁）
{
  const modules = fs.existsSync(daemonDir)
    ? fs
        .readdirSync(daemonDir)
        .filter((name) => name.endsWith('.rs'))
        .map((name) => ({ name, bytes: fs.statSync(path.join(daemonDir, name)).size }))
        .sort((a, b) => b.bytes - a.bytes)
        .slice(0, 8)
    : [];
  claim(
    'daemon-module-shape',
    'BSK daemon 的大模块（真差距定位）',
    'scopes/sessions/browsers 等路由与会话模块占大头',
    modules.map((m) => `${m.name}:${m.bytes}`).join(', '),
    modules.length > 0,
    { modules },
    '按此把 W2 预算放在 scope 路由/会话生命周期，而不是不存在的租约仲裁',
  );
}

const report = {
  schema: 'bridge.bsk-capability/1',
  generatedAt: new Date().toISOString(),
  source: {
    src: path.relative(ROOT, SRC),
    exists: fs.existsSync(SRC),
    exe: path.relative(ROOT, EXE),
    exeExists: fs.existsSync(EXE),
  },
  claims,
  ok: claims.every((item) => item.ok),
};

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) {
  console.log(JSON.stringify(report, null, 2));
} else {
  console.log('BSK 0.6.0 能力探针（源码/二进制断言）');
  console.log('');
  for (const item of claims) {
    console.log(`${item.ok ? 'OK  ' : 'FAIL'}  ${item.id.padEnd(26)} ${item.question}`);
    console.log(`      预期 ${item.expectation}；实测 ${item.observed}`);
  }
  console.log('');
  console.log(`报告：${path.relative(ROOT, OUT)}`);
}

process.exitCode = report.ok ? 0 : 1;
