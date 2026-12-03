// tools/migration/soak-summary.mjs —— 把 daemon-soak 的结果文件汇总成可读摘要（D5/可靠性报告用）。
//
// 用法：
//   node tools/migration/soak-summary.mjs                          # 默认读 reports/phase3/soak-72h.json
//   node tools/migration/soak-summary.mjs --in reports/phase3/soak-90m.json
//   node tools/migration/soak-summary.mjs --in reports/phase3/soak-90m.json --json
//
// 输出：时长、请求数、失败数、RSS 斜率（MiB/24h）、句柄 Δ、首末小时 p99（若报告里有分窗延迟）。
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
function arg(name, fallback) {
  const index = process.argv.indexOf(name);
  return index >= 0 && process.argv[index + 1] ? process.argv[index + 1] : fallback;
}

const input = path.resolve(ROOT, arg('--in', 'reports/phase3/soak-72h.json'));
const asJson = process.argv.includes('--json');
if (!fs.existsSync(input)) {
  console.error('缺少 soak 报告：' + path.relative(ROOT, input));
  process.exit(2);
}
const report = JSON.parse(fs.readFileSync(input, 'utf8'));
const results = report.results || {};
const soak = results.soak || {};
const serial = results.serial || {};
const leak = results.leak || {};
const samples = Array.isArray(report.samples) ? report.samples : [];
const first = samples[0] || {};
const last = samples[samples.length - 1] || {};
const seconds = Number(soak.seconds ?? report.seconds ?? report.plan?.seconds ?? report.elapsedSec ?? 0);
const hours = seconds / 3600;
const rssGrowth = Number(last.wsMiB ?? 0) - Number(first.wsMiB ?? 0);
const rssSlopePer24h = hours > 0 ? (rssGrowth / hours) * 24 : null;
const handleDelta = Number.isFinite(Number(leak.handleDelta))
  ? Number(leak.handleDelta)
  : Number(last.handles ?? 0) - Number(first.handles ?? 0);
const latencies = Array.isArray(report.latencyWindows) ? report.latencyWindows : [];
const p99 = (row) => (row && (row.p99 ?? row.p99Ms)) ?? null;
const firstHourP99 = latencies.length ? p99(latencies[0]) : null;
const lastHourP99 = latencies.length ? p99(latencies[latencies.length - 1]) : null;

const summary = {
  input: path.relative(ROOT, input),
  fullSoak: report.fullSoak === true || results.fullSoak === true,
  seconds,
  hours: Number(hours.toFixed(2)),
  requests: Number(soak.requests ?? report.requests ?? 0),
  failures: Number(soak.failures ?? report.failures ?? 0),
  samples: samples.length,
  rssStartMiB: Number(first.wsMiB ?? 0),
  rssEndMiB: Number(last.wsMiB ?? 0),
  rssSlopeMiBPer24h: rssSlopePer24h === null ? null : Number(rssSlopePer24h.toFixed(3)),
  handlesStart: Number(first.handles ?? 0),
  handlesEnd: Number(last.handles ?? 0),
  handleDelta,
  threadDelta: Number.isFinite(Number(leak.threadDelta)) ? Number(leak.threadDelta) : null,
  rpcP50Ms: serial.p50Ms ?? null,
  rpcP99Ms: serial.p99Ms ?? null,
  rpcFailures: Array.isArray(serial.failures) ? serial.failures.length : null,
  firstHourP99,
  lastHourP99,
  p99GrowthRatio:
    firstHourP99 && lastHourP99 ? Number((lastHourP99 / firstHourP99).toFixed(3)) : null,
};

if (asJson) {
  console.log(JSON.stringify(summary, null, 2));
  process.exit(0);
}
console.log('soak 报告：' + summary.input);
console.log(`  时长 ${summary.seconds}s（${summary.hours}h）fullSoak=${summary.fullSoak}`);
console.log(`  请求 ${summary.requests}，失败 ${summary.failures}，采样点 ${summary.samples}`);
console.log(`  RSS ${summary.rssStartMiB} → ${summary.rssEndMiB} MiB（斜率 ${summary.rssSlopeMiBPer24h} MiB/24h）`);
console.log(`  句柄 ${summary.handlesStart} → ${summary.handlesEnd}（Δ${summary.handleDelta}）`);
console.log(`  首末小时 p99：${summary.firstHourP99} → ${summary.lastHourP99}（比值 ${summary.p99GrowthRatio}）`);
if (summary.rpcP50Ms !== null) console.log(`  RPC 串行：p50 ${summary.rpcP50Ms}ms / p99 ${summary.rpcP99Ms}ms（失败 ${summary.rpcFailures}）`);
if (summary.threadDelta !== null) console.log(`  线程 Δ${summary.threadDelta}`);
