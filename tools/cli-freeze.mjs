// tools/cli-freeze.mjs —— CLI 命令面契约冻结（命令注册表的单一源快照）。
//
// 目的：把命令面（topic/sub 的 flag/positional/risk/usage）冻结成机器可读契约，
// 供帮助/文档/测试/发布校验使用，而不是照着 `cli/main.mjs` 手抄。
//
// 单一源：`cli/lib/command-specs.mjs`（Node CLI 自己的命令注册表：16 个 topic + 全部 sub 的
// flag/positional/risk/usage）。冻结后用于：
//   1. 帮助/文档文本单一来源；
//   2. 发布前命令面漂移校验（`--check`）；
//   3. 契约快照与 `protocol/cli-commands.json`、`protocol/cli-flags.json` 保持一致。
//
// 用法：
//   node tools/cli-freeze.mjs            # 生成 protocol/cli-commands.json
//   node tools/cli-freeze.mjs --check    # 漂移门禁

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT = path.join(ROOT, 'protocol', 'cli-commands.json');
const load = (relative) => import(pathToFileURL(path.join(ROOT, relative)).href);

const { COMMAND_SPECS } = await load('cli/lib/command-specs.mjs');

const check = process.argv.includes('--check');

function stable(value) {
  if (Array.isArray(value)) return value.map(stable);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = stable(value[key]);
    return out;
  }
  return value;
}

/** 把 16 个 topic 展开成「可执行命令」列表：topic 自身 + 每个 sub。 */
const commands = [];
for (const [topic, spec] of Object.entries(COMMAND_SPECS)) {
  const subs = spec.subs || {};
  if (Object.keys(subs).length === 0) {
    commands.push({
      name: topic,
      topic,
      sub: null,
      risk: spec.risk || null,
      summary: spec.summary || '',
      usage: spec.usage || null,
      flags: stable(spec.flags || {}),
      positionals: stable(spec.positionals || null),
    });
    continue;
  }
  for (const [subName, sub] of Object.entries(subs)) {
    commands.push({
      name: `${topic} ${subName}`,
      topic,
      sub: subName,
      risk: sub.risk || spec.risk || null,
      summary: sub.summary || '',
      usage: sub.usage || null,
      flags: stable(sub.flags || {}),
      positionals: stable(sub.positionals || null),
    });
  }
}

commands.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));

const flagKinds = {};
for (const command of commands) {
  for (const [flag, def] of Object.entries(command.flags || {})) {
    const kind = (def && def.kind) || 'unknown';
    flagKinds[kind] = (flagKinds[kind] || 0) + 1;
  }
}

const payload = {
  schema: 'bridge.cli-commands/1',
  generator: 'tools/cli-freeze.mjs',
  source: ['cli/lib/command-specs.mjs'],
  counts: {
    topics: Object.keys(COMMAND_SPECS).length,
    commands: commands.length,
    flagKinds,
  },
  topics: Object.keys(COMMAND_SPECS).sort(),
  commands,
};
payload.hash = createHash('sha256').update(JSON.stringify(stable(commands))).digest('hex');

const text = JSON.stringify(payload, null, 2) + '\n';

if (check) {
  if (!fs.existsSync(OUT)) {
    console.error(`cli-freeze --check: 缺少 ${path.relative(ROOT, OUT)}，先运行 node tools/cli-freeze.mjs`);
    process.exit(1);
  }
  const current = fs.readFileSync(OUT, 'utf8');
  if (current === text) {
    console.log(`cli-freeze --check: OK  topics=${payload.counts.topics} commands=${payload.counts.commands} hash=${payload.hash.slice(0, 16)}…`);
    process.exit(0);
  }
  const a = current.split('\n');
  const b = text.split('\n');
  const at = a.findIndex((line, i) => line !== b[i]);
  console.error(`cli-freeze --check: DRIFT 首个差异行 ${at + 1}`);
  console.error(`  磁盘: ${JSON.stringify(a[at] ?? '<eof>')}`);
  console.error(`  生成: ${JSON.stringify(b[at] ?? '<eof>')}`);
  process.exit(1);
}

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, text, 'utf8');
console.log(`cli-freeze: 写入 ${path.relative(ROOT, OUT)}（${Buffer.byteLength(text)} 字节）`);
console.log(`cli-freeze: topics=${payload.counts.topics} commands=${payload.counts.commands} hash=${payload.hash.slice(0, 16)}…`);
console.log(`cli-freeze: flag kinds = ${JSON.stringify(flagKinds)}`);
