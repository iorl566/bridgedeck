// tools/migration/gate.mjs —— 一条命令复现 G0/G1/G2 的全部门禁证据。
//
// 为什么需要：每个 Gate 的证据散在多个脚本里，评审时要记住 6 条命令、还要按顺序跑。
// 这个 runner 把顺序、判定、证据落盘统一起来，任何一步失败都会让它非 0 退出。
//
// 用法：
//   node tools/migration/gate.mjs              # 跑全部（约 2-4 分钟）
//   node tools/migration/gate.mjs --only=g1    # 只跑某一组
//   node tools/migration/gate.mjs --json       # 写 reports/gate.json
//
// 退出码：0 全部 PASS/SKIP；1 有 FAIL。
//
// 说明：SKIP 不等于通过。SKIP 只应出现在"本机缺工具/缺二进制"这类环境原因上，
// 报告里会把 SKIP 单独列出来，避免被读成"绿"。

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const REPORT_PATH = path.join(ROOT, 'reports', 'gate.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const only = (argv.find((a) => a.startsWith('--only=')) || '').slice('--only='.length) || null;

const GATE = [
  {
    group: 'g0',
    id: 'contract-freeze',
    label: '协议契约冻结无漂移',
    cmd: [NODE, ['tools/protocol-freeze.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'mcp-contract-freeze',
    label: 'MCP 工具面契约冻结无漂移',
    cmd: [NODE, ['tools/mcp-freeze.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'recovery-contract-freeze',
    label: '恢复剧本契约冻结无漂移',
    cmd: [NODE, ['tools/recovery-freeze.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'status-template-freeze',
    label: 'status 模板契约冻结无漂移',
    cmd: [NODE, ['tools/status-freeze.mjs', '--check']],
  },
  {
    group: 'g1',
    id: 'warm-status-bsk',
    retries: 2,
    label: 'G1 BSK 0.6.0 warm status 基线（真实二进制）',
    cmd: [NODE, ['tools/migration/warm-bsk.mjs', '--json', '--out=reports/gate/warm-bsk.json']],
  },
  {
    group: 'g1',
    id: 'warm-status-rust',
    retries: 2,
    label: 'G1 全 Rust 路径 warm status（bb-cli → bb-daemon）',
    cmd: [NODE, ['tools/migration/warm-rust.mjs', '--json', '--out=reports/gate/warm-rust.json']],
  },
  {
    group: 'g0',
    id: 'switch-rollback-drill',
    label: '开关与回退演练（BB_CORE / BB_MCP_BIN / BB_HOME_RS）',
    cmd: [NODE, ['tools/migration/drill-switches.mjs', '--json']],
  },
  {
    group: 'g0',
    id: 'cli-contract-freeze',
    label: 'CLI 命令面契约与全局标志集合无漂移',
    cmd: [NODE, ['tools/cli-freeze.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'cli-flags-freeze',
    label: 'CLI 全局标志集合无漂移（103 开关 + 231 带值项）',
    cmd: [NODE, ['tools/cli-flags-freeze.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'schema-freeze',
    label: '方法参数 schema 冻结无漂移（155 方法 / 17 带必填）',
    cmd: [NODE, ['tools/schema-freeze.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'sbom-fresh',
    label: 'SBOM 与 Cargo.lock 一致（无漂移）',
    cmd: [NODE, ['tools/sbom.mjs', '--check']],
  },
  {
    group: 'g0',
    id: 'fuzz-inputs',
    label: '输入健壮性（随机 argv + 畸形 WS 帧，不得崩溃）',
    cmd: [NODE, ['tools/migration/fuzz-inputs.mjs', '--iterations=120', '--json', '--out=reports/gate/fuzz-inputs.json']],
  },
  {
    group: 'g0',
    id: 'bb-home-guard',
    label: 'BB_HOME 事故防护静态检查',
    cmd: [NODE, ['ci/check-bb-home.mjs']],
  },
  {
    group: 'g0',
    id: 'rust-gate',
    label: 'Rust fmt/clippy/test（本地等价门禁）',
    cmd: [
      'powershell',
      ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', path.join(ROOT, 'ci', 'rust', 'local-gate.ps1')],
    ],
    // local-gate 无 cargo 时 exit 0 且输出 SKIP —— 用输出关键字识别，不把 SKIP 当 PASS
    skipWhen: (out) => /\bRESULT: SKIP\b/.test(out),
  },
  {
    group: 'g1',
    id: 'cli-coverage',
    label: 'Rust CLI 命令面覆盖率不低于冻结下限（逐步上调）',
    cmd: [NODE, ['tools/migration/diff-cli-matrix.mjs', '--min-coverage=90']],
  },
  {
    group: 'g1',
    id: 'cli-coverage-with-daemon',
    label: 'Rust CLI 在 daemon 在线时与 Node 逐命令一致（捕获错误方法名）',
    cmd: [NODE, ['tools/migration/diff-cli-matrix-daemon.mjs', '--json']],
  },
  {
    group: 'g1',
    id: 'cli-diff-replay',
    label: 'G1 CLI 差分（真实 daemon）',
    cmd: [NODE, ['tools/migration/diff-replay.mjs', '--json']],
  },
  {
    group: 'g1',
    id: 'cli-diff-mock',
    label: 'G1 CLI 差分（mock daemon，成功路径）',
    cmd: [NODE, ['tools/migration/diff-mock.mjs', '--json']],
  },
  {
    group: 'g1',
    id: 'warm-status',
    label: 'G1 warm status 延迟',
    cmd: [NODE, ['tools/migration/warm-status.mjs', '--json']],
  },
  {
    group: 'g1',
    id: 'startup-floor',
    retries: 2,
    label: '冷启动是否已到 OS 进程创建地板（对比最小 Rust 二进制）',
    cmd: [NODE, ['tools/migration/startup-floor.mjs', '--n=30', '--json', '--out=reports/gate/startup-floor.json']],
  },
  {
    group: 'g1',
    id: 'startup-spike',
    retries: 2,
    label: 'G1 冷启动下限',
    cmd: [NODE, ['tools/migration/startup-spike.mjs', '--json', '--n=40', '--out=reports/gate/startup-spike.json']],
  },
  {
    group: 'g2',
    id: 'mcp-diff',
    label: 'G2 MCP 差分（Node vs Rust）',
    cmd: [NODE, ['tools/migration/diff-mcp.mjs', '--json']],
  },
  {
    group: 'g2',
    id: 'mcp-bench',
    label: 'G2 MCP 启动/延迟/内存对照',
    cmd: [NODE, ['tools/migration/mcp-bench.mjs', '--json', '--out=reports/gate/mcp-bench.json']],
  },
  {
    group: 'g3',
    id: 'daemon-coverage',
    label: 'daemon 方法面覆盖不低于冻结下限（local 方法已 100%）',
    cmd: [NODE, ['tools/migration/diff-daemon-matrix.mjs', '--min-coverage=95']],
  },
  {
    group: 'g3',
    id: 'ws-extension-e2e',
    label: '扩展 WS 端点端到端（握手/hello/ping/注册/注销）',
    retries: 1,
    cmd: [NODE, ['tools/migration/ws-e2e.mjs', '--json']],
  },
  {
    group: 'g3',
    id: 'daemon-shadow-diff',
    label: 'G3 daemon 影子差分（Node vs Rust，缺二进制则 SKIP）',
    cmd: [NODE, ['tools/migration/diff-daemon.mjs', '--json']],
  },
  {
    group: 'g3',
    id: 'concurrency-compare',
    label: 'CLI 并发对比 vs BSK 0.6.0（墙钟不劣于 1.5×）',
    cmd: [NODE, ['tools/migration/concurrency-compare.mjs', '--concurrency=8', '--rounds=1', '--out=reports/phase3/concurrency-gate.json', '--json']],
  },
  {
    group: 'g4',
    id: 'acceptance-no-drift',
    label: '验收单与报告一致（docs/MIGRATION-ACCEPTANCE.md 不许手改）',
    cmd: [NODE, ['tools/migration/acceptance.mjs', '--check']],
  },
  {
    group: 'g4',
    id: 'evidence-no-drift',
    label: '最终证据表与报告一致（docs/MIGRATION-FINAL-EVIDENCE.md 不许手改）',
    retries: 1,
    cmd: [NODE, ['tools/migration/final-evidence.mjs', '--check']],
  },
  {
    group: 'g3',
    id: 'reliability-summary',
    label: '可靠性证据汇总（累计请求/失败/泄漏）',
    cmd: [NODE, ['tools/migration/reliability-summary.mjs', '--json', '--out=reports/gate/reliability-summary.json']],
  },
  {
    group: 'g3',
    id: 'daemon-soak-short',
    label: 'G3 Rust daemon 规模/泄漏（缩短版，非 72h）',
    cmd: [NODE, ['tools/migration/daemon-soak.mjs', '--requests=2000', '--concurrency=32', '--out=reports/gate/daemon-soak.json', '--running-marker=reports/gate/soak-running.json', '--json']],
  },
];

const steps = GATE.filter((s) => !only || s.group === only);
const results = [];

for (const step of steps) {
  const [exe, args] = step.cmd;
  const attempts = (step.retries ?? 0) + 1;
  const started = Date.now();
  let run = null;
  let out = '';
  let status = 'FAIL';
  let attemptUsed = 0;
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    attemptUsed = attempt + 1;
    run = spawnSync(exe, args, {
      cwd: ROOT,
      encoding: 'utf8',
      timeout: 15 * 60_000,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, NO_COLOR: '1' },
    });
    out = `${run.stdout || ''}${run.stderr || ''}`;
    status = run.status === 0 ? 'PASS' : 'FAIL';
    if (status === 'PASS' && step.skipWhen && step.skipWhen(out)) status = 'SKIP';
    // 证据脚本用 exit 2 表示 SKIP（缺二进制/环境不可用）
    if (run.status === 2) status = 'SKIP';
    // 子步骤里有被跳过的检查（例如本机没装 cargo-deny）：整体仍是"已执行的都过了"，
    // 但不能标成纯 PASS —— 否则报告会让人以为 deny/audit 也验过了。
    if (status === 'PASS' && /RESULT: PASS-WITH-SKIP/.test(out)) status = 'PASS-WITH-SKIP';
    // 只有 FAIL 才重试（PASS/SKIP 都算终态）
    if (status !== 'FAIL') break;
  }
  const elapsed = Date.now() - started;
  results.push({
    group: step.group,
    id: step.id,
    label: step.label,
    status,
    exitCode: run ? run.status : null,
    attempts: attemptUsed,
    elapsedMs: elapsed,
    tail: out.trim().split(/\r?\n/).slice(-40),
  });
  // 失败证据落盘：便于定位 clippy/test 等步骤的完整输出（不依赖 tail 截断）。
  try {
    fs.mkdirSync(path.join(ROOT, 'reports', 'gate'), { recursive: true });
    fs.writeFileSync(path.join(ROOT, 'reports', 'gate', step.id + '.log'), out, 'utf8');
  } catch { /* 证据落盘失败不影响门禁判定 */ }
  const mark = status === 'FAIL' ? 'FAIL' : status;
  if (!asJson) {
    process.stdout.write(`${mark}  [${step.group}] ${step.id}  (${elapsed}ms)\n`);
    if (status !== 'PASS') {
      for (const line of results[results.length - 1].tail) process.stdout.write(`      ${line}\n`);
    }
  }
}

const tally = {
  pass: results.filter((r) => r.status === 'PASS').length,
  passWithSkip: results.filter((r) => r.status === 'PASS-WITH-SKIP').length,
  skip: results.filter((r) => r.status === 'SKIP').length,
  fail: results.filter((r) => r.status === 'FAIL').length,
};
const verdict = tally.fail ? 'FAIL' : tally.skip || tally.passWithSkip ? 'PASS-WITH-SKIP' : 'PASS';
const report = {
  schema: 'bridge.gate/1',
  generatedAt: new Date().toISOString(),
  filter: only,
  verdict,
  tally,
  steps: results,
};
fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) {
  process.stdout.write(JSON.stringify(report, null, 2) + '\n');
} else {
  console.log('');
  console.log(`RESULT: ${verdict}（PASS ${tally.pass} / PASS-WITH-SKIP ${tally.passWithSkip} / SKIP ${tally.skip} / FAIL ${tally.fail}）`);
  if (tally.passWithSkip || tally.skip) {
    const soft = results.filter((r) => r.status === 'SKIP' || r.status === 'PASS-WITH-SKIP');
    console.log('不算完整通过：' + soft.map((r) => `${r.id}(${r.status})`).join(', '));
  }
  console.log(`报告：${path.relative(ROOT, REPORT_PATH)}`);
}
process.exitCode = tally.fail ? 1 : 0;
