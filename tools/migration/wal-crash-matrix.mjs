// tools/migration/wal-crash-matrix.mjs —— W2.4 崩溃点矩阵证据（L3：BSK 无法复现）。
//
// 做法：对每个崩溃点写入一份 intent-wal.jsonl 夹具（模拟"上次进程留下 dispatched 结果未知"），
// 用真实 release daemon 启动同一 home，读 `ledger.request status` 的四态分类，再 daemon.stop。
// 这样不依赖浏览器/扩展，也不修改产品代码，可以从任意机器复跑。
//
// 用法：node tools/migration/wal-crash-matrix.mjs [--json]
// 前提：先 cargo build --release -p bb-daemon
// 产出：reports/surpass/wal-crash-matrix.json

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const DAEMON = path.join(ROOT, 'target', 'release', 'bb-daemon.exe');
const OUT = path.join(ROOT, 'reports', 'surpass', 'wal-crash-matrix.json');
const TMP = path.join(ROOT, '.tmp', 'wal-matrix');
const PREV_BOOT = 'prevboot00000000000000000000000000';

const asJson = process.argv.includes('--json');
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

if (!fs.existsSync(DAEMON)) {
  console.error('缺 target/release/bb-daemon.exe（先 cargo build --release -p bb-daemon）');
  process.exit(1);
}

function line(obj) {
  return JSON.stringify(obj) + '\n';
}

function intent(id, tabId = 7, session = 's1', method = 'click') {
  return line({
    type: 'intent',
    id,
    state: 'dispatched',
    boot: PREV_BOOT,
    method,
    session,
    tabId,
    target: { ref: '@e1' },
    at: 1,
  });
}

function result(id, state, code = null) {
  return line({ type: 'result', id, state, code, at: 2 });
}

function resolveLine(id) {
  return line({ type: 'resolve', id, state: 'reconciled', note: 'matrix', at: 3 });
}

const SCENARIOS = [
  {
    id: 'crash-before-dispatch',
    description: '意图已写、结果未写（转发前崩溃）',
    fixture: intent('i1'),
    expect: { unknown: 1, pending: 0 },
  },
  {
    id: 'crash-after-settled',
    description: '意图已写、结果 committed（成功后崩溃）',
    fixture: intent('i1') + result('i1', 'settled'),
    expect: { unknown: 0, pending: 0 },
  },
  {
    id: 'crash-after-failed',
    description: '意图已写、结果 failed（失败后崩溃）',
    fixture: intent('i1') + result('i1', 'failed', 'E_TIMEOUT'),
    expect: { unknown: 0, pending: 0 },
  },
  {
    id: 'crash-after-resolve',
    description: '意图已写、人工 resolve（对账后崩溃）',
    fixture: intent('i1') + resolveLine('i1'),
    expect: { unknown: 0, pending: 0 },
  },
  {
    id: 'crash-with-corrupt-line',
    description: 'WAL 含损坏行 + 一个未终结意图',
    fixture: intent('i1') + 'not-json\n',
    expect: { unknown: 1, pending: 0 },
  },
  {
    id: 'crash-two-unknown-same-tab',
    description: '同一 tab 两个未终结意图（连续动作）',
    fixture: intent('i1') + intent('i2'),
    expect: { unknown: 2, pending: 0 },
  },
  {
    id: 'crash-mixed-tabs',
    description: '不同 tab 各一个未终结意图',
    fixture: intent('i1', 7) + intent('i2', 8),
    expect: { unknown: 2, pending: 0 },
  },
  {
    id: 'crash-resolved-other',
    description: '一个未终结 + 另一个已 resolve',
    fixture: intent('i1') + intent('i2', 8) + resolveLine('i2'),
    expect: { unknown: 1, pending: 0 },
  },
];

async function rpc(info, method, params) {
  const response = await fetch(`http://127.0.0.1:${info.port}/rpc`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-bridge-token': info.token },
    body: JSON.stringify({ method, params }),
  });
  return response.json();
}

async function waitDaemon(home) {
  const deadline = Date.now() + 20000;
  while (Date.now() < deadline) {
    try {
      const text = fs.readFileSync(path.join(home, 'daemon.json'), 'utf8');
      const info = JSON.parse(text);
      if (info.port) return info;
    } catch {
      /* not ready */
    }
    await sleep(50);
  }
  throw new Error('daemon 未就绪');
}

async function runScenario(scenario) {
  const home = path.join(TMP, scenario.id);
  fs.rmSync(home, { recursive: true, force: true });
  fs.mkdirSync(home, { recursive: true });
  fs.writeFileSync(path.join(home, 'intent-wal.jsonl'), scenario.fixture, 'utf8');

  const child = spawn(DAEMON, ['--port', '0', '--foreground'], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME_RS: home, BB_HOME: path.join(home, 'poison'), BB_WAL_GATE: '1' },
    stdio: 'ignore',
    windowsHide: true,
  });
  let info;
  let observed = null;
  let error = null;
  try {
    info = await waitDaemon(home);
    const body = await rpc(info, 'ledger.request', { action: 'status' });
    const status = (body.result && body.result.result) || body.result || {};
    const counts = status.counts || {};
    observed = {
      unknown: counts.unknown || (status.unknown || []).length || 0,
      pending: counts.pending || (status.pending || []).length || 0,
      terminal: counts.terminals || 0,
      walSeen: Boolean(status.wal),
    };
    await rpc(info, 'daemon.stop', {}).catch(() => {});
  } catch (caught) {
    error = String(caught && caught.message ? caught.message : caught);
  } finally {
    child.kill();
    await sleep(150);
    fs.rmSync(home, { recursive: true, force: true });
  }

  const ok = !error && observed && observed.unknown === scenario.expect.unknown && observed.pending === scenario.expect.pending;
  return {
    id: scenario.id,
    description: scenario.description,
    expect: scenario.expect,
    observed,
    ok,
    error,
  };
}

const results = [];
for (const scenario of SCENARIOS) {
  const result = await runScenario(scenario);
  results.push(result);
  console.log(`${result.ok ? 'OK  ' : 'FAIL'}  ${result.id}  expect=${JSON.stringify(result.expect)} observed=${JSON.stringify(result.observed)}${result.error ? ' error=' + result.error : ''}`);
}

const binary = { path: path.relative(ROOT, DAEMON), bytes: fs.statSync(DAEMON).size, sha256: crypto.createHash('sha256').update(fs.readFileSync(DAEMON)).digest('hex') };
const report = {
  schema: 'bridge.wal-crash-matrix/1',
  generatedAt: new Date().toISOString(),
  binary,
  note: '每个场景用真实 release daemon 启动同一 home；四态分类由 ledger.request status 观测',
  scenarios: results,
  allOk: results.every((item) => item.ok),
};
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');

if (asJson) console.log(JSON.stringify(report, null, 2));
else console.log(`\n矩阵：${results.filter((item) => item.ok).length}/${results.length} → ${path.relative(ROOT, OUT)}`);

process.exitCode = report.allOk ? 0 : 1;
