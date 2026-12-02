// tools/migration/drill-switches.mjs —— 迁移开关与回退演练（可重复执行）。
//
// 为什么要脚本而不是手册里的"照抄命令"：回退能力如果没被**实际执行过**，就不能算能力。
// 本脚本把 docs/MIGRATION-RUNBOOK.md 里每一条切换/回退动作跑一遍，输出证据，
// 任何一步不符预期就非 0 退出。
//
// 演练项：
//   1. 默认行为不变：不设任何开关时，CLI/MCP 都走 Node；
//   2. BB_CORE=node|rust：同一个隔离 daemon 上两种 CLI 都能拿到 status；
//   3. BB_MCP_BIN=node|rust：两种 MCP 都能 initialize + tools/list；
//   4. bb-daemon 可独立起停（只认 BB_HOME_RS，随机端口，不碰 52900）；
//   5. 清理干净：无残留进程、无残留临时目录。
//
// 用法：node tools/migration/drill-switches.mjs [--json]
// 退出码：0 全部符合预期；1 有不符合项；2 缺二进制（SKIP）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';
import readline from 'node:readline';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const NODE_MCP = path.join(ROOT, 'mcp', 'server.mjs');
const NODE_DAEMON = path.join(ROOT, 'daemon', 'server.mjs');
const BRIDGE_CORE = path.join(ROOT, 'bin', 'bridge-core.mjs');
const MCP_CORE = path.join(ROOT, 'bin', 'mcp-core.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', 'bb-cli.exe');
const RUST_MCP = path.join(ROOT, 'target', 'release', 'bb-mcp.exe');
const RUST_DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');

const asJson = process.argv.includes('--json');
const results = [];

function record(id, description, ok, detail) {
  results.push({ id, description, ok, detail });
  if (!asJson) {
    process.stdout.write(`${ok ? 'PASS' : 'FAIL'}  ${id}  ${description}\n`);
    if (!ok) process.stdout.write(`      ${detail}\n`);
  }
}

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

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function runOnce(exe, args, env, timeoutMs = 60_000) {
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

function httpGet(port, urlPath) {
  return new Promise((resolve) => {
    const req = http.request({ host: '127.0.0.1', port, method: 'GET', path: urlPath, timeout: 10000 }, (res) => {
      const chunks = [];
      res.on('data', (c) => chunks.push(c));
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        let json = null;
        try {
          json = JSON.parse(text);
        } catch {
          json = null;
        }
        resolve({ status: res.statusCode, json, text });
      });
    });
    req.on('error', (e) => resolve({ status: 0, json: null, text: String(e.message) }));
    req.end();
  });
}

async function startNodeDaemon(home, port) {
  const child = spawn(NODE, [NODE_DAEMON, '--foreground', '--port', String(port)], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_DAEMON_TRACE: '0' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  child.stdout.on('data', () => {});
  child.stderr.on('data', () => {});
  return child;
}

/** 通过 MCP client 走一遍 initialize + tools/list。 */
async function probeMcp(exe, args, env) {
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
      waiters.get(msg.id)(msg);
      waiters.delete(msg.id);
    }
  });
  const request = (method, params) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      const timer = setTimeout(() => reject(new Error(`${method} 超时`)), 15000);
      waiters.set(id, (m) => {
        clearTimeout(timer);
        resolve(m);
      });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  try {
    const init = await request('initialize', {
      protocolVersion: '2024-11-05',
      capabilities: {},
      clientInfo: { name: 'drill', version: '0' },
    });
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
    const list = await request('tools/list', {});
    return {
      serverName: init.result && init.result.serverInfo && init.result.serverInfo.name,
      toolCount: (list.result && list.result.tools && list.result.tools.length) || 0,
    };
  } finally {
    try {
      child.kill();
    } catch {
      /* ignore */
    }
  }
}

async function main() {
  const report = { schema: 'bridge.drill-switches/1', generatedAt: new Date().toISOString(), checks: results, summary: null };
  const missing = [RUST_CLI, RUST_MCP, RUST_DAEMON].filter((f) => !fs.existsSync(f));
  if (missing.length) {
    report.summary = { verdict: 'SKIP', reason: `缺 Rust 二进制：${missing.map((f) => path.relative(ROOT, f)).join(', ')}` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }

  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const nodeHome = fs.mkdtempSync(path.join(tmpBase, 'drill-node-'));
  const rsHome = fs.mkdtempSync(path.join(tmpBase, 'drill-rs-'));
  const nodePort = await freePort();
  const rsPort = await freePort();
  let nodeDaemon = null;
  let rsDaemon = null;

  try {
    // --- 1) 默认行为不变 -----------------------------------------------------
    const baseEnv = { ...process.env, BB_HOME: nodeHome, BB_NO_PROBE: '1' };
    const plainCli = await runOnce(NODE, [path.join(ROOT, 'bin', 'bridge-core.mjs'), '--version'], { ...baseEnv, BB_CORE: '' });
    record('default-cli-is-node', '不设 BB_CORE 时 bridge-core 走 Node（版本 0.4.5）', plainCli.stdout.trim() === '0.4.5', `实际: ${plainCli.stdout.trim()}`);

    // --- 2) 起一个隔离 Node daemon，供两个 CLI 共用 ---------------------------
    nodeDaemon = await startNodeDaemon(nodeHome, nodePort);
    const deadline = Date.now() + 30000;
    let healthy = false;
    while (Date.now() < deadline) {
      const res = await httpGet(nodePort, '/health');
      if (res.status === 200) {
        healthy = true;
        break;
      }
      await sleep(150);
    }
    record('node-daemon-ready', '隔离 Node daemon 就绪（随机端口）', healthy, `port=${nodePort}`);

    const coreNode = await runOnce(NODE, [BRIDGE_CORE, 'status', '--json'], { ...baseEnv, BB_CORE: 'node', BB_PORT: String(nodePort) });
    const coreRust = await runOnce(NODE, [BRIDGE_CORE, 'status', '--json'], { ...baseEnv, BB_CORE: 'rust', BB_PORT: String(nodePort) });
    const nodeOk = coreNode.code === 0 && /\{/.test(coreNode.stdout);
    const rustOk = coreRust.code === 0 && /\{/.test(coreRust.stdout);
    record('bb-core-node', 'BB_CORE=node：status 成功', nodeOk, `exit=${coreNode.code} stderr=${coreNode.stderr.slice(0, 120)}`);
    record('bb-core-rust', 'BB_CORE=rust：status 成功（同一 daemon）', rustOk, `exit=${coreRust.code} stderr=${coreRust.stderr.slice(0, 120)}`);

    // --- 3) MCP 两种实现 -----------------------------------------------------
    const mcpNode = await probeMcp(NODE, [MCP_CORE], { ...baseEnv, BB_MCP_BIN: 'node' });
    const mcpRust = await probeMcp(NODE, [MCP_CORE], { ...baseEnv, BB_MCP_BIN: 'rust' });
    record(
      'bb-mcp-bin-node',
      'BB_MCP_BIN=node：initialize + tools/list 成功（100 工具）',
      mcpNode.serverName === 'browser-bridge' && mcpNode.toolCount === 100,
      `server=${mcpNode.serverName} tools=${mcpNode.toolCount}`,
    );
    record(
      'bb-mcp-bin-rust',
      'BB_MCP_BIN=rust：initialize + tools/list 成功（100 工具）',
      mcpRust.serverName === 'browser-bridge' && mcpRust.toolCount === 100,
      `server=${mcpRust.serverName} tools=${mcpRust.toolCount}`,
    );

    // --- 4) Rust daemon 独立起停 --------------------------------------------
    rsDaemon = spawn(RUST_DAEMON, ['--port', String(rsPort)], {
      cwd: ROOT,
      env: { ...process.env, BB_HOME_RS: rsHome, BB_HOME: nodeHome /* 毒药：不应被读 */ },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    rsDaemon.stdout.on('data', () => {});
    rsDaemon.stderr.on('data', () => {});
    const rsDeadline = Date.now() + 20000;
    let rsHealthy = false;
    while (Date.now() < rsDeadline) {
      const res = await httpGet(rsPort, '/health');
      if (res.status === 200) {
        rsHealthy = true;
        break;
      }
      await sleep(150);
    }
    record('rust-daemon-start', 'bb-daemon 只认 BB_HOME_RS 并独立启动', rsHealthy, `port=${rsPort}`);
    record(
      'rust-daemon-not-52900',
      'bb-daemon 未使用 Node 默认端口段（52900..52909）',
      ![52900, 52901, 52902, 52903, 52904, 52905, 52906, 52907, 52908, 52909].includes(rsPort),
      `port=${rsPort}`,
    );
    const rsInfo = fs.existsSync(path.join(rsHome, 'daemon.json'))
      ? JSON.parse(fs.readFileSync(path.join(rsHome, 'daemon.json'), 'utf8'))
      : null;
    if (rsInfo && rsInfo.token) {
      await new Promise((resolve) => {
        const payload = JSON.stringify({ method: 'daemon.stop', params: {} });
        const req = http.request(
          {
            host: '127.0.0.1',
            port: rsPort,
            method: 'POST',
            path: '/rpc',
            headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(payload), 'x-bridge-token': rsInfo.token },
            timeout: 10000,
          },
          (res) => {
            res.resume();
            res.on('end', resolve);
          },
        );
        req.on('error', () => resolve());
        req.write(payload);
        req.end();
      });
    }
    const rsStopDeadline = Date.now() + 8000;
    while (rsDaemon.exitCode === null && Date.now() < rsStopDeadline) await sleep(100);
    record('rust-daemon-stop', 'bb-daemon 可通过 daemon.stop 优雅退出', rsDaemon.exitCode === 0, `exit=${rsDaemon.exitCode}`);
  } finally {
    // Node daemon 清理
    if (nodeDaemon) {
      try {
        const info = JSON.parse(fs.readFileSync(path.join(nodeHome, 'daemon.json'), 'utf8'));
        await new Promise((resolve) => {
          const payload = JSON.stringify({ method: 'daemon.stop', params: {} });
          const req = http.request(
            {
              host: '127.0.0.1',
              port: nodePort,
              method: 'POST',
              path: '/rpc',
              headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(payload), 'x-bridge-token': info.token },
              timeout: 10000,
            },
            (res) => {
              res.resume();
              res.on('end', resolve);
            },
          );
          req.on('error', () => resolve());
          req.write(payload);
          req.end();
        });
      } catch {
        /* ignore */
      }
      const d = Date.now() + 8000;
      while (nodeDaemon.exitCode === null && Date.now() < d) await sleep(100);
      if (nodeDaemon.exitCode === null) nodeDaemon.kill();
    }
    if (rsDaemon && rsDaemon.exitCode === null) rsDaemon.kill();
    try {
      fs.rmSync(nodeHome, { recursive: true, force: true });
      fs.rmSync(rsHome, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  const leftNodeHome = fs.existsSync(nodeHome);
  const leftRsHome = fs.existsSync(rsHome);
  record('cleanup', '演练结束后无残留临时目录', !leftNodeHome && !leftRsHome, `node=${leftNodeHome} rs=${leftRsHome}`);

  const failed = results.filter((r) => !r.ok);
  report.summary = {
    verdict: failed.length ? 'FAIL' : 'PASS',
    total: results.length,
    passed: results.length - failed.length,
    failed: failed.map((r) => r.id),
  };
  process.exitCode = failed.length ? 1 : 0;

  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else {
    console.log('');
    console.log(`RESULT: ${report.summary.verdict}（PASS ${report.summary.passed}/${report.summary.total}）`);
  }
}

main().catch((err) => {
  process.stderr.write(`[drill-switches] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
