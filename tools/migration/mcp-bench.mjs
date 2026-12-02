// tools/migration/mcp-bench.mjs —— MCP server 启动 / 首次 tools/list / 内存对照（Phase 2 性能证据）。
//
// 指标（与计划 §2 对应）：
//   1. 进程启动到 initialize 应答（冷启动，n 轮，报 p50）
//   2. initialize 应答到 tools/list 应答（首次列工具，含解析冻结契约的成本）
//   3. 稳态 RSS（服务过 n 轮请求后采样）
//
// 用法：node tools/migration/mcp-bench.mjs [--json] [--n=5]
// 退出码：0 采集完成；2 Rust 二进制缺失（SKIP）。判定留给报告，不在这里设阈值——
//         Phase 2 的目标是"全面优于"，需要同时看启动/延迟/内存三项，单看一项会误导。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';

import { reportPath } from './lib/report-path.mjs';
const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_MCP = path.join(ROOT, 'mcp', 'server.mjs');
const RUST_MCP = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-mcp.exe' : 'bb-mcp');
const REPORT_PATH = reportPath('reports/phase2/mcp-bench.json');
/** 期望工具数来自冻结契约，避免此处再手写一个会漂移的数字。 */
const EXPECTED_TOOLS = JSON.parse(
  fs.readFileSync(path.join(ROOT, 'protocol', 'mcp-tools.json'), 'utf8'),
).tools.length;

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const nArg = argv.find((a) => a.startsWith('--n='));
const ROUNDS = nArg ? Math.max(1, Number.parseInt(nArg.slice(4), 10) || 0) : 5;

const INIT = { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'bench', version: '0' } };

function pct(sorted, p) {
  if (!sorted.length) return null;
  const idx = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[idx];
}

function stat(xs) {
  const s = [...xs].sort((a, b) => a - b);
  return {
    n: s.length,
    min: s[0] ?? null,
    p50: pct(s, 50),
    p95: pct(s, 95),
    max: s[s.length - 1] ?? null,
  };
}

function round(x) {
  return x === null || x === undefined ? null : Number(Number(x).toFixed(2));
}

async function measureOnce(label, exe, args, env) {
  const started = process.hrtime.bigint();
  const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['pipe', 'pipe', 'pipe'] });
  const waiters = new Map();
  let nextId = 1;
  const rl = readline.createInterface({ input: child.stdout });
  rl.on('line', (line) => {
    let msg;
    try {
      msg = JSON.parse(line);
    } catch {
      return;
    }
    if (msg.id !== undefined && waiters.has(msg.id)) {
      waiters.get(msg.id)({ msg, at: Number(process.hrtime.bigint()) / 1e6 });
      waiters.delete(msg.id);
    }
  });
  const send = (method, params) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      const timer = setTimeout(() => reject(new Error(`${label}: ${method} 超时`)), 30000);
      waiters.set(id, (v) => {
        clearTimeout(timer);
        resolve(v);
      });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });

  try {
    const initAt = Number(started) / 1e6;
    const init = await send('initialize', INIT);
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
    const list = await send('tools/list', {});
    const tools = (list.msg.result && list.msg.result.tools) || [];
    // 稳态：再打 3 次 tools/list，让 RSS 稳定
    for (let i = 0; i < 3; i += 1) await send('tools/list', {});
    const rss = await processRss(child.pid);
    return {
      startupMs: round(init.at - initAt),
      firstToolsListMs: round(list.at - init.at),
      toolCount: tools.length,
      rssMiB: rss,
      pid: child.pid,
    };
  } finally {
    try {
      child.kill();
    } catch {
      /* ignore */
    }
  }
}

function processRss(pid) {
  const r = spawn('powershell', [
    '-NoProfile',
    '-NonInteractive',
    '-Command',
    `$OutputEncoding=[Console]::OutputEncoding=[Text.Encoding]::UTF8; (Get-Process -Id ${pid} -ErrorAction Stop).WorkingSet64`,
  ], { encoding: 'utf8' });
  return new Promise((resolve) => {
    let out = '';
    r.stdout.on('data', (d) => {
      out += d;
    });
    r.on('close', () => {
      const bytes = Number.parseInt(out.trim(), 10);
      resolve(Number.isFinite(bytes) ? round(bytes / (1024 * 1024)) : null);
    });
  });
}

async function main() {
  const report = {
    schema: 'bridge.mcp-bench/1',
    generatedAt: new Date().toISOString(),
    rounds: ROUNDS,
    rustBinary: { path: path.relative(ROOT, RUST_MCP), exists: fs.existsSync(RUST_MCP) },
    results: [],
    verdict: null,
  };
  if (!fs.existsSync(RUST_MCP)) {
    report.verdict = { status: 'SKIP', reason: `Rust MCP 二进制不存在：${path.relative(ROOT, RUST_MCP)}` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-mcp-bench-'));
  const home = path.join(tmpRoot, 'home');
  fs.mkdirSync(home, { recursive: true });
  const env = { ...process.env, BB_HOME: home, BB_AUTO_START: '0', BB_NO_PROBE: '1' };

  const targets = [
    { id: 'node', label: 'Node MCP (mcp/server.mjs)', exe: NODE, args: [NODE_MCP] },
    { id: 'rust', label: 'Rust MCP (bb-mcp)', exe: RUST_MCP, args: [] },
  ];

  try {
    for (const t of targets) {
      const samples = { startup: [], firstList: [], rss: [] };
      const failures = [];
      for (let i = 0; i < ROUNDS; i += 1) {
        try {
          const m = await measureOnce(t.label, t.exe, t.args, env);
          samples.startup.push(m.startupMs);
          samples.firstList.push(m.firstToolsListMs);
          if (m.rssMiB !== null) samples.rss.push(m.rssMiB);
          if (m.toolCount !== EXPECTED_TOOLS) failures.push({ round: i, toolCount: m.toolCount });
        } catch (err) {
          failures.push({ round: i, error: String((err && err.message) || err) });
        }
      }
      report.results.push({
        id: t.id,
        label: t.label,
        startup: stat(samples.startup),
        firstToolsList: stat(samples.firstList),
        rssMiB: stat(samples.rss),
        failures,
      });
    }
  } finally {
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  const node = report.results.find((r) => r.id === 'node');
  const rust = report.results.find((r) => r.id === 'rust');
  if (node && rust && node.startup.p50 && rust.startup.p50) {
    report.verdict = {
      status: 'ok',
      startupRatio: round(rust.startup.p50 / node.startup.p50),
      firstToolsListRatio: round(rust.firstToolsList.p50 / node.firstToolsList.p50),
      rssRatio: node.rssMiB.p50 && rust.rssMiB.p50 ? round(rust.rssMiB.p50 / node.rssMiB.p50) : null,
      beatsNode: {
        startup: rust.startup.p50 <= node.startup.p50,
        firstToolsList: rust.firstToolsList.p50 <= node.firstToolsList.p50,
        rss: node.rssMiB.p50 && rust.rssMiB.p50 ? rust.rssMiB.p50 <= node.rssMiB.p50 : null,
      },
    };
  }

  fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
  fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  console.log(`MCP 性能对照（n=${ROUNDS}）`);
  console.log('');
  console.log('目标'.padEnd(28) + '启动p50'.padStart(10) + '首列p50'.padStart(10) + 'RSS MiB'.padStart(10));
  for (const r of report.results) {
    console.log(String(r.label).padEnd(28) + String(r.startup.p50).padStart(10) + String(r.firstToolsList.p50).padStart(10) + String(r.rssMiB.p50).padStart(10));
  }
  if (report.verdict) {
    console.log('');
    console.log(`Rust/Node 比值：启动 ${report.verdict.startupRatio}×，首次 tools/list ${report.verdict.firstToolsListRatio}×，RSS ${report.verdict.rssRatio}×`);
    console.log(`优于 Node：启动=${report.verdict.beatsNode.startup} 首列=${report.verdict.beatsNode.firstToolsList} RSS=${report.verdict.beatsNode.rss}`);
  }
  const failures = report.results.flatMap((r) => r.failures.map((f) => ({ target: r.id, ...f })));
  if (failures.length) console.log(`异常样本：${JSON.stringify(failures.slice(0, 5))}`);
}

main().catch((err) => {
  process.stderr.write(`[mcp-bench] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
