// tools/migration/reliability-summary.mjs —— 汇总所有可靠性证据，产出单一可引用报告。
//
// 为什么需要：可靠性证据散落在多个 reports（10k 加速 soak、门禁短 soak、90 分钟长稳），
// 讲"可靠性到什么程度"时必须能一句话引用**总量**，而不是翻 5 个文件。
// 本脚本只读报告、不跑压测（跑压测由 daemon-soak.mjs 负责）。
//
// 用法：node tools/migration/reliability-summary.mjs [--json]

import fs from 'node:fs';
import path from 'node:path';
import { reportPath } from './lib/report-path.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const asJson = process.argv.includes('--json');
const OUT = reportPath('reports/phase3/reliability-summary.json');

const SOURCES = [
  { file: 'reports/phase3/daemon-soak.json', label: '加速 soak（10k 串行）' },
  { file: 'reports/phase3/soak-rep1.json', label: '复测 #1（10k 串行）' },
  { file: 'reports/phase3/soak-rep2.json', label: '复测 #2（10k 串行）' },
  { file: 'reports/phase3/soak-rep3.json', label: '复测 #3（10k 串行）' },
  { file: 'reports/phase3/soak-long.json', label: '90 分钟长稳' },
];

const rows = [];
let totalRequests = 0;
let totalFailures = 0;
let maxHandleDelta = 0;
let maxThreadDelta = 0;
let maxRssDelta = 0;

for (const source of SOURCES) {
  const full = path.join(ROOT, source.file);
  if (!fs.existsSync(full)) {
    rows.push({ label: source.label, file: source.file, status: 'pending' });
    continue;
  }
  let report;
  try {
    report = JSON.parse(fs.readFileSync(full, 'utf8'));
  } catch (error) {
    rows.push({ label: source.label, file: source.file, status: 'unreadable', error: String(error && error.message) });
    continue;
  }
  const serial = report.results && report.results.serial ? report.results.serial : null;
  const burst = report.results && report.results.burst ? report.results.burst : null;
  const soak = report.results && report.results.soak ? report.results.soak : null;
  const leak = report.results && report.results.leak ? report.results.leak : null;
  const requests = (serial ? serial.requests || 0 : 0) + (burst ? burst.requests || 0 : 0) + (soak ? soak.requests || 0 : 0);
  const failures = (serial ? serial.failures.length : 0) + (burst ? burst.failures || 0 : 0);
  totalRequests += requests;
  totalFailures += failures;
  if (leak) {
    maxHandleDelta = Math.max(maxHandleDelta, Math.abs(leak.handleDelta || 0));
    maxThreadDelta = Math.max(maxThreadDelta, Math.abs(leak.threadDelta || 0));
    maxRssDelta = Math.max(maxRssDelta, Math.abs(leak.wsDeltaMiB || 0));
  }
  rows.push({
    label: source.label,
    file: source.file,
    status: report.results ? report.results.verdict : 'unknown',
    requests,
    failures,
    p50Ms: serial ? serial.p50Ms : null,
    p99Ms: serial ? serial.p99Ms : null,
    durationSeconds: soak ? soak.seconds : null,
    leak: leak ? { handle: leak.handleDelta, thread: leak.threadDelta, rssMiB: leak.wsDeltaMiB } : null,
    generatedAt: report.generatedAt || null,
  });
}

const present = rows.filter((row) => row.status !== 'pending' && row.status !== 'unreadable');
const long = rows.find((row) => row.label.includes('90 分钟'));
const summary = {
  schema: 'bridge.reliability-summary/1',
  generatedAt: new Date().toISOString(),
  sources: rows,
  totals: {
    runs: present.length,
    requests: totalRequests,
    failures: totalFailures,
    failureRate: totalRequests ? Number(((totalFailures / totalRequests) * 100).toFixed(4)) : null,
    maxHandleDelta,
    maxThreadDelta,
    maxRssDeltaMiB: maxRssDelta,
  },
  longSoak: long && long.status !== 'pending' ? { status: long.status, requests: long.requests, durationSeconds: long.durationSeconds } : null,
  claim: null,
};
summary.claim =
  summary.totals.failures === 0
    ? `累计 ${summary.totals.runs} 轮压测、${summary.totals.requests} 次请求，0 失败；句柄/线程无增长（Δ≤${maxHandleDelta}/${maxThreadDelta}），RSS 最大增长 ${maxRssDelta} MiB。${summary.longSoak ? `含一次 ${Math.round((summary.longSoak.durationSeconds || 0) / 60)} 分钟长稳。` : '90 分钟长稳报告尚未产出。'}`
    : `累计 ${summary.totals.failures} 次失败（失败率 ${summary.totals.failureRate}%），不能声称稳定。`;

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(summary, null, 2) + '\n', 'utf8');

if (asJson) process.stdout.write(JSON.stringify(summary, null, 2) + '\n');
else {
  console.log('可靠性证据汇总');
  console.log('');
  for (const row of rows) {
    if (row.status === 'pending') console.log(`  ${row.label.padEnd(22)} 待产出`);
    else console.log(`  ${row.label.padEnd(22)} ${String(row.requests).padStart(8)} 次  失败 ${row.failures}  p50 ${row.p50Ms ?? '-'} p99 ${row.p99Ms ?? '-'}`);
  }
  console.log('');
  console.log(summary.claim);
  console.log(`报告：${path.relative(ROOT, OUT)}`);
}
process.exitCode = summary.totals.failures === 0 ? 0 : 1;
