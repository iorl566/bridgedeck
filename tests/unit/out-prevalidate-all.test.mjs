// tests/unit/out-prevalidate-all.test.mjs —— M7：所有写盘命令在触达 daemon/开始编码前预校验 --out。
//
// 用真实 CLI 子进程 + 临时 BB_HOME（无 daemon、禁止自动拉起）验证：坏 --out 必须在本地以
// ArgError（E_BAD_ARG，退出码 2）拒绝，且 --json 模式下 stdout 只有一行 JSON；错误信息要指向
// --out（不能退化成 daemon 连接错误）。坏路径用两种“本地必失败”形态：已存在目录、父目录不存在。
import test, { after } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');

// 覆盖审计 M7 点名的写盘命令（含 trace view / video trim 两个同类出口）。
const CASES = [
  ['screenshot', ['screenshot']],
  ['get-html', ['get-html']],
  ['pdf', ['pdf']],
  ['download', ['download', '--url', 'https://example.com/']],
  ['extract', ['extract', '--format', 'csv']],
  ['video save', ['video', 'save', 'rec-test']],
  ['operation await', ['operation', 'await', 'op-test']],
  ['longshot recover', ['longshot', 'recover', 'ls-test']],
  ['trace stop', ['trace', 'stop']],
  ['trace view', ['trace', 'view', 'trace-does-not-exist.json']],
  ['video merge', ['video', 'merge', 'a.webm', 'b.webm']],
  ['video trim', ['video', 'trim', 'a.webm']],
  ['recipe draft', ['recipe', 'draft', '--name', 'demo', '--session', 'session-test']],
];

const HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-out-prevalidate-'));
const DIR_OUT = path.join(HOME, 'existing-dir');
fs.mkdirSync(DIR_OUT);
const MISSING_PARENT_OUT = path.join(HOME, 'no-such-parent', 'nested', 'file.bin');

after(() => {
  fs.rmSync(HOME, { recursive: true, force: true });
});

function runCli(args) {
  return spawnSync(process.execPath, [CLI, ...args, '--json'], {
    cwd: ROOT,
    encoding: 'utf8',
    timeout: 60000,
    env: {
      ...process.env,
      BB_HOME: HOME,
      BB_AUTO_START: '0',
      BB_NO_PROBE: '1',
    },
  });
}

function assertLocalBadOut(name, args, outPath, shapePattern) {
  const result = runCli([...args, '--out', outPath]);
  const stdout = String(result.stdout || '');
  const stderr = String(result.stderr || '');
  const context = name + ' --out ' + outPath + '\nstdout=' + stdout + '\nstderr=' + stderr;
  assert.equal(result.status, 2, name + ' 坏 --out 应以参数错误退出 2\n' + context);
  const lines = stdout.split(/\r?\n/).filter((line) => line.trim() !== '');
  assert.equal(lines.length, 1, name + ' --json 模式下 stdout 只许一行 JSON\n' + context);
  let body;
  try {
    body = JSON.parse(lines[0]);
  } catch {
    assert.fail(name + ' stdout 不是合法 JSON：' + lines[0]);
  }
  assert.equal(body.ok, false, name + ' 坏 --out 必须返回失败信封\n' + context);
  assert.equal(body.error && body.error.code, 'E_BAD_ARG', name + ' 坏 --out 必须是 E_BAD_ARG\n' + context);
  // 错误必须指向 --out（message 或 hint），而不是退化成 daemon 连接错误。
  const text = String((body.error && body.error.message) || '') + ' ' + String((body.error && body.error.hint) || '');
  assert.match(text, /--out/, name + ' 错误信息应包含 --out 提示\n' + context);
  assert.match(String((body.error && body.error.message) || ''), shapePattern, name + ' 错误信息应说明坏路径形态\n' + context);
  assert.doesNotMatch(stdout, /E_DAEMON/, name + ' 坏 --out 不应触达 daemon\n' + context);
  assert.doesNotMatch(stderr, /daemon 未运行/, name + ' 坏 --out 不应触达 daemon\n' + context);
}

for (const [name, args] of CASES) {
  test('--out 预校验（已存在目录）：' + name, () => {
    assertLocalBadOut(name, args, DIR_OUT, /--out 指向目录/);
  });
  test('--out 预校验（父目录不存在）：' + name, () => {
    assertLocalBadOut(name, args, MISSING_PARENT_OUT, /父目录不存在或不是目录/);
  });
}
