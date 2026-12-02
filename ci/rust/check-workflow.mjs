#!/usr/bin/env node
// check-workflow.mjs — rust-ci.yml 结构核对（Phase 0，WP0.7）
//
// 为什么不是"YAML 解析"：本机没有 YAML 库（PyYAML / js-yaml / node yaml 均不可用，实测
// ModuleNotFoundError / MODULE_NOT_FOUND；仓库 node_modules 也没有 yaml）。
// 本脚本只做**结构核对**：缩进、层级、顶层键、job 集合、矩阵三平台、关键命令片段、
// ${{ }} 配对、action 白名单、最小权限。它不是完整 YAML 解析器，不能替代 actionlint / GitHub 解析。
//
// 用法：
//   node ci/rust/check-workflow.mjs                         # 默认检查 .github/workflows/rust-ci.yml
//   node ci/rust/check-workflow.mjs <path-to-workflow.yml>
//
// 退出码：0 = 结构核对通过；1 = 发现结构问题（逐条打印）。
//
// 归属：security-agent（docs/RUST-MIGRATION-PHASE0-PLAN.md §3）。

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const target = process.argv[2] || path.join('.github', 'workflows', 'rust-ci.yml');
const filePath = path.isAbsolute(target) ? target : path.join(REPO_ROOT, target);

if (!fs.existsSync(filePath)) {
  console.error('STRUCT-FAIL 找不到 workflow 文件：' + filePath);
  process.exit(1);
}

const raw = fs.readFileSync(filePath, 'utf8');
const lines = raw.split(/\r?\n/);
const errors = [];
const warns = [];
const entries = [];

for (let i = 0; i < lines.length; i++) {
  const no = i + 1;
  const line = lines[i];
  if (/^\s*$/.test(line)) continue;
  const m = line.match(/^([ \t]*)([\s\S]*)$/);
  const lead = m[1];
  const body = m[2];
  if (lead.includes('\t')) errors.push(`第 ${no} 行：缩进含 TAB（YAML 禁止用 TAB 缩进）`);
  if (body.startsWith('#')) continue;
  entries.push({ no, indent: lead.length, body });
  const quotes = (body.match(/"/g) || []).length;
  if (quotes % 2 === 1) warns.push(`第 ${no} 行：双引号数为奇数（需人工确认是否跨行字符串）：${body}`);
  const open = (body.match(/\$\{\{/g) || []).length;
  const close = (body.match(/\}\}/g) || []).length;
  if (open !== close) errors.push(`第 ${no} 行：\${{ }} 不配对：${body}`);
}

// 1. 缩进层级（块缩进用 2 空格；block scalar 内容允许更深）
let prev = null;
for (const e of entries) {
  if (e.indent % 2 !== 0) errors.push(`第 ${e.no} 行：缩进 ${e.indent} 不是 2 的倍数：${e.body}`);
  if (prev && e.indent > prev.indent) {
    const isBlockScalar = /\|\s*$/.test(prev.body) || />\s*$/.test(prev.body);
    if (!isBlockScalar && e.indent - prev.indent !== 2) {
      errors.push(`第 ${e.no} 行：缩进跳跃 ${prev.indent}->${e.indent}（期望 +2）：${e.body}`);
    }
  }
  prev = e;
}

// 2. 顶层键
const top = entries.filter((e) => e.indent === 0);
const topKeys = top.map((e) => e.body.replace(/:[\s\S]*$/, ''));
const seen = new Set();
for (const k of topKeys) {
  if (seen.has(k)) errors.push(`顶层键重复：${k}`);
  seen.add(k);
}
for (const req of ['name', 'on', 'permissions', 'concurrency', 'env', 'jobs']) {
  if (!seen.has(req)) errors.push(`缺少顶层键：${req}`);
}

// 3. 触发器与权限
const joined = entries.map((e) => e.body).join('\n');
for (const t of ['push:', 'pull_request:', 'workflow_dispatch:']) {
  if (!joined.includes(t)) errors.push(`缺少触发器：${t}`);
}
if (!entries.some((e) => /^contents:\s*read\s*$/.test(e.body))) errors.push('缺少 permissions.contents: read（最小权限）');

// 4. jobs 结构
const jobsIdx = entries.findIndex((e) => e.indent === 0 && e.body.replace(/:[\s\S]*$/, '') === 'jobs');
const jobs = {};
if (jobsIdx < 0) {
  errors.push('找不到 jobs: 顶层块');
} else {
  let cur = null;
  for (let j = jobsIdx + 1; j < entries.length; j++) {
    const e = entries[j];
    if (e.indent === 0) break;
    if (e.indent === 2) {
      const mm = e.body.match(/^([A-Za-z0-9_-]+):\s*$/);
      if (!mm) {
        errors.push(`第 ${e.no} 行：jobs 下的 job 键格式异常：${e.body}`);
        continue;
      }
      cur = mm[1];
      jobs[cur] = [];
      continue;
    }
    if (!cur) {
      errors.push(`第 ${e.no} 行：jobs 块出现孤立内容：${e.body}`);
      continue;
    }
    jobs[cur].push(e);
  }
}

// 5. 每个 job 的期望内容
const MANDATORY_JOBS = ['fmt', 'clippy', 'test', 'deny', 'audit'];
const MATRIX_JOBS = ['fmt', 'clippy', 'test'];
const EXPECT = {
  fmt: ['cargo fmt', '--check'],
  clippy: ['cargo clippy', '-D warnings'],
  test: ['cargo test --workspace'],
  deny: ['cargo deny check', 'cargo install cargo-deny'],
  audit: ['cargo audit', 'cargo install cargo-audit'],
};
const ACTION_ALLOW = /^(actions\/|dtolnay\/rust-toolchain)/;
const OSES = ['ubuntu-latest', 'macos-latest', 'windows-latest'];
const rows = [];

for (const id of MANDATORY_JOBS) if (!(id in jobs)) errors.push(`缺少 job：${id}`);

for (const id of Object.keys(jobs)) {
  const list = jobs[id];
  const runsOn = list.filter((e) => /^runs-on:/.test(e.body)).map((e) => e.body.replace(/^runs-on:\s*/, ''));
  const matrix = list.filter((e) => /^os:\s*\[/.test(e.body));
  const steps = list.filter((e) => e.indent === 6 && /^-\s/.test(e.body)).length;
  const uses = list
    .filter((e) => /^-\s*uses:/.test(e.body) || /^uses:/.test(e.body))
    .map((e) => (e.body.match(/uses:\s*(\S+)/) || [])[1]);
  const text = list.map((e) => e.body).join('\n');

  for (const need of EXPECT[id] || []) if (!text.includes(need)) errors.push(`job ${id} 缺少命令片段：${need}`);
  for (const u of uses) if (u && !ACTION_ALLOW.test(u)) warns.push(`job ${id} 使用了非白名单 action：${u}`);
  if (!runsOn.length) errors.push(`job ${id} 缺少 runs-on`);

  let osList = '';
  if (matrix.length) {
    osList = matrix[0].body.replace(/^os:\s*\[|\]\s*$/g, '');
    for (const o of OSES) if (!osList.includes(o)) errors.push(`job ${id} 矩阵缺少 ${o}`);
  }
  if (MATRIX_JOBS.includes(id) && !matrix.length) errors.push(`job ${id} 缺少 ubuntu/macos/windows 矩阵`);

  rows.push(
    `  job ${id.padEnd(7)} runs-on=${runsOn.join('|') || '?'}  步骤=${steps}  matrix=[${osList}]  uses=[${uses.filter(Boolean).join(', ')}]`,
  );
}

console.log('===== 结构核对（自写 lint，不是完整 YAML 解析器：本机无 PyYAML/js-yaml）=====');
console.log('文件: ' + path.relative(REPO_ROOT, filePath));
console.log('顶层键: ' + topKeys.join(', '));
rows.forEach((r) => console.log(r));
if (warns.length) {
  console.log('提示:');
  warns.forEach((w) => console.log('  - ' + w));
}
if (errors.length) {
  console.log('错误:');
  errors.forEach((e) => console.log('  - ' + e));
  console.log(`STRUCT-FAIL (${errors.length} 个错误)`);
  process.exit(1);
}
console.log(`STRUCT-OK (0 错误 / ${warns.length} 提示)`);
