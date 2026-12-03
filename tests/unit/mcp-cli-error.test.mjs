// tests/unit/mcp-cli-error.test.mjs —— MCP 走 CLI 子进程时的错误信封解析测试。
//
// 背景（reports/gap/mcp.json: MCP-ERR，P0）：runCliJson 用 promisify(execFile)，CLI 退出 2
// 时 execFile 直接 reject，stdout 里的 {"ok":false,"error":{code,hint,usage}} 被丢掉，
// MCP 只看到数字 code=2，恢复剧本按未知码走。
// 覆盖：完整信封全字段保留 / stdout 非 JSON 时兜底 message 不超长 / ok:true 不误判为失败 /
// compat 顶层形状的 bbCode 优先 / 解析出的码能走 error-map 既有 recovery hint 表。
import test from 'node:test';
import assert from 'node:assert/strict';

import { CLI_ERROR_MESSAGE_MAX, parseCliFailure } from '../../mcp/server.mjs';
import { classifyErrorCode, errorEnvelope } from '../../mcp/error-map.mjs';
import { ERROR_CODE_SET, recoveryHint } from '../../lib/error-codes.mjs';

test('完整信封：code/hint/usage 全保留', () => {
  const stdout = JSON.stringify({
    schema: 'bb.cli/1',
    ok: false,
    command: 'extract',
    error: {
      code: 'E_BAD_ARG',
      message: '参数 --out 非法',
      hint: '检查参数组合',
      usage: 'bridge extract --out <path>',
      retry: 'no',
    },
  });
  const parsed = parseCliFailure({ stdout, stderr: '参数错误：参数 --out 非法\n', code: 2 });
  assert.ok(parsed, '错误信封应解析出结构化失败');
  assert.equal(parsed.code, 'E_BAD_ARG');
  assert.equal(parsed.message, '参数 --out 非法');
  assert.equal(parsed.hint, '检查参数组合');
  assert.equal(parsed.usage, 'bridge extract --out <path>');
  assert.equal(parsed.data, null);
  assert.ok(ERROR_CODE_SET.has(parsed.code), '解析出的码必须是既有错误码：' + parsed.code);
});

test('stdout 不是 JSON：兜底 message 不回显超长内容（≤200）', () => {
  const longStdout = 'not-json ' + 'x'.repeat(5000);
  const longStderr = 'Error: boom\n' + 'y'.repeat(5000);
  const parsed = parseCliFailure({ stdout: longStdout, stderr: longStderr, code: 2 });
  assert.ok(parsed, '解析不到信封时也要给出兜底失败（不能返回 null 丢掉退出状态）');
  assert.match(parsed.code, /^E_[A-Z_]+$/, '兜底码必须落在既有 E_* 码空间内');
  assert.ok(ERROR_CODE_SET.has(parsed.code), '兜底码必须是既有错误码（不新增错误码）：' + parsed.code);
  assert.ok(parsed.message.length <= 200, '兜底 message 超长：' + parsed.message.length);
  assert.ok(parsed.message.length <= CLI_ERROR_MESSAGE_MAX);
  assert.ok(!parsed.message.includes('x'.repeat(64)), '兜底 message 不应回显 stdout 内容');
  // stderr 是真正的失败原因：保留（截断后仍在开头）。
  assert.ok(parsed.message.startsWith('Error: boom'), '兜底 message 应保留 stderr：' + parsed.message);
  assert.equal(parsed.data.exitCode, 2);
});

test('兜底不带 stderr 时保留 execFile 原始 message（同样 ≤200）', () => {
  const parsed = parseCliFailure({
    stdout: 's'.repeat(4000),
    stderr: '',
    code: 1,
    message: 'Command failed: node cli/bridge.mjs extract --json ' + 'z'.repeat(4000),
  });
  assert.ok(parsed);
  assert.ok(parsed.message.startsWith('Command failed: node cli/bridge.mjs extract --json'));
  assert.ok(parsed.message.length <= CLI_ERROR_MESSAGE_MAX);
  assert.equal(parsed.data.exitCode, 1);
});

test('stdout JSON 但 ok:true：返回 null，不误判为失败', () => {
  const stdout = JSON.stringify({ schema: 'bb.cli/1', ok: true, result: { rows: 3 } });
  assert.equal(parseCliFailure({ stdout, stderr: '', code: 0 }), null);
  // 非零退出码也不把 ok:true 当错误信封（由 runCliJson 单独按契约错乱兜底）。
  assert.equal(parseCliFailure({ stdout, stderr: '', code: 2 }), null);
});

test('compat 顶层形状：优先 data.bbCode，细粒度 E_* 不丢', () => {
  const stdout = JSON.stringify({
    code: 'invalid_params',
    message: '参数 --out 缺失',
    hint: '检查参数组合',
    exit_code: 2,
    data: { bbCode: 'E_ARG_MISSING', usage: 'bridge extract --out <path>' },
  });
  const parsed = parseCliFailure({ stdout, stderr: '', code: 2 });
  assert.ok(parsed);
  assert.equal(parsed.code, 'E_ARG_MISSING');
  assert.equal(parsed.hint, '检查参数组合');
});

test('解析出的码走 error-map 既有 recovery hint 表（不新增错误码）', () => {
  const stdout = JSON.stringify({ ok: false, error: { code: 'E_BAD_ARG', message: '参数 --out 非法' } });
  const parsed = parseCliFailure({ stdout, stderr: '', code: 2 });
  assert.ok(parsed);
  const error = Object.assign(new Error(parsed.message), { code: parsed.code });
  const envelope = errorEnvelope(error, { tool: 'browser_extract' });
  assert.equal(envelope.code, 'E_BAD_ARG');
  assert.equal(envelope.text, 'E_BAD_ARG: 参数 --out 非法\n下一步（' + recoveryHint('E_BAD_ARG').retry + '）：' + recoveryHint('E_BAD_ARG').hint);
  assert.equal(classifyErrorCode(parsed.code).code, 'E_BAD_ARG');
  assert.ok(envelope.record.hint.length > 0, '既有 recovery 表应给出下一步提示');
});
