// tools/migration/diff-daemon-matrix.mjs —— 逐方法比对 Node daemon 与 Rust daemon 的 RPC 行为。
//
// 为什么需要：CLI 命令面已到 128/133，但 daemon **方法面**只有 3/165。
// 要"缺哪里补哪里"，先有一把按方法报数的尺子（与 diff-cli-matrix 同构）。
//
// 做法：起两个隔离 daemon（Node 用 BB_HOME，Rust 用 BB_HOME_RS；都不接扩展），
// 对 `protocol/methods.json` 的每个方法发一次最小参数请求，比较
//   HTTP 状态 + ok + error.code
// 无扩展时两边都应走"本地错误路径"（E_NO_SESSION / E_NO_BROWSER 等），这正是可对齐的部分。
//
// 用法：
//   node tools/migration/diff-daemon-matrix.mjs [--json] [--min-coverage=N] [--owner=local]

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_DAEMON = path.join(ROOT, 'daemon', 'server.mjs');
const RUST_DAEMON = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-daemon.exe' : 'bb-daemon');
const METHODS = path.join(ROOT, 'protocol', 'methods.json');
const REPORT = path.join(ROOT, 'reports', 'phase3', 'daemon-matrix.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const minArg = argv.find((a) => a.startsWith('--min-coverage='));
const MIN_COVERAGE = minArg ? Number(minArg.slice('--min-coverage='.length)) : 0;
const ownerArg = argv.find((a) => a.startsWith('--owner='));
const OWNER = ownerArg ? ownerArg.slice('--owner='.length) : null;

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address();
      srv.close(() => resolve(port));
    });
  });
}

function post(port, token, method, params) {
  return new Promise((resolve) => {
    const payload = JSON.stringify({ method, params });
    const req = http.request(
      {
        host: '127.0.0.1',
        port,
        method: 'POST',
        path: '/rpc',
        timeout: 15000,
        headers: {
          'content-type': 'application/json',
          'content-length': Buffer.byteLength(payload),
          'x-bridge-token': token,
        },
      },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let body = null;
          try {
            body = JSON.parse(text);
          } catch {
            body = null;
          }
          resolve({ status: res.statusCode, body, text });
        });
      },
    );
    req.on('error', (e) => resolve({ status: 0, body: null, text: String(e.message) }));
    req.write(payload);
    req.end();
  });
}

async function waitHealth(port) {
  for (let i = 0; i < 200; i += 1) {
    try {
      const ok = await new Promise((resolve) => {
        const req = http.request({ host: '127.0.0.1', port, method: 'GET', path: '/health', timeout: 1000 }, (res) => {
          res.resume();
          resolve(res.statusCode === 200);
        });
        req.on('error', () => resolve(false));
        req.end();
      });
      if (ok) return true;
    } catch {
      /* ignore */
    }
    await sleep(120);
  }
  return false;
}

function readToken(home, file) {
  try {
    return JSON.parse(fs.readFileSync(path.join(home, file), 'utf8')).token || null;
  } catch {
    return null;
  }
}

async function main() {
  if (!fs.existsSync(RUST_DAEMON)) {
    process.stdout.write(JSON.stringify({ schema: 'bridge.daemon-matrix/1', verdict: 'SKIP', reason: '缺 bb-daemon.exe' }, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }
  const methods = JSON.parse(fs.readFileSync(METHODS, 'utf8')).methods;

  const tmp = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmp, { recursive: true });
  const nodeHome = fs.mkdtempSync(path.join(tmp, 'dmatrix-node-'));
  const rustHome = fs.mkdtempSync(path.join(tmp, 'dmatrix-rust-'));
  const nodePort = await freePort();
  const rustPort = await freePort();
  const nodeProc = spawn(NODE, [NODE_DAEMON, '--foreground', '--port', String(nodePort)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME: nodeHome, BB_NO_PROBE: '1' },
    stdio: ['ignore', 'ignore', 'ignore'],
  });
  const rustProc = spawn(RUST_DAEMON, ['--port', String(rustPort)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME_RS: rustHome },
    stdio: ['ignore', 'ignore', 'ignore'],
  });

  const cleanup = () => {
    for (const [proc, home] of [
      [nodeProc, nodeHome],
      [rustProc, rustHome],
    ]) {
      try {
        proc.kill();
      } catch {
        /* ignore */
      }
      try {
        fs.rmSync(home, { recursive: true, force: true });
      } catch {
        /* ignore */
      }
    }
  };

  try {
    const [nodeUp, rustUp] = await Promise.all([waitHealth(nodePort), waitHealth(rustPort)]);
    if (!nodeUp || !rustUp) {
      cleanup();
      process.stdout.write(JSON.stringify({ schema: 'bridge.daemon-matrix/1', verdict: 'SKIP', reason: `daemon 未就绪 node=${nodeUp} rust=${rustUp}, port ${nodePort}/${rustPort}` }, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }
    const nodeToken = readToken(nodeHome, 'daemon.json');
    const rustToken = readToken(rustHome, 'daemon.json');

    const rows = [];
    for (const entry of methods) {
      if (OWNER && entry.owner !== OWNER) continue;
      // daemon.stop 会真的停掉两个 daemon，必须排除（它在收尾单独验证）
      if (entry.name === 'daemon.stop') continue;
      const name = entry.name;
      const node = await post(nodePort, nodeToken, name, {});
      const rust = await post(rustPort, rustToken, name, {});
      const shape = (res) => ({
        http: res.status,
        ok: res.body && res.body.ok === true,
        code: (res.body && res.body.error && res.body.error.code) || null,
      });
      const n = shape(node);
      const r = shape(rust);
      const match = n.http !== 0 && r.http !== 0 && n.http === r.http && n.ok === r.ok && n.code === r.code;
      rows.push({ method: name, owner: entry.owner, node: n, rust: r, status: match ? 'covered' : 'missing' });
    }

    const total = rows.length;
    const covered = rows.filter((row) => row.status === 'covered').length;
    const byOwner = {};
    for (const row of rows) {
      byOwner[row.owner] = byOwner[row.owner] || { total: 0, covered: 0 };
      byOwner[row.owner].total += 1;
      if (row.status === 'covered') byOwner[row.owner].covered += 1;
    }
    const report = {
      schema: 'bridge.daemon-matrix/1',
      generatedAt: new Date().toISOString(),
      // 如实标注口径：这是**无扩展连接时**的逐方法错误路径一致性，
      // 不代表扩展执行路径已被验证（后者由 tools/migration/ws-e2e.mjs 覆盖）。
      measuredWithoutExtension: true,
      total,
      covered,
      coverage: Number(((covered / Math.max(1, total)) * 100).toFixed(1)),
      byOwner,
      missingMethods: rows.filter((row) => row.status !== 'covered').map((row) => row.method),
      rows,
    };
    fs.mkdirSync(path.dirname(REPORT), { recursive: true });
    fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

    if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    else {
      console.log(`daemon 方法面覆盖：${covered}/${total}（${report.coverage}%）`);
      for (const [owner, stat] of Object.entries(byOwner)) console.log(`  ${owner}: ${stat.covered}/${stat.total}`);
      console.log(`缺失（前 30）：${report.missingMethods.slice(0, 30).join(' | ')}`);
      console.log(`报告：${path.relative(ROOT, REPORT)}`);
    }
    process.exitCode = report.coverage >= MIN_COVERAGE ? 0 : 1;
  } finally {
    cleanup();
  }
}

main().catch((err) => {
  process.stderr.write(`[diff-daemon-matrix] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
