// tools/cli-flags-freeze.mjs —— 冻结 Node CLI 的全局标志集合（BOOL_FLAGS / VALUE_FLAGS）。
//
// 为什么需要：`crates/bb-cli/src/args.rs` 原来只登记了 status/read/click 用到的少数标志，
// 其余 130 个命令的 `--wait-until` / `--device` / `--max-depth` 等会被判成「未知选项」，
// 命令面根本没法扩。Node 的判定是**全局**的（cli/main.mjs 里的两个 Set + 若干 add），
// 所以 Rust 侧也应当镜像同一份集合——但**不手抄**，从源里抽出来冻结（与 protocol/*.json 同一纪律）。
//
// 做法：截取 main.mjs 里 `const BOOL_FLAGS = new Set([` 到标志注册块结束，在沙箱里求值，
// 得到最终集合（含所有 `for (...) X.add(...)` 的补充项）。
//
// 用法：
//   node tools/cli-flags-freeze.mjs            # 生成 protocol/cli-flags.json
//   node tools/cli-flags-freeze.mjs --check    # 漂移门禁

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const SOURCE = path.join(ROOT, 'cli', 'main.mjs');
const OUT = path.join(ROOT, 'protocol', 'cli-flags.json');
const check = process.argv.includes('--check');

const source = fs.readFileSync(SOURCE, 'utf8');
const start = source.indexOf('const BOOL_FLAGS = new Set([');
if (start < 0) {
  console.error('cli-flags-freeze: 找不到 BOOL_FLAGS 定义（cli/main.mjs 结构变了？）');
  process.exit(1);
}

// 从 start 起逐行收集，直到出现既不是 Set 字面量、也不是 for/add 的行
const lines = source.slice(start).split('\n');
const block = [];
let depth = 0;
for (const line of lines) {
  block.push(line);
  const trimmed = line.trim();
  if (trimmed.startsWith('const BOOL_FLAGS') || trimmed.startsWith('const VALUE_FLAGS')) {
    depth += (line.match(/\[/g) || []).length - (line.match(/\]/g) || []).length;
    continue;
  }
  if (trimmed.startsWith('for (') || trimmed.startsWith('VALUE_FLAGS.add') || trimmed.startsWith('BOOL_FLAGS.add')) {
    continue;
  }
  if (depth > 0) {
    depth += (line.match(/\[/g) || []).length - (line.match(/\]/g) || []).length;
    continue;
  }
  // 既不是集合字面量内部、也不是补充语句 → 结束
  if (trimmed === '' || trimmed.startsWith('//')) {
    continue;
  }
  block.pop();
  break;
}

const snippet = block.join('\n');
const build = new Function(`${snippet}\nreturn { bools: [...BOOL_FLAGS].sort(), values: [...VALUE_FLAGS].sort() };`);
const { bools, values } = build();

// 同名同时出现在两个集合里是 Node 的既有事实（last-wins 语义由解析顺序决定），这里如实记录
const overlap = bools.filter((name) => values.includes(name));

const payload = {
  schema: 'bridge.cli-flags/1',
  generator: 'tools/cli-flags-freeze.mjs',
  source: ['cli/main.mjs'],
  counts: { bools: bools.length, values: values.length, overlap: overlap.length },
  bools,
  values,
  // 解析优先级：Node 先查 BOOL_FLAGS 再查 VALUE_FLAGS，同名时按布尔开关处理
  precedence: 'bool-first',
  overlapNames: overlap,
};
payload.hash = createHash('sha256').update(JSON.stringify(payload.bools) + JSON.stringify(payload.values)).digest('hex');

const text = JSON.stringify(payload, null, 2) + '\n';
if (check) {
  if (!fs.existsSync(OUT)) {
    console.error(`cli-flags-freeze --check: 缺 ${path.relative(ROOT, OUT)}`);
    process.exit(1);
  }
  if (fs.readFileSync(OUT, 'utf8') === text) {
    console.log(`cli-flags-freeze --check: OK  bools=${bools.length} values=${values.length} overlap=${overlap.length}`);
    process.exit(0);
  }
  console.error('cli-flags-freeze --check: DRIFT（先跑 node tools/cli-flags-freeze.mjs）');
  process.exit(1);
}
fs.writeFileSync(OUT, text, 'utf8');
console.log(`cli-flags-freeze: 写入 ${path.relative(ROOT, OUT)}`);
console.log(`cli-flags-freeze: bools=${bools.length} values=${values.length} overlap=${overlap.length}`);
if (overlap.length) console.log(`cli-flags-freeze: 同名同时是开关与带值项（按 bool 优先）：${overlap.join(', ')}`);
