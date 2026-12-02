// tools/migration/diff-cli-matrix-daemon.mjs —— 逐命令比对 Node vs Rust CLI **在 daemon 在线时**的行为。
//
// 为什么需要：`diff-cli-matrix` 只在"没有 daemon"时比错误路径，掩盖了一类真实错误——
// **Rust 侧调用了不存在/错误的方法名**：没 daemon 时两边都报 E_DAEMON，看起来一致；
// 一旦 daemon 在线，错误方法名会变成 404 E_UNKNOWN_METHOD，而正确方法名会返回业务错误
// （E_NO_SESSION / E_NO_BROWSER / E_BAD_ARG）。这个差别只有带 daemon 才能测出来。
//
// 做法：起一个隔离的 Node daemon（无扩展、无浏览器），对命令面清单逐条跑两边的 `--json`，
// 比较 **退出码 + error.code**；`ok` 视为"命令成功"也纳入比较。
//
// 用法：node tools/migration/diff-cli-matrix-daemon.mjs [--json] [--limit=N]

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli');
const NODE_DAEMON = path.join(ROOT, 'daemon', 'server.mjs');
const SPEC = path.join(ROOT, 'protocol', 'cli-commands.full.json');
const REPORT = path.join(ROOT, 'reports', 'phase1', 'cli-matrix-daemon.json');
/** 已知未实现命令（Rust CLI 明确拒绝）：它们的不一致是**声明过的**，不算回归。 */
const KNOWN_UNIMPLEMENTED = new Set();
/**
 * 已声明差异（不是漏实现，附理由；不算 unexpected）：
 * - mcp-install：本机没有 MCP 客户端配置目录时，Node 侧返回 E_INTERNAL/1（环境相关失败），
 *   Rust 侧返回 ok/0 并逐客户端给出 skipped（未检测到就跳过，不创建用户目录）——按"更合理"登记。
 */
const DECLARED_DIFFERENCES = new Map([
  [
    'mcp-install',
    'Node 在本机无 MCP 客户端配置目录时返回 E_INTERNAL/1（环境相关）；Rust 返回 ok/0 且逐客户端 skipped',
  ],
]);

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const limitArg = argv.find((item) => item.startsWith('--limit='));
const LIMIT = limitArg ? Number(limitArg.slice('--limit='.length)) : Infinity;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(RUST_CLI)) {
  console.log(JSON.stringify({ schema: 'bridge.cli-matrix-daemon/1', verdict: 'SKIP', reason: '缺 bb-cli' }));
  process.exit(2);
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

function run(exe, args, env, timeoutMs = 20000) {
  return new Promise((resolve) => {
    const child = spawn(exe, args, { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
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

async function main() {
  const spec = JSON.parse(fs.readFileSync(SPEC, 'utf8'));
  const commands = spec.commands.map((row) => row.name).slice(0, LIMIT);

  const tmp = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmp, { recursive: true });
  const home = fs.mkdtempSync(path.join(tmp, 'cli-matrix-daemon-'));
  const port = await freePort();
  const daemon = spawn(NODE, [NODE_DAEMON, '--foreground', '--port', String(port)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1' },
    stdio: ['ignore', 'ignore', 'ignore'],
  });

  const cleanup = () => {
    try {
      daemon.kill();
    } catch {
      /* ignore */
    }
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  };

  try {
    // 等 daemon 就绪
    let ready = false;
    for (let i = 0; i < 200 && !ready; i += 1) {
      await sleep(100);
      try {
        const token = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')).token;
        ready = await new Promise((resolve) => {
          const request = http.request(
            { host: '127.0.0.1', port, method: 'POST', path: '/rpc', timeout: 1000, headers: { 'content-type': 'application/json', 'x-bridge-token': token } },
            (res) => {
              res.resume();
              resolve(res.statusCode === 200);
            },
          );
          request.on('error', () => resolve(false));
          request.end('{"method":"status"}');
        });
      } catch {
        ready = false;
      }
    }
    if (!ready) {
      cleanup();
      console.log(JSON.stringify({ schema: 'bridge.cli-matrix-daemon/1', verdict: 'SKIP', reason: 'daemon 未就绪' }));
      process.exit(2);
    }

    const env = {
      ...process.env,
      BB_HOME: home,
      BB_AUTO_START: '0',
      BB_NO_PROBE: '1',
      BB_PORT: String(port),
    };

    const rows = [];
    for (const name of commands) {
      const parts = name.split(' ');
      const nodeRun = await run(NODE, [NODE_CLI, ...parts, '--json'], env);
      const rustRun = await run(RUST_CLI, [...parts, '--json'], env);
      const nodeBody = firstJson(nodeRun.stdout) || firstJson(nodeRun.stderr);
      const rustBody = firstJson(rustRun.stdout) || firstJson(rustRun.stderr);
      const nodeCode = (nodeBody && nodeBody.error && nodeBody.error.code) || null;
      const rustCode = (rustBody && rustBody.error && rustBody.error.code) || null;
      const nodeOk = Boolean(nodeBody && nodeBody.ok === true);
      const rustOk = Boolean(rustBody && rustBody.ok === true);
      const unknownMethod = rustCode === 'E_UNKNOWN_METHOD';
      const match = nodeRun.code === rustRun.code && nodeCode === rustCode && nodeOk === rustOk;
      const declared = !match && DECLARED_DIFFERENCES.has(name);
      rows.push({
        command: name,
        node: { exit: nodeRun.code, code: nodeCode, ok: nodeOk },
        rust: { exit: rustRun.code, code: rustCode, ok: rustOk, unknownMethod },
        status: match ? 'covered' : declared ? 'declared' : 'missing',
        declaredReason: declared ? DECLARED_DIFFERENCES.get(name) : undefined,
      });
    }

    const covered = rows.filter((row) => row.status === 'covered');
    const declaredRows = rows.filter((row) => row.status === 'declared');
    const report = {
      schema: 'bridge.cli-matrix-daemon/1',
      generatedAt: new Date().toISOString(),
      note: 'Node daemon 在线、无扩展/无浏览器；比较退出码 + error.code + ok',
      total: rows.length,
      covered: covered.length,
      declared: declaredRows.length,
      coverage: Number(((covered.length / Math.max(1, rows.length)) * 100).toFixed(1)),
      coverageWithDeclared: Number((((covered.length + declaredRows.length) / Math.max(1, rows.length)) * 100).toFixed(1)),
      unknownMethodCount: rows.filter((row) => row.rust.unknownMethod).length,
      mismatches: rows.filter((row) => row.status !== 'covered'),
      declaredDifferences: declaredRows.map((row) => ({ command: row.command, reason: row.declaredReason })),
      knownUnimplemented: rows.filter((row) => KNOWN_UNIMPLEMENTED.has(row.command)).map((row) => row.command),
      unexpected: rows.filter((row) => row.status === 'missing').map((row) => row.command),
      rows: rows.map((row) => ({ command: row.command, status: row.status, node: row.node, rust: row.rust })),
    };
    fs.mkdirSync(path.dirname(REPORT), { recursive: true });
    fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

    if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    else {
      console.log(`带 daemon 的命令面一致率：${covered.length}/${rows.length}（${report.coverage}%；含已声明差异 ${report.coverageWithDeclared}%）`);
      console.log(`Rust 侧 E_UNKNOWN_METHOD 次数：${report.unknownMethodCount}`);
      if (report.declaredDifferences.length) {
        console.log(`已声明差异（不算回归）：${report.declaredDifferences.map((row) => row.command).join(', ')}`);
      }
      if (report.unexpected.length) console.log(`意外不一致：${report.unexpected.join(', ')}`);
      if (report.mismatches.length) {
        console.log('不一致（前 25，含已知未实现）：');
        for (const row of report.mismatches.slice(0, 25)) {
          console.log(`  ${row.command}: node=${row.node.code || (row.node.ok ? 'ok' : '?')}/${row.node.exit} rust=${row.rust.code || (row.rust.ok ? 'ok' : '?')}/${row.rust.exit}`);
        }
      }
      console.log(`报告：${path.relative(ROOT, REPORT)}`);
    }
    process.exitCode = report.unexpected.length ? 1 : 0;
  } finally {
    cleanup();
  }
}

main().catch((error) => {
  process.stderr.write(`[diff-cli-matrix-daemon] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
