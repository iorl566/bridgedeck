// tools/migration/policy-equivalence.mjs —— W3.2 策略四字段等价证据（D7 的门禁输入）。
//
// BSK 的"100 个策略参数"实际是 4 个字段名（context_id / observation_id / expect / depends_on）。
// 我方路线：保持自研 context/lease 模型，在协议层逐字段实现并做差分断言：
//   - context_id  : cooperate.sync 签发；动作携带时校验 session/tab/epoch（更严：控制权转移失效）
//   - observation : sync 签发的一次性基线令牌；单次消费、新 sync 轮换（与 BSK 单次消费语义一致）
//   - depends_on  : 只接受本 daemon 签发过的 observation id（BSK 决策区域依赖的等价物）
//   - expect      : 输入前断言；daemon 用扩展 read 读字段再比较（text/value/checked/attribute/exists）
//
// 证据：运行 bb-daemon 集成测试 `policy_fields_input_assertions`（真实 daemon + WS 扩展 mock），
// 覆盖 expect 不满足/满足、dependsOn 未知、observation 单次消费四类断言。
//
// 用法：node tools/migration/policy-equivalence.mjs [--json]
// 产出：reports/surpass/policy-equivalence.json

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const OUT = path.join(ROOT, 'reports', 'surpass', 'policy-equivalence.json');
const WRAPPER = path.join(ROOT, '.tmp', 'bb-cargo.ps1');
const TEST = 'policy_fields_input_assertions';
const asJson = process.argv.includes('--json');

const command = `powershell -NoProfile -ExecutionPolicy Bypass -File .tmp/bb-cargo.ps1 test -p bb-daemon --test daemon_cli ${TEST}`;
const started = Date.now();
const result = fs.existsSync(WRAPPER)
  ? spawnSync(
      'powershell',
      ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', WRAPPER, 'test', '-p', 'bb-daemon', '--test', 'daemon_cli', TEST],
      { cwd: ROOT, encoding: 'utf8', timeout: 600000 },
    )
  : { status: 127, stdout: '', stderr: '缺 .tmp/bb-cargo.ps1（本地 cargo 包装器）' };
const elapsedMs = Date.now() - started;
const output = ((result.stdout || '') + (result.stderr || '')).trim();
const passed = result.status === 0 && /1 passed/.test(output);

const fields = {
  context_id: {
    enforced: true,
    semantics: 'cooperate.sync 签发；动作携带时校验 session/tab/epoch，控制权转移后失效',
    evidence: 'control_context::tests::records_and_validates_context + daemon_cli::context_from_sync_validates_and_invalidates_on_control_change',
  },
  observation_id: {
    enforced: true,
    semantics: '一次性基线令牌：单次消费；新 sync 轮换使旧令牌失效；会话结束清理',
    evidence: `control_context::tests::observation_is_single_use_and_rotated_by_sync + daemon_cli::${TEST}`,
  },
  depends_on: {
    enforced: true,
    semantics: '只接受本 daemon 签发过的 observation id（未签发 → E_CONTEXT_REQUIRED/depends_on_unknown）',
    evidence: `daemon_cli::${TEST}`,
  },
  expect: {
    enforced: true,
    semantics:
      '输入前断言：daemon 先向扩展 read 目标字段，再比较；不满足 → E_EXPECT_FAILED（text/value/checked/attribute/exists，≤16 项）',
    evidence: `daemon_cli::${TEST}`,
  },
};

const report = {
  schema: 'bridge.policy-equivalence/1',
  generatedAt: new Date().toISOString(),
  route: 'keep-own-model+differential',
  bskFields: ['context_id', 'observation_id', 'expect', 'depends_on'],
  fields,
  equivalence: passed,
  evidence: {
    command,
    test: TEST,
    exitCode: result.status,
    elapsedMs,
    tail: output.split('\n').slice(-4).join('\n'),
  },
  note: passed
    ? '四字段均在协议层实现且断言可复跑；无静默忽略'
    : '测试未通过：策略字段等价不成立，D7 必须保持红',
};

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) console.log(JSON.stringify(report, null, 2));
else {
  console.log(`策略四字段等价：${passed ? 'PASS' : 'FAIL'}（${elapsedMs} ms）`);
  for (const [name, item] of Object.entries(fields)) console.log(`  ${name.padEnd(14)} enforced=${item.enforced}`);
  console.log(`报告：${path.relative(ROOT, OUT)}`);
}

process.exitCode = passed ? 0 : 1;
