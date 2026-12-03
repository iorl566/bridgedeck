// tests/unit/e2e-harness.test.mjs —— E2E 包装器的两个稳定性约束（源码守护）：
// 1) CLI 包装器的看门狗必须给命令自身的 --timeout 留出余量（否则 180s/240s 的截图会被 90s 杀掉，
//    stdout 为空并留下未确认账本）；
// 2) cliJson 必须对 E_SESSION_PAUSED / E_LEDGER_PENDING 做一次显式自愈重试（测试侧，不是产品行为）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SOURCE = fs.readFileSync(path.join(ROOT, 'tools', 'e2e.mjs'), 'utf8');

test('CLI 看门狗尊重命令自身 --timeout', () => {
  assert.match(SOURCE, /const timeoutIndex = args\.indexOf\('--timeout'\)/, '缺少 --timeout 解析');
  assert.match(SOURCE, /Math\.max\(timeoutMs, declared \+ 20000\)/, '看门狗应按声明预算加余量');
  const timerLine = /const timer = setTimeout\(\(\) => \{[\s\S]{0,120}?\}, watchdogMs\);/.exec(SOURCE);
  assert.ok(timerLine, '定时器必须使用 watchdogMs 而不是裸 timeoutMs');
});

test('cliJson 自愈受 pauseExpectation 负向断言豁免限制', () => {
  assert.match(SOURCE, /let pauseExpectation = false;/, '缺少 pauseExpectation 开关');
  assert.match(SOURCE, /const healPaused = !pauseExpectation;/, '暂停自愈必须受负向断言开关约束');
  assert.match(SOURCE, /code === 'E_SESSION_PAUSED' && healPaused/, '暂停自愈条件缺失');
  assert.match(SOURCE, /code === 'E_LEDGER_PENDING' && healable/, '账本自愈必须限定 navigate/open');
  assert.match(SOURCE, /\['session', 'resume', '--session', sessionId\]/, '暂停必须 session resume');
  assert.match(SOURCE, /'ledger', 'resolve', String\(ledgerId\), '--outcome', 'abandoned'/, '账本必须显式 resolve');
  assert.match(SOURCE, /console\.log\('  HEAL ' \+ code/, '自愈必须可见');
  // 两个负向用例必须显式打开开关（否则被救活）。
  const blocks = SOURCE.match(/pauseExpectation = true;/g) || [];
  assert.ok(blocks.length >= 2, '20s2/23h6 两个负向断言都要打开 pauseExpectation');
});
