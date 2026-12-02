// tools/migration/diff-cli-matrix.mjs —— 逐命令比对 Node CLI 与 Rust CLI 的**命令面实现度**。
//
// 为什么需要：bridge-rs 只有 3 个命令（status/read/click），而命令面实测有 **133 个**
// （`protocol/cli-commands.full.json`，由 tools/probe-commands.mjs 以真实行为枚举）。
// 要"缺哪里补哪里"，必须有一把能逐命令报数的尺子。
//
// 探针（不需要浏览器、不需要 daemon）：在隔离 `BB_HOME` + 死端口下跑 `<cmd> --json`
//   - Node 侧：未知命令的 error.message 以「未知命令：」开头 → 该候选不是命令（过滤掉）
//   - Rust 侧：未实现时打印「尚未实现」且无 JSON 信封 → 记为未实现
//   - 一致标准：两边退出码相同 + 错误码相同 + 两边都不是"未知命令/未实现"
//
// 用法：
//   node tools/migration/diff-cli-matrix.mjs                # 人读
//   node tools/migration/diff-cli-matrix.mjs --json          # 写 reports/phase1/cli-matrix.json
//   node tools/migration/diff-cli-matrix.mjs --min-coverage=50
//
// 退出码：0 覆盖率达到 --min-coverage；1 未达到；2 缺 Rust 二进制。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli');
const SPEC = path.join(ROOT, 'protocol', 'cli-commands.full.json');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase1', 'cli-matrix.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const minArg = argv.find((a) => a.startsWith('--min-coverage='));
const MIN_COVERAGE = minArg ? Number(minArg.slice('--min-coverage='.length)) : 0;

function run(exe, args, env, timeoutMs = 20000) {
  return new Promise((resolve) => {
    const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (d) => {
      stdout += d;
    });
    child.stderr.on('data', (d) => {
      stderr += d;
    });
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }, timeoutMs);
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr });
    });
  });
}

function firstJson(text) {
  for (const line of String(text || '').split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith('{')) continue;
    try {
      return JSON.parse(trimmed);
    } catch {
      continue;
    }
  }
  return null;
}

function errorCode(body) {
  return (body && body.error && body.error.code) || null;
}

async function main() {
  if (!fs.existsSync(RUST_CLI)) {
    process.stdout.write(JSON.stringify({ schema: 'bridge.cli-matrix/1', verdict: 'SKIP', reason: `缺 ${path.relative(ROOT, RUST_CLI)}` }, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }
  if (!fs.existsSync(SPEC)) {
    process.stdout.write(JSON.stringify({ schema: 'bridge.cli-matrix/1', verdict: 'SKIP', reason: `缺 ${path.relative(ROOT, SPEC)}；先跑 tools/probe-commands.mjs` }, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const spec = JSON.parse(fs.readFileSync(SPEC, 'utf8'));
  const commands = spec.commands.map((c) => c.name);

  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const home = fs.mkdtempSync(path.join(tmpBase, 'cli-matrix-'));
  const env = { ...process.env, BB_HOME: home, BB_AUTO_START: '0', BB_NO_PROBE: '1', BB_PORT: '59991' };

  const rows = [];
  try {
    for (const name of commands) {
      const parts = name.split(' ');
      const nodeRes = await run(NODE, [NODE_CLI, ...parts, '--json'], env);
      const rustRes = await run(RUST_CLI, [...parts, '--json'], env);
      const nodeBody = firstJson(nodeRes.stdout) || firstJson(nodeRes.stderr);
      const rustBody = firstJson(rustRes.stdout) || firstJson(rustRes.stderr);
      const nodeMsg = (nodeBody && nodeBody.error && nodeBody.error.message) || '';
      const nodeUnknown = nodeMsg.startsWith('未知命令');
      const rustUnimplemented = !rustBody && /尚未实现/.test(rustRes.stdout + rustRes.stderr);
      const nodeCode = errorCode(nodeBody);
      const rustCode = errorCode(rustBody);
      const match = !nodeUnknown && !rustUnimplemented && nodeRes.code === rustRes.code && nodeCode === rustCode;
      rows.push({
        command: name,
        known: !nodeUnknown,
        node: { exit: nodeRes.code, code: nodeCode },
        rust: { exit: rustRes.code, code: rustCode, unimplemented: rustUnimplemented },
        status: match ? 'covered' : 'missing',
        reason: nodeUnknown ? 'node-unknown' : rustUnimplemented ? 'rust-unimplemented' : nodeRes.code !== rustRes.code || nodeCode !== rustCode ? 'mismatch' : 'ok',
      });
    }
  } finally {
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  const known = rows.filter((r) => r.known);
  const covered = known.filter((r) => r.status === 'covered');
  const report = {
    schema: 'bridge.cli-matrix/1',
    generatedAt: new Date().toISOString(),
    total: known.length,
    covered: covered.length,
    missing: known.length - covered.length,
    coverage: Number(((covered.length / Math.max(1, known.length)) * 100).toFixed(1)),
    coveredCommands: covered.map((r) => r.command),
    missingCommands: known.filter((r) => r.status !== 'covered').map((r) => ({ command: r.command, reason: r.reason })),
    rows,
  };
  fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
  fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');

  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else {
    console.log(`Rust CLI 命令面覆盖：${covered.length}/${known.length}（${report.coverage}%）`);
    console.log(`已覆盖：${report.coveredCommands.join(' | ') || '（无）'}`);
    const reasons = {};
    for (const m of report.missingCommands) reasons[m.reason] = (reasons[m.reason] || 0) + 1;
    console.log(`缺失原因分布：${JSON.stringify(reasons)}`);
    console.log(`缺失（前 30）：${report.missingCommands.slice(0, 30).map((m) => m.command).join(' | ')}`);
    console.log(`报告：${path.relative(ROOT, REPORT_PATH)}`);
  }
  process.exitCode = report.coverage >= MIN_COVERAGE ? 0 : 1;
}

main().catch((err) => {
  process.stderr.write(`[diff-cli-matrix] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
