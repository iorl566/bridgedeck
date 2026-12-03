import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { writeFileNoReplace } from '../../cli/lib/output-target.mjs';

const MODULE_URL = new URL('../../cli/lib/output-target.mjs', import.meta.url).href;

function tempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-no-replace-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('writeFileNoReplace：目标不存在时写入成功（Buffer/string/写入器）', (t) => {
  const dir = tempDir(t);
  const textTarget = path.join(dir, 'a.txt');
  assert.equal(writeFileNoReplace(textTarget, '你好'), textTarget);
  assert.equal(fs.readFileSync(textTarget, 'utf8'), '你好');

  const binTarget = path.join(dir, 'b.bin');
  writeFileNoReplace(binTarget, Buffer.from([1, 2, 3]));
  assert.deepEqual([...fs.readFileSync(binTarget)], [1, 2, 3]);

  // 写入器拿到的是已独占打开的 fd，可以直接流式写。
  const fdTarget = path.join(dir, 'c.txt');
  writeFileNoReplace(fdTarget, (fd) => fs.writeSync(fd, 'chunk'));
  assert.equal(fs.readFileSync(fdTarget, 'utf8'), 'chunk');
});

test('writeFileNoReplace：目标已存在时抛 E_EXISTS，且原文件内容不变', (t) => {
  const dir = tempDir(t);
  const target = path.join(dir, 'keep.txt');
  fs.writeFileSync(target, 'old');
  let writerCalled = false;
  assert.throws(
    () => writeFileNoReplace(target, () => { writerCalled = true; }),
    { code: 'E_EXISTS', message: /目标文件已存在：.*（加 --overwrite 覆盖）/ },
  );
  assert.equal(writerCalled, false, '目标已存在时不应调用写入器');
  assert.equal(fs.readFileSync(target, 'utf8'), 'old');
});

test('writeFileNoReplace：并发两个写入同一目标，恰好一个成功', async (t) => {
  const dir = tempDir(t);
  const target = path.join(dir, 'race.txt');
  const script = [
    'import { writeFileNoReplace } from ' + JSON.stringify(MODULE_URL) + ';',
    'const [target, startAt, payload] = process.argv.slice(1);',
    'await new Promise((resolve) => setTimeout(resolve, Math.max(0, Number(startAt) - Date.now())));',
    'try { writeFileNoReplace(target, payload); process.stdout.write("OK"); }',
    'catch (error) { process.stdout.write("ERR:" + (error.code || error.message)); }',
  ].join('\n');
  // 两个子进程在同一时刻抢同一个目标：独占创建保证只有一个拿到 fd。
  const startAt = String(Date.now() + 600);
  const run = (payload) => new Promise((resolve, reject) => {
    const child = spawn(process.execPath, ['--input-type=module', '-e', script, target, startAt, payload], { stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('error', reject);
    child.on('close', (code) => resolve({ payload, code, stdout, stderr }));
  });
  const results = await Promise.all([run('A'), run('B')]);
  const ok = results.filter((item) => item.stdout === 'OK');
  const denied = results.filter((item) => item.stdout === 'ERR:E_EXISTS');
  assert.equal(ok.length, 1, JSON.stringify(results));
  assert.equal(denied.length, 1, JSON.stringify(results));
  assert.equal(fs.readFileSync(target, 'utf8'), ok[0].payload);
});

test('writeFileNoReplace：overwrite:true 仍按原覆盖行为写', (t) => {
  const dir = tempDir(t);
  const target = path.join(dir, 'over.txt');
  fs.writeFileSync(target, 'old');
  writeFileNoReplace(target, 'new', { overwrite: true });
  assert.equal(fs.readFileSync(target, 'utf8'), 'new');
});

test('writeFileNoReplace：makeError/label 供调用方保留自己的错误类型与消息', (t) => {
  const dir = tempDir(t);
  const target = path.join(dir, 'carrier.txt');
  fs.writeFileSync(target, 'old');

  class CallerError extends Error {
    constructor(message) {
      super(message);
      this.code = 'E_EXISTS';
    }
  }

  let caught = null;
  try {
    writeFileNoReplace(target, 'new', { makeError: (message) => new CallerError(message) });
  } catch (error) {
    caught = error;
  }
  assert.ok(caught instanceof CallerError, '应使用调用方给的错误类型');
  assert.match(caught.message, /目标文件已存在：/);

  let labeled = null;
  try {
    writeFileNoReplace(target, 'new', { label: '元数据文件' });
  } catch (error) {
    labeled = error;
  }
  assert.equal(labeled.code, 'E_EXISTS');
  assert.match(labeled.message, /元数据文件已存在：.*（加 --overwrite 覆盖）/);
});
