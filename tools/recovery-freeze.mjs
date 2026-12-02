// tools/recovery-freeze.mjs —— 恢复剧本契约冻结（Phase 2 tail：结构化 `_meta.recovery`）。
//
// 背景：Node 的 `mcp/recovery-playbook.mjs`（40KB 规则表）会为每个错误码生成多步恢复计划，
// 放进 `tools/call` 结果的 `_meta["browser-bridge/recovery"]`。Rust 侧要与其一致，
// 有两条路：
//   (a) 把规则表手工移植成 Rust —— 40KB 规则、易漂移、且 CLI 将来也要用；
//   (b) **冻结 Node 的实际产出**，Rust 只做查表 —— 与 mcp-tools.json 同一纪律。
// 选 (b)：Node 一改规则，`--check` 立刻红，不会静默漂移。
//
// 用法：
//   node tools/recovery-freeze.mjs            # 生成 protocol/recovery-playbook.json
//   node tools/recovery-freeze.mjs --check    # 漂移门禁
//
// 说明：冻结的是 `planRecovery({ code })`（attempt=1、不带 tool）——即"第一次失败"的形态。
// 客户端重试时的 attempt 递增由 Node 侧基于本地状态计算，Rust Phase 2 不维护该状态，
// 这一点在 PHASE2-REPORT 里作为已知差异登记。

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT = path.join(ROOT, 'protocol', 'recovery-playbook.json');
const load = (relative) => import(pathToFileURL(path.join(ROOT, relative)).href);

const { planRecovery } = await load('mcp/recovery-playbook.mjs');
const { ERROR_CODE_LIST } = await load('lib/error-codes.mjs');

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

const codes = {};
for (const code of [...ERROR_CODE_LIST].sort()) {
  codes[code] = stable(planRecovery({ code }));
}
// 未知码的兜底模板：Node 走 category fallback，从 code 本身推不出 category，
// 因此冻结一个"未知码"的形态，运行时只把 code 替换掉。
const unknownTemplate = stable(planRecovery({ code: '__UNKNOWN_CODE__' }));

const codesHash = createHash('sha256').update(JSON.stringify(codes)).digest('hex');

const payload = {
  schema: 'bridge.recovery-playbook/1',
  generator: 'tools/recovery-freeze.mjs',
  source: ['mcp/recovery-playbook.mjs', 'lib/error-codes.mjs'],
  note: '冻结 planRecovery({code, attempt:1})；attempt 递增状态不在 Rust 侧维护。',
  counts: { codes: Object.keys(codes).length },
  codesHash,
  codes,
  unknownTemplate,
};

const text = JSON.stringify(payload, null, 2) + '\n';

if (check) {
  if (!fs.existsSync(OUT)) {
    console.error(`recovery-freeze --check: 缺少 ${path.relative(ROOT, OUT)}，先运行 node tools/recovery-freeze.mjs`);
    process.exit(1);
  }
  const current = fs.readFileSync(OUT, 'utf8');
  if (current === text) {
    console.log(`recovery-freeze --check: OK  codes=${Object.keys(codes).length} hash=${codesHash.slice(0, 16)}…`);
    process.exit(0);
  }
  const a = current.split('\n');
  const b = text.split('\n');
  const at = a.findIndex((line, i) => line !== b[i]);
  console.error(`recovery-freeze --check: DRIFT 首个差异行 ${at + 1}`);
  console.error(`  磁盘: ${JSON.stringify(a[at] ?? '<eof>')}`);
  console.error(`  生成: ${JSON.stringify(b[at] ?? '<eof>')}`);
  process.exit(1);
}

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, text, 'utf8');
console.log(`recovery-freeze: 写入 ${path.relative(ROOT, OUT)}（${Buffer.byteLength(text)} 字节，codes=${Object.keys(codes).length}）`);
console.log(`recovery-freeze: codesHash=${codesHash.slice(0, 16)}…`);
