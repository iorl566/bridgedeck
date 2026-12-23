// tests/unit/cli-aliases.test.mjs —— 0.7.1 C7：命令别名（goto/eval/js/scroll/wait/back/forward、tab ls/rm/switch）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import {
  COMMAND_ALIASES,
  TAB_SUB_ALIASES,
  normalizeCommandAliases,
  normalizeHelpTopic,
} from '../../cli/lib/command-aliases.mjs';
import { parsePlanTokens } from '../../cli/lib/plan-shorthand.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const run = (args) => spawnSync(process.execPath, [CLI, ...args], { cwd: ROOT, encoding: 'utf8', timeout: 20000 });

test('normalizeCommandAliases：命令与 tab 子命令归一，不改入参', () => {
  assert.deepEqual(normalizeCommandAliases(['goto', 'https://a']), ['navigate', 'https://a']);
  assert.deepEqual(normalizeCommandAliases(['eval', '1+1']), ['evaluate', '1+1']);
  assert.deepEqual(normalizeCommandAliases(['js', '1+1']), ['evaluate', '1+1']);
  assert.deepEqual(normalizeCommandAliases(['scroll', '@e1']), ['scroll-to', '@e1']);
  assert.deepEqual(normalizeCommandAliases(['wait', '#done']), ['wait-for-element', '#done']);
  assert.deepEqual(normalizeCommandAliases(['back']), ['navigate-back']);
  assert.deepEqual(normalizeCommandAliases(['forward']), ['navigate-forward']);
  assert.deepEqual(normalizeCommandAliases(['tab', 'ls']), ['tab', 'list']);
  assert.deepEqual(normalizeCommandAliases(['tab', 'rm', '3']), ['tab', 'close', '3']);
  assert.deepEqual(normalizeCommandAliases(['tab', 'switch', '3']), ['tab', 'select', '3']);
  assert.deepEqual(normalizeCommandAliases(['tab', 'list']), ['tab', 'list']);
  assert.deepEqual(normalizeCommandAliases(['status']), ['status']);
  assert.deepEqual(normalizeCommandAliases([]), []);
  const original = ['tab', 'ls'];
  normalizeCommandAliases(original);
  assert.deepEqual(original, ['tab', 'ls'], '不应修改入参');
});

test('别名表与 help topic 归一', () => {
  assert.equal(COMMAND_ALIASES.goto, 'navigate');
  assert.equal(TAB_SUB_ALIASES.rm, 'close');
  assert.equal(normalizeHelpTopic('goto'), 'navigate');
  assert.equal(normalizeHelpTopic('eval'), 'evaluate');
  assert.equal(normalizeHelpTopic('observe'), 'observe');
});

test('黑盒：别名进入本地参数校验（不是“未知命令”）', () => {
  for (const [args, needle] of [
    [['goto'], '<url>'],
    [['eval'], '<expression>'],
    [['scroll'], '<ref|selector>'],
    [['wait'], '缺少目标'],
    [['tab', 'rm'], '<tabId>'],
    [['tab', 'switch'], '<tabId>'],
  ]) {
    const r = run(args);
    assert.equal(r.status, 2, args.join(' ') + ' 应本地参数错误：' + r.stderr.slice(0, 200));
    const output = String(r.stderr) + String(r.stdout);
    assert.ok(output.includes(needle), args.join(' ') + ' 错误应提示 ' + needle + '：' + output.slice(0, 200));
    assert.ok(!output.includes('未知命令'), args.join(' ') + ' 不应落到未知命令：' + output.slice(0, 200));
  }
});

test('黑盒：help goto 走 navigate 方法帮助；tab ls --help 走 tab 帮助', () => {
  const h = run(['help', 'goto']);
  assert.equal(h.status, 0);
  assert.match(String(h.stdout), /^navigate\s+scope=session/);
  const t = run(['tab', 'ls', '--help']);
  assert.equal(t.status, 0);
  assert.match(String(t.stdout), /^bridge tab —— /);
});

test('plan 简洁动作支持别名：scroll→scroll-to、eval→evaluate、wait→wait-for-element、goto→navigate', () => {
  assert.deepEqual(parsePlanTokens(['scroll', '@e1', 'eval', '1+1', 'wait', '#done', 'goto', 'https://example.com/']), [
    { method: 'scroll-to', params: { ref: '@e1' } },
    { method: 'evaluate', params: { expression: '1+1' } },
    { method: 'wait-for-element', params: { selector: '#done' } },
    { method: 'navigate', params: { url: 'https://example.com/' } },
  ]);
});
