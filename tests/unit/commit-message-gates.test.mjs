// tests/unit/commit-message-gates.test.mjs —— 提交信息与提交身份检查的守护测试。
// 覆盖：干净消息放行、植入的敏感消息拦截（字符串动态拼接，避免测试源码自身被内容门禁命中）、
// 提交身份检查、以及当前仓库全部可达提交/tag 的 --all 检查通过。
import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { checkMessage, checkIdentity } from '../../tools/commit-msg-check.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const gitAvailable = (() => {
  try { execFileSync('git', ['--version'], { stdio: 'ignore' }); return true; } catch { return false; }
})();

test('提交信息检查：中性提交放行（发布、功能、修复、文档、初始化等）', () => {
  for (const message of [
    'release: BridgeDeck 0.4.6',
    'feat: 更新 CLI、daemon',
    'fix: 修复 read 上限相关问题',
    'docs: 整理版本记录与仓库说明',
    'chore: 初始化项目工作区',
    'fix: 修复对比度问题',
    'perf: 优化 工具',
    'test: 更新测试',
  ]) {
    assert.deepEqual(checkMessage(message), [], '干净提交信息被误拦：' + message);
  }
});

test('提交信息检查：拦截第三方名称、外部版本口径、内部编号与过程用语', () => {
  const badMessages = [
    ['feat: 对齐 ', '0.7', '.1'].join(''),
    ['fix: 清理', '第三方', '名称'].join(''),
    ['chore: 更新 ', 'B', 'SK 兼容'].join(''),
    ['chore: 更新', '竞', '品'].join(''),
    ['chore: 参考', '镜像'].join(''),
    ['chore: 更新', '内部', '资料'].join(''),
    ['chore: 更新', '内部', '记录'].join(''),
    ['chore: 更新 D', '8', ' 记录'].join(''),
    ['fix: 更新 R', '22', ' 逻辑'].join(''),
    ['docs: 第', '三', '批'].join(''),
    ['chore: 更新', '门', '禁'].join(''),
    ['fix: 修复 ', 'baseline', ' 记录'].join(''),
    ['chore: 参考', '镜像', '目录'].join(''),
    ['chore: 更新 ', '2.', '0 对齐'].join(''),
  ];
  for (const message of badMessages) {
    assert.ok(checkMessage(message).length > 0, '敏感提交信息未被拦截：' + message);
  }
});

test('提交信息检查：正文与 Co-authored-by 同样检查', () => {
  const body = ['chore: 更新文档', '', '补充 ' + '内部' + '资料'].join('\n');
  assert.ok(checkMessage(body).some((hit) => hit.line === 3), '正文中的敏感词未被检查');
  const coauthor = ['chore: 更新文档', '', 'Co-authored-by: ' + 'Clau' + 'de <x@example.test>'].join('\n');
  assert.ok(checkMessage(coauthor).length > 0, 'Co-authored-by 中的工具名未被拦截');
});

test('提交身份检查：AI/第三方工具名被拦截，项目身份放行', () => {
  const bad = checkIdentity(['Clau', 'de'].join(''), ['noreply@anthro', 'pic.com'].join(''));
  assert.ok(bad.length > 0, '第三方/工具身份未被拦截');
  assert.deepEqual(checkIdentity('BridgeDeck', 'release@bridgedeck.local'), []);
  assert.deepEqual(checkIdentity('BridgeDeck Dev', 'dev@browser-bridge.local'), []);
  assert.deepEqual(checkIdentity('iorl566', '90695514+iorl566@users.noreply.github.com'), []);
});

test('当前仓库全部可达提交与 tag 通过提交信息/身份检查（--all）', { skip: !gitAvailable && '当前环境没有 git' }, () => {
  const out = execFileSync(process.execPath, ['tools/commit-msg-check.mjs', '--all'], { cwd: ROOT, encoding: 'utf8', maxBuffer: 16 * 1024 * 1024 });
  assert.match(out, /commit-msg-check: OK/, out.slice(0, 300));
});
