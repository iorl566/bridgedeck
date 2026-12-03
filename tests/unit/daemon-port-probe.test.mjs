// tests/unit/daemon-port-probe.test.mjs —— 孤儿 daemon 端口探测必须并行且保持候选顺序：
// 串行 10×150ms 最坏 1.5s，是“无 daemon.json 时首个命令慢”的主要来源。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SOURCE = fs.readFileSync(path.join(ROOT, 'cli', 'main.mjs'), 'utf8');

test('候选端口并行探测且保持顺序', () => {
  const block = /if \(probeOrphan\) \{[\s\S]{0,600}?\n  \}/.exec(SOURCE);
  assert.ok(block, '找不到 probeOrphan 探测块');
  assert.match(block[0], /Promise\.all\(/, '端口探测必须并行');
  assert.match(block[0], /ports\.map\(async \(port\) =>/, '必须按候选端口映射');
  assert.match(block[0], /for \(const probe of probes\)/, '结果必须按候选顺序挑选');
  assert.doesNotMatch(block[0], /for \(const port of candidatePorts\(\)\)/, '不允许退回串行 for-await');
});

test('探测失败不抛出（保持“探测不到就返回 null”语义）', () => {
  const block = /if \(probeOrphan\) \{[\s\S]{0,600}?\n  \}/.exec(SOURCE);
  // getHealth 自身吞错返回 null，并行映射不得新增 catch/throw 分支。
  assert.doesNotMatch(block[0], /throw /, '探测块不应抛错');
  assert.match(block[0], /return \{ info: null, health: probe\.health \};/);
});
