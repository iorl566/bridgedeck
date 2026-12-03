// tests/unit/out-prevalidate-extra.test.mjs —— M7：record/debug/audit/settings 的写盘 --out
// 都在触达 daemon / 写文件之前预校验。
//
// 真实 CLI 子进程 + 临时 BB_HOME（无 daemon、禁止自动拉起）：坏路径必须本地 exit 2 + E_BAD_ARG，
// 错误信息指向 --out，且不退化成 daemon 连接错误。
//
// 覆盖的写盘出口（实际存在的 out 用法）：
//   - record export --out <dir>（目录型）；record start --blocking --out <dir>
//   - debug har/har-import/export/archive/rule_export/ws/evidence --output <file>
//   - audit export --out <file>
//   - settings export --out <file>（ui/settings 里唯一的写盘 out；`ui` 命令本身没有 out）
//
// 两类坏路径：已存在目录（文件型 out 才非法）、父目录不存在。
// record 的 --out 是 trace 目录：已存在目录是合法目标（可重复导出、覆盖 trace.json），
// 所以它的坏路径用“指向已存在普通文件”，并另测“已存在目录不被误拒”。
import test, { after } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');

const HOME = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-out-prevalidate-extra-'));
const DIR_OUT = path.join(HOME, 'existing-dir');
fs.mkdirSync(DIR_OUT);
const EXISTING_FILE_OUT = path.join(HOME, 'existing-file.json');
fs.writeFileSync(EXISTING_FILE_OUT, '{}\n');
const MISSING_PARENT_OUT = path.join(HOME, 'no-such-parent', 'nested', 'file.json');
const HAR_FILE = path.join(HOME, 'fixture.har');
fs.writeFileSync(HAR_FILE, JSON.stringify({ log: { version: '1.2', entries: [] } }) + '\n');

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

function parseEnvelope(result, name) {
  const stdout = String(result.stdout || '');
  const stderr = String(result.stderr || '');
  const context = name + '\nstdout=' + stdout + '\nstderr=' + stderr;
  const lines = stdout.split(/\r?\n/).filter((line) => line.trim() !== '');
  assert.equal(lines.length, 1, name + ' --json 模式下 stdout 只许一行 JSON\n' + context);
  try {
    return { body: JSON.parse(lines[0]), stdout, stderr, context };
  } catch {
    return assert.fail(name + ' stdout 不是合法 JSON：' + lines[0] + '\n' + context);
  }
}

/** 文件型 out：已存在目录 / 父目录不存在 两种坏路径都必须本地 E_BAD_ARG。 */
function assertBadFileOut(name, args, outPath, shapePattern) {
  const result = runCli([...args, '--output', outPath]);
  const { body, stdout, stderr, context } = parseEnvelope(result, name + ' --output ' + outPath);
  assert.equal(result.status, 2, name + ' 坏 --output 应以参数错误退出 2\n' + context);
  assert.equal(body.ok, false, name + ' 坏 --output 必须返回失败信封\n' + context);
  assert.equal(body.error && body.error.code, 'E_BAD_ARG', name + ' 坏 --output 必须是 E_BAD_ARG\n' + context);
  const text = String((body.error && body.error.message) || '') + ' ' + String((body.error && body.error.hint) || '');
  assert.match(text, /--out/, name + ' 错误信息应包含 --out 提示\n' + context);
  assert.match(String((body.error && body.error.message) || ''), shapePattern, name + ' 错误信息应说明坏路径形态\n' + context);
  assert.doesNotMatch(stdout, /E_DAEMON/, name + ' 坏 --output 不应触达 daemon\n' + context);
  assert.doesNotMatch(stderr, /daemon 未运行/, name + ' 坏 --output 不应触达 daemon\n' + context);
}

/** --out 型（settings/audit/record 用 --out 而不是 --output）。 */
function assertBadOut(name, args, shapePattern) {
  const result = runCli([...args, '--json']);
  const { body, stdout, stderr, context } = parseEnvelope(result, name);
  assert.equal(result.status, 2, name + ' 坏 --out 应以参数错误退出 2\n' + context);
  assert.equal(body.ok, false, name + ' 坏 --out 必须返回失败信封\n' + context);
  assert.equal(body.error && body.error.code, 'E_BAD_ARG', name + ' 坏 --out 必须是 E_BAD_ARG\n' + context);
  const text = String((body.error && body.error.message) || '') + ' ' + String((body.error && body.error.hint) || '');
  assert.match(text, /--out/, name + ' 错误信息应包含 --out 提示\n' + context);
  assert.match(String((body.error && body.error.message) || ''), shapePattern, name + ' 错误信息应说明坏路径形态\n' + context);
  assert.doesNotMatch(stdout, /E_DAEMON/, name + ' 坏 --out 不应触达 daemon\n' + context);
  assert.doesNotMatch(stderr, /daemon 未运行/, name + ' 坏 --out 不应触达 daemon\n' + context);
}

// ---------------------------------------------------------------------------
// 文件型 --output（debug 的 7 个写盘出口）
// ---------------------------------------------------------------------------

const DEBUG_OUTPUT_CASES = [
  ['debug har', ['debug', 'har']],
  ['debug har-import', ['debug', 'har-import', HAR_FILE]],
  ['debug export', ['debug', 'export']],
  ['debug archive', ['debug', 'archive']],
  ['debug rule_export', ['debug', 'rule_export']],
  ['debug ws', ['debug', 'ws']],
  ['debug evidence', ['debug', 'evidence']],
];

for (const [name, args] of DEBUG_OUTPUT_CASES) {
  test('--output 预校验（已存在目录）：' + name, () => {
    assertBadFileOut(name, args, DIR_OUT, /--output 指向目录/);
  });
  test('--output 预校验（父目录不存在）：' + name, () => {
    assertBadFileOut(name, args, MISSING_PARENT_OUT, /父目录不存在或不是目录/);
  });
}

// ---------------------------------------------------------------------------
// audit export --out（local-only 命令，也必须在读审计/写文件前拒绝）
// ---------------------------------------------------------------------------

test('--out 预校验（已存在目录）：audit export', () => {
  assertBadOut('audit export --out ' + DIR_OUT, ['audit', 'export', '--out', DIR_OUT], /--out 指向目录/);
});

test('--out 预校验（父目录不存在）：audit export', () => {
  assertBadOut('audit export --out ' + MISSING_PARENT_OUT, ['audit', 'export', '--out', MISSING_PARENT_OUT], /父目录不存在或不是目录/);
});

// ---------------------------------------------------------------------------
// settings export --out（先 callRpc(settings.get) 再写盘：坏路径必须在 RPC 之前）
// ---------------------------------------------------------------------------

test('--out 预校验（已存在目录）：settings export', () => {
  assertBadOut('settings export --out ' + DIR_OUT, ['settings', 'export', '--out', DIR_OUT], /--out 指向目录/);
});

test('--out 预校验（父目录不存在）：settings export', () => {
  assertBadOut('settings export --out ' + MISSING_PARENT_OUT, ['settings', 'export', '--out', MISSING_PARENT_OUT], /父目录不存在或不是目录/);
});

// ---------------------------------------------------------------------------
// record --out（目录型：已存在目录合法；已存在普通文件 / 坏父目录非法）
// ---------------------------------------------------------------------------

test('record export --out 指向已存在普通文件 → 本地 E_BAD_ARG（目录型 out）', () => {
  assertBadOut(
    'record export --out ' + EXISTING_FILE_OUT,
    ['record', 'export', '--out', EXISTING_FILE_OUT],
    /--out 指向已存在的文件/,
  );
});

test('record export --out 父目录不存在 → 本地 E_BAD_ARG', () => {
  assertBadOut(
    'record export --out ' + MISSING_PARENT_OUT,
    ['record', 'export', '--out', MISSING_PARENT_OUT],
    /父目录不存在或不是目录/,
  );
});

test('record start --blocking --out 指向已存在普通文件 → RPC 之前本地 E_BAD_ARG', () => {
  assertBadOut(
    'record start --blocking --out ' + EXISTING_FILE_OUT,
    ['record', 'start', '--blocking', '--out', EXISTING_FILE_OUT],
    /--out 指向已存在的文件/,
  );
});

test('record export --out 已存在目录是合法目标：不被预检误拒（继续触达 daemon）', () => {
  const result = runCli(['record', 'export', '--out', DIR_OUT]);
  const { body, context } = parseEnvelope(result, 'record export --out ' + DIR_OUT);
  assert.notEqual((body.error && body.error.code) || '', 'E_BAD_ARG', '已存在目录是 record 的合法 trace 目录\n' + context);
  assert.equal(result.status, 1, '无 daemon 时通过预检后应退化为 daemon 错误（退出 1）\n' + context);
});
