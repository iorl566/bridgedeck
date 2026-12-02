// tools/migration/startup-spike.mjs —— Phase 1 启动可行性探针（lead 拥有）。
//
// 目的：回答一个 Go/No-Go 问题——Rust 版 bridge CLF 的冷启动能否达到
// `docs/RUST-MIGRATION-PLAN.md` §2 的目标（≤ BSK 0.6 实测的 50%）。
//
// 方法：与 reports/phase0/baseline.mjs 同口径（spawn → exit 的 wall time），
// 用**轮转**方式交替测各目标，避免某一轮的系统抖动只影响单个目标。
//
// 用法：
//   node tools/migration/startup-spike.mjs            # 人类可读摘要
//   node tools/migration/startup-spike.mjs --json     # 机器可读
//   node tools/migration/startup-spike.mjs --n=30
//
// 注意：这是"进程冷启动"（不清 OS 文件缓存），只用于本机同轮对照，不跨机比较。

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { reportPath } from './lib/report-path.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
/** canonical 报告（单独运行产生）；门禁会传 --out 写到 reports/gate/。 */
const REPORT_PATH = reportPath('reports/phase1/startup-spike.json');

const args = process.argv.slice(2);
const asJson = args.includes('--json');
const nArg = args.find((a) => a.startsWith('--n='));
const ROUNDS = nArg ? Math.max(1, Number.parseInt(nArg.slice(4), 10) || 0) : 20;

const BB_CLI = path.join(ROOT, 'target', 'release', 'bb-cli.exe');

const TARGETS = [
  {
    id: 'bb-cli-release',
    label: 'bb-cli (Rust, release)',
    exe: BB_CLI,
    argv: ['--version'],
    expectedStdout: '0.1.0',
  },
  {
    id: 'node-cli',
    label: 'BridgeDeck Node CLI',
    exe: NODE,
    argv: [path.join(ROOT, 'cli', 'bridge.mjs'), '--version'],
    expectedStdout: '0.4.5',
  },
  {
    id: 'bsk-0.6.0',
    label: 'BSK 0.6.0',
    exe: path.join(ROOT, '.ref', 'bsk-0.6.0-bin', 'bsk.exe'),
    argv: ['--version'],
    expectedStdout: 'bsk 0.6.0',
  },
  {
    id: 'bsk-0.5.0',
    label: 'BSK 0.5.0',
    exe: path.join(ROOT, 'ref', 'bsk-0.5.0-bin', 'bsk.exe'),
    argv: ['--version'],
    expectedStdout: null,
  },
  {
    id: 'bsk-0.4.2',
    label: 'BSK 0.4.2',
    exe: path.join(ROOT, '.ref', 'cli', 'bsk.exe'),
    argv: ['--version'],
    expectedStdout: null,
  },
];

function available(t) {
  return fs.existsSync(t.exe);
}

function measureOnce(t) {
  const started = process.hrtime.bigint();
  const r = spawnSync(t.exe, t.argv, {
    cwd: ROOT,
    encoding: 'utf8',
    timeout: 30000,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const ms = Number(process.hrtime.bigint() - started) / 1e6;
  return { ms, ok: r.status === 0, stdout: (r.stdout || '').trim(), stderr: (r.stderr || '').trim() };
}

function pct(sorted, p) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

const measured = TARGETS.filter(available);
const missing = TARGETS.filter((t) => !available(t)).map((t) => ({ id: t.id, exe: t.exe }));

const samples = new Map(measured.map((t) => [t.id, []]));
const failures = [];

// 轮转采集：每轮每个目标各测一次，减少系统性漂移。
for (let round = 0; round < ROUNDS; round += 1) {
  for (const t of measured) {
    const r = measureOnce(t);
    if (!r.ok) failures.push({ id: t.id, round, status: r.stderr || r.stdout });
    if (t.expectedStdout !== null && r.stdout !== t.expectedStdout) {
      failures.push({ id: t.id, round, expectedStdout: t.expectedStdout, actualStdout: r.stdout });
    }
    samples.get(t.id).push(Number(r.ms.toFixed(3)));
  }
}

const results = measured.map((t) => {
  const xs = [...samples.get(t.id)].sort((a, b) => a - b);
  const sum = xs.reduce((a, b) => a + b, 0);
  return {
    id: t.id,
    label: t.label,
    exe: path.relative(ROOT, t.exe),
    n: xs.length,
    minMs: xs[0] ?? null,
    p50Ms: pct(xs, 50),
    p95Ms: pct(xs, 95),
    meanMs: Number((sum / xs.length).toFixed(3)),
    maxMs: xs[xs.length - 1] ?? null,
  };
});

const byId = Object.fromEntries(results.map((r) => [r.id, r]));
const ours = byId['bb-cli-release'];
const bskBest = ['bsk-0.6.0', 'bsk-0.5.0', 'bsk-0.4.2']
  .map((id) => byId[id])
  .filter(Boolean)[0];

// 目标：≤ BSK 实测 p50 的 50%
const targetMs = bskBest ? Number((bskBest.p50Ms * 0.5).toFixed(3)) : null;

const report = {
  schema: 'bridge.startup-spike/1',
  generatedAt: new Date().toISOString(),
  rounds: ROUNDS,
  binary: fs.existsSync(BB_CLI) ? { path: path.relative(ROOT, BB_CLI), bytes: fs.statSync(BB_CLI).size } : null,
  results,
  missing,
  failures,
  verdict: {
    bskReference: bskBest ? { id: bskBest.id, p50Ms: bskBest.p50Ms } : null,
    targetMs,
    oursP50Ms: ours ? ours.p50Ms : null,
    meetsTarget: Boolean(ours && targetMs !== null && ours.p50Ms <= targetMs),
    headroomVsTargetMs: ours && targetMs !== null ? Number((targetMs - ours.p50Ms).toFixed(3)) : null,
    ratioVsBsk: ours && bskBest ? Number((ours.p50Ms / bskBest.p50Ms).toFixed(3)) : null,
  },
};

// 无条件写盘：canonical 报告必须由"单独运行"产生（门禁用 --out 写到 reports/gate/）
fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) {
  console.log(JSON.stringify(report, null, 2));
} else {
  console.log('启动可行性探针（Phase 1）——进程冷启动 p50，n=' + ROUNDS + '（轮转）');
  console.log('');
  console.log('目标（本机可比）'.padEnd(26) + 'p50(ms)'.padStart(10) + 'p95(ms)'.padStart(10) + 'min(ms)'.padStart(10));
  for (const r of results) {
    const name = r.id === 'bb-cli-release' ? `${r.label} ${r.exe}`.trim() : r.label;
    console.log(
      String(name).padEnd(26) + String(r.p50Ms).padStart(10) + String(r.p95Ms).padStart(10) + String(r.minMs).padStart(10),
    );
  }
  if (report.binary) console.log(`\n二进制：${report.binary.path}（${report.binary.bytes} 字节）`);
  const v = report.verdict;
  console.log('');
  if (v.bskReference && v.oursP50Ms !== null) {
    console.log(`BSK 参照：${v.bskReference.id} p50=${v.bskReference.p50Ms} ms`);
    console.log(`目标（BSK 的 50%）：${v.targetMs} ms`);
    console.log(`bb-cli p50：${v.oursP50Ms} ms（是 BSK 的 ${v.ratioVsBsk}×）`);
    console.log(
      v.meetsTarget
        ? `判定：达标，余量 ${v.headroomVsTargetMs} ms`
        : `判定：未达标，超出目标 ${Number((-v.headroomVsTargetMs).toFixed(3))} ms`,
    );
  } else {
    console.log('判定：缺少 BSK 参照或 bb-cli 产物，无法判定');
  }
  if (missing.length) console.log(`\n缺失目标：${missing.map((m) => m.id).join(', ')}`);
  if (failures.length) console.log(`\n异常样本：${failures.length} 条（见 --json）`);
}

process.exitCode = report.verdict.meetsTarget ? 0 : 1;
