// tests/unit/phase-backup.test.mjs —— 阶段回退快照：保存/改回/删除新增/越界拒绝/dry-run。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const TOOL = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..', 'tools', 'quality', 'phase-backup.mjs');

function tempRoot() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-phase-backup-'));
  fs.mkdirSync(path.join(root, 'cli'), { recursive: true });
  fs.writeFileSync(path.join(root, 'cli', 'a.mjs'), 'export const a = 1;\n');
  fs.writeFileSync(path.join(root, 'cli', 'b.mjs'), 'export const b = 2;\n');
  return root;
}

function run(args, root) {
  const result = spawnSync(process.execPath, [TOOL, ...args, '--root', root, '--json'], { encoding: 'utf8' });
  const parsed = result.stdout ? JSON.parse(result.stdout) : null;
  return { code: result.status, json: parsed, stdout: result.stdout, stderr: result.stderr };
}

test('save → diff → restore 把被改文件写回，并删除阶段内新建的文件', () => {
  const root = tempRoot();
  const saved = run(['save', 'r6.2', '--file', 'cli/a.mjs', '--file', 'cli/absent.mjs', '--note', 'unit'], root);
  assert.equal(saved.code, 0);
  assert.equal(saved.json.ok, true);
  assert.equal(saved.json.files, 2);
  assert.equal(saved.json.existed, 1);

  fs.writeFileSync(path.join(root, 'cli', 'a.mjs'), 'export const a = 999;\n');
  fs.writeFileSync(path.join(root, 'cli', 'absent.mjs'), 'new file\n');

  const diff = run(['diff', 'r6.2'], root);
  assert.equal(diff.code, 0);
  const byPath = Object.fromEntries(diff.json.files.map((item) => [item.path, item.state]));
  assert.equal(byPath['cli/a.mjs'], 'modified');
  assert.equal(byPath['cli/absent.mjs'], 'added');

  const dry = run(['restore', 'r6.2', '--dry-run'], root);
  assert.equal(dry.code, 0);
  assert.equal(dry.json.dryRun, true);
  assert.equal(fs.readFileSync(path.join(root, 'cli', 'a.mjs'), 'utf8'), 'export const a = 999;\n', 'dry-run 不得改文件');

  const restored = run(['restore', 'r6.2'], root);
  assert.equal(restored.code, 0);
  assert.equal(restored.json.restored, 1);
  assert.equal(restored.json.deleted, 1);
  assert.equal(fs.readFileSync(path.join(root, 'cli', 'a.mjs'), 'utf8'), 'export const a = 1;\n');
  assert.equal(fs.existsSync(path.join(root, 'cli', 'absent.mjs')), false);
});

test('verify 发现快照被篡改', () => {
  const root = tempRoot();
  assert.equal(run(['save', 'r6.3', '--file', 'cli/a.mjs'], root).code, 0);
  assert.equal(run(['verify', 'r6.3'], root).json.ok, true);

  const backup = path.join(root, '.tmp', 'phase-backups', 'r6.3', 'files', 'cli', 'a.mjs');
  fs.writeFileSync(backup, 'tampered\n');
  const verified = run(['verify', 'r6.3'], root);
  assert.equal(verified.code, 1);
  assert.equal(verified.json.ok, false);
  assert.equal(verified.json.problems[0].problem, 'hash-mismatch');
});

test('restore 拒绝被篡改的快照（不写回）', () => {
  const root = tempRoot();
  assert.equal(run(['save', 'r6.4', '--file', 'cli/a.mjs'], root).code, 0);
  const backup = path.join(root, '.tmp', 'phase-backups', 'r6.4', 'files', 'cli', 'a.mjs');
  fs.writeFileSync(backup, 'tampered\n');
  fs.writeFileSync(path.join(root, 'cli', 'a.mjs'), 'changed\n');
  const restored = run(['restore', 'r6.4'], root);
  assert.equal(restored.code, 1);
  assert.match(restored.json.error, /快照文件被改动/);
  assert.equal(fs.readFileSync(path.join(root, 'cli', 'a.mjs'), 'utf8'), 'changed\n');
});

test('拒绝越界路径与非法 phase', () => {
  const root = tempRoot();
  const outside = run(['save', 'r6.5', '--file', '../escape.mjs'], root);
  assert.equal(outside.code, 2);
  assert.match(outside.json.error, /仓库根内/);

  const absolute = run(['save', 'r6.5', '--file', path.join(os.tmpdir(), 'x.mjs')], root);
  assert.equal(absolute.code, 2);

  const badPhase = run(['save', '..', '--file', 'cli/a.mjs'], root);
  assert.equal(badPhase.code, 2);

  const missing = run(['restore', 'nope'], root);
  assert.equal(missing.code, 2);
  assert.match(missing.json.error, /快照不存在/);
});

test('list 按 phase 排序并带文件数', () => {
  const root = tempRoot();
  assert.equal(run(['save', 'r6.6', '--file', 'cli/a.mjs'], root).code, 0);
  assert.equal(run(['save', 'r6.7', '--file', 'cli/b.mjs'], root).code, 0);
  const listed = run(['list'], root);
  assert.equal(listed.code, 0);
  assert.deepEqual(listed.json.snapshots.map((item) => item.phase), ['r6.6', 'r6.7']);
  assert.equal(listed.json.snapshots[0].files, 1);
});

test('重复 save 同一 phase 覆盖清单但不留旧文件', () => {
  const root = tempRoot();
  assert.equal(run(['save', 'r6.8', '--file', 'cli/a.mjs', '--file', 'cli/b.mjs'], root).code, 0);
  assert.equal(run(['save', 'r6.8', '--file', 'cli/a.mjs'], root).code, 0);
  const manifest = JSON.parse(fs.readFileSync(path.join(root, '.tmp', 'phase-backups', 'r6.8', 'manifest.json'), 'utf8'));
  assert.deepEqual(manifest.files.map((item) => item.path), ['cli/a.mjs']);
});
