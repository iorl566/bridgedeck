// tools/migration/single-exe-spike.mjs —— W1.7 单 exe 冷启动/体积门禁（B0 的 Go/No-Go）。
//
// 背景：交付收敛为单 exe 主线（docs/BSK-0.6.0-SURPASS-PLAN.md §3）。
// 风险是"把 daemon/MCP 链接进来会吃掉冷启动优势"，所以必须先测：
//   bb（multicall，链接 CLI/daemon/MCP） vs bb-cli（组件） vs BSK 0.6.0。
//
// 判定：
//   spike 门禁：bb p50 ≤ 0.60 × BSK p50（不过则先做静态数据延迟加载；两轮仍不过则回退多文件发布）
//   终态门禁：bb p50 ≤ 0.55 × BSK p50 且 bb p50 ≤ 9 ms
//
// 用法：node tools/migration/single-exe-spike.mjs [--n=120] [--json]\n// 口径：同轮交替采样 120 次取 p50（≥ R1 的 20+20 上沿；n<60 时 p50 抖动可达 ±0.02×）。
// 产出：reports/surpass/single-exe-spike.json

import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const REPORT = path.join(ROOT, 'reports', 'surpass', 'single-exe-spike.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const nArg = argv.find((a) => a.startsWith('--n='));
const ROUNDS = nArg ? Math.max(1, Number.parseInt(nArg.slice(4), 10) || 0) : 120;

const RELEASE = path.join(ROOT, 'target', 'release');
const TARGETS = [
  {
    id: 'bb-multicall',
    label: 'bb (multicall: cli+daemon+mcp)',
    exe: path.join(RELEASE, 'bb.exe'),
    args: ['--version'],
  },
  {
    id: 'bb-cli',
    label: 'bb-cli (component)',
    exe: path.join(RELEASE, 'bb-cli.exe'),
    args: ['--version'],
  },
  {
    id: 'bb-daemon',
    label: 'bb-daemon (component)',
    exe: path.join(RELEASE, 'bb-daemon.exe'),
    // daemon 没有 --version（探针只看进程启动成本，用 --help 走快路径）。
    args: ['--help'],
  },
  {
    id: 'bb-mcp',
    label: 'bb-mcp (component)',
    exe: path.join(RELEASE, 'bb-mcp.exe'),
    args: ['--version'],
  },
  {
    id: 'bsk',
    label: 'BSK 0.6.0',
    exe: path.join(ROOT, '.ref', 'bsk-0.6.0-bin', 'bsk.exe'),
    args: ['--version'],
  },
];

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function measure(exe, args = ['--version']) {
  const started = process.hrtime.bigint();
  const r = spawnSync(exe, args, {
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

const available = TARGETS.filter((t) => fs.existsSync(t.exe));
const missing = TARGETS.filter((t) => !fs.existsSync(t.exe)).map((t) => ({ id: t.id, exe: path.relative(ROOT, t.exe) }));
const samples = new Map(available.map((t) => [t.id, []]));
const failures = [];

// 轮转采集：同轮交替，避免系统抖动只落在单个目标上。
for (let round = 0; round < ROUNDS; round += 1) {
  for (const t of available) {
    const r = measure(t.exe, t.args);
    if (!r.ok) failures.push({ id: t.id, round, detail: r.stderr || r.stdout });
    samples.get(t.id).push(Number(r.ms.toFixed(3)));
  }
}

const results = available.map((t) => {
  const xs = [...samples.get(t.id)].sort((a, b) => a - b);
  const sum = xs.reduce((a, b) => a + b, 0);
  return {
    id: t.id,
    label: t.label,
    exe: path.relative(ROOT, t.exe),
    bytes: fs.statSync(t.exe).size,
    sha256: sha256(t.exe),
    versionLine: (() => {
      try {
        return measure(t.exe, t.args).stdout;
      } catch {
        return null;
      }
    })(),
    n: xs.length,
    minMs: xs[0] ?? null,
    p50Ms: pct(xs, 50),
    p95Ms: pct(xs, 95),
    meanMs: Number((sum / xs.length).toFixed(3)),
    maxMs: xs[xs.length - 1] ?? null,
  };
});

const byId = Object.fromEntries(results.map((r) => [r.id, r]));
const multicall = byId['bb-multicall'];
const componentSum = ['bb-cli', 'bb-daemon', 'bb-mcp']
  .map((id) => byId[id])
  .filter(Boolean)
  .reduce((sum, item) => sum + item.bytes, 0);
const bsk = byId.bsk;

const ratioVsBsk = multicall && bsk ? Number((multicall.p50Ms / bsk.p50Ms).toFixed(3)) : null;
const spikeGate = Boolean(ratioVsBsk !== null && ratioVsBsk <= 0.6);
const finalGate = Boolean(ratioVsBsk !== null && ratioVsBsk <= 0.55 && multicall.p50Ms <= 9);
const sizeRatioVsBsk = multicall && bsk ? Number((multicall.bytes / bsk.bytes).toFixed(4)) : null;
const sizeBudget = Boolean(multicall && multicall.bytes <= 8 * 1024 * 1024 && sizeRatioVsBsk <= 0.3);

const report = {
  schema: 'bridge.single-exe-spike/1',
  generatedAt: new Date().toISOString(),
  rounds: ROUNDS,
  targets: results,
  missing,
  failures,
  verdict: {
    ratioVsBsk,
    spikeGateRatio: 0.6,
    finalGateRatio: 0.55,
    finalGateAbsoluteMs: 9,
    spikeGate,
    finalGate,
    componentBytesSum: componentSum || null,
    multicallBytes: multicall ? multicall.bytes : null,
    bskBytes: bsk ? bsk.bytes : null,
    sizeRatioVsBsk,
    sizeBudget,
    note: spikeGate ? 'spike 通过：允许继续单 exe 主线' : 'spike 未通过：先延迟加载静态数据，仍不过则回退多文件发布',
  },
};

fs.mkdirSync(path.dirname(REPORT), { recursive: true });
fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) {
  console.log(JSON.stringify(report, null, 2));
} else {
  console.log(`单 exe 冷启动/体积探针（n=${ROUNDS}，轮转）`);
  console.log('');
  console.log('目标'.padEnd(34) + 'p50(ms)'.padStart(10) + 'p95(ms)'.padStart(10) + 'bytes'.padStart(12));
  for (const r of results) {
    console.log(String(r.label).padEnd(34) + String(r.p50Ms).padStart(10) + String(r.p95Ms).padStart(10) + String(r.bytes).padStart(12));
  }
  console.log('');
  if (ratioVsBsk !== null) {
    console.log(`bb/BSK 冷启动比：${ratioVsBsk}×（spike 门 ≤0.60×，终态门 ≤0.55× 且 ≤9 ms）`);
    console.log(`bb 体积：${multicall.bytes} B；三组件合计：${componentSum} B；BSK：${bsk.bytes} B（比 ${sizeRatioVsBsk}×）`);
    console.log(`判定：spike=${spikeGate ? 'PASS' : 'FAIL'}；final=${finalGate ? 'PASS' : 'FAIL'}；size=${sizeBudget ? 'PASS' : 'FAIL'}`);
  } else {
    console.log('判定：缺少 bb 或 BSK 产物，无法判定');
  }
  if (missing.length) console.log(`缺失：${missing.map((m) => m.id).join(', ')}`);
  if (failures.length) console.log(`异常样本：${failures.length} 条`);
  console.log(`报告：${path.relative(ROOT, REPORT)}`);
}

process.exitCode = spikeGate ? 0 : 1;
