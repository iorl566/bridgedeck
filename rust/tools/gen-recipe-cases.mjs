// Differential oracle for the ported `recipe` CLI group.
//
// Runs the JavaScript CLI (`cli/bridge.mjs`) and the Rust CLI (`bridge.exe`) against
// the same isolated working directory and an in-process stub daemon. Each command is
// reduced to a semantic projection (exit code, error code, recipe file state, draft
// steps, dry-run plan, RPC URLs) instead of comparing raw stdout: the two CLIs keep
// different report/preflight detail for the same recipe, while the store, approval
// gate, draft contents and executed commands must agree.
//
// The stub models each daemon's `session.run_log` response shape: the JS CLI side gets
// `{steps, ...}` while the Rust CLI side gets `{entries, ...}` and must expose `steps`
// itself. Recipe run goes through `plan` on the JS side and per-step RPCs on the Rust
// side, matching each implementation.
//
// Usage:
//   node rust/tools/gen-recipe-cases.mjs                 # record JS expectations
//   node rust/tools/gen-recipe-cases.mjs --check         # JS vs Rust
//   node rust/tools/gen-recipe-cases.mjs --check --rust-bin <path>
//   node rust/tools/gen-recipe-cases.mjs --check --only <substr>
//   node rust/tools/gen-recipe-cases.mjs --json
//
// Evidence lives under `.tmp/recipe-cases/` (local, untracked).

import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..');
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const WORK_ROOT = path.join(ROOT, '.tmp', 'recipe-cases', 'work');
const EXPECTED_ROOT = path.join(ROOT, '.tmp', 'recipe-cases', 'expected');
const DIFF_ROOT = path.join(ROOT, '.tmp', 'recipe-cases', 'diffs');
const REPORT_PATH = path.join(ROOT, '.tmp', 'recipe-cases', 'report.json');

const argv = process.argv.slice(2);
const CHECK = argv.includes('--check');
const JSON_ONLY = argv.includes('--json');
const ONLY = (() => {
  const index = argv.indexOf('--only');
  return index >= 0 && argv[index + 1] ? argv[index + 1] : '';
})();
const RUST_BIN = (() => {
  const index = argv.indexOf('--rust-bin');
  if (index >= 0 && argv[index + 1]) return path.resolve(argv[index + 1]);
  for (const candidate of [
    path.join(ROOT, 'rust', 'app', 'target', 'release', 'bridge.exe'),
    path.join(ROOT, '.tmp', 'e2e-bin-recipe', 'bridge.exe'),
    path.join(ROOT, 'rust', 'target', 'release', 'bridge.exe'),
    path.join(ROOT, 'rust', 'target', 'release', 'bb-cli.exe'),
  ]) {
    if (fs.existsSync(candidate)) return candidate;
  }
  return '';
})();

// ---------------------------------------------------------------------------
// Stub daemon
// ---------------------------------------------------------------------------

const STUB_TOKEN = 'a'.repeat(32);
const RUN_LOG_ENTRIES = [
  {
    kind: 'navigate', method: 'navigate', origin: 'http://127.0.0.1:1', path: '/test.html',
    at: 1_700_000_000_000, ok: true, tabId: 1, frameId: 0, url: null, target: null,
    name: null, revision: null, effectState: 'committed',
  },
  {
    kind: 'action', method: 'fill', target: { ref: null, selector: '#kw', text: null },
    at: 1_700_000_000_001, ok: true, tabId: 1, frameId: 0, revision: null,
    effectState: 'committed', replayable: true,
  },
  {
    kind: 'action', method: 'click', target: { ref: null, selector: '#submit-btn', text: null },
    at: 1_700_000_000_002, ok: true, tabId: 1, frameId: 0, revision: null,
    effectState: 'committed', replayable: true,
  },
];

let stubPort = 0;
let stubSide = 'node';
let rpcLog = [];

function stubResult(method, params) {
  if (method === 'session.run_log') {
    if (stubSide === 'node') {
      return {
        sessionId: 's1',
        steps: RUN_LOG_ENTRIES,
        count: RUN_LOG_ENTRIES.length,
        total: RUN_LOG_ENTRIES.length,
        refs: 2,
        truncated: false,
        dropped: 0,
        limits: { steps: 200, refs: 8000 },
      };
    }
    return { ok: true, session: 's1', entries: RUN_LOG_ENTRIES, count: RUN_LOG_ENTRIES.length };
  }
  if (method === 'plan') {
    const steps = Array.isArray(params.steps) ? params.steps : [];
    return {
      steps: steps.map((step, index) => ({ index, method: step && step.method, ok: true, result: {} })),
      completed: steps.length,
      failedAt: null,
    };
  }
  if (method === 'evaluate') {
    return { value: 'http://127.0.0.1:1/test.html' };
  }
  return {};
}

function startStub() {
  return new Promise((resolve) => {
    const server = http.createServer((req, res) => {
      if (req.method === 'GET' && req.url === '/health') {
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ ok: true, service: 'browser-bridge', pid: process.pid, port: stubPort, browsers: 0, sessions: 0 }));
        return;
      }
      if (req.method !== 'POST' || req.url !== '/rpc') {
        res.writeHead(404, { 'content-type': 'application/json' });
        res.end('{}');
        return;
      }
      const chunks = [];
      req.on('data', (chunk) => chunks.push(chunk));
      req.on('end', () => {
        let body = {};
        try { body = JSON.parse(Buffer.concat(chunks).toString('utf8')); } catch { body = {}; }
        const method = String(body.method || '');
        const params = body.params && typeof body.params === 'object' ? body.params : {};
        rpcLog.push({ side: stubSide, method, params });
        const result = stubResult(method, params);
        const payload = JSON.stringify({ ok: true, result });
        res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(payload) });
        res.end(payload);
      });
    });
    server.listen(0, '127.0.0.1', () => {
      stubPort = server.address().port;
      resolve(server);
    });
  });
}

// ---------------------------------------------------------------------------
// Fixtures and helpers
// ---------------------------------------------------------------------------

const RECIPE_BASIC = 'recipe-basic.json';
const RECIPE_PARAM = 'recipe-param.json';

const FIXTURES = {
  [RECIPE_BASIC]: JSON.stringify({
    name: 'e2e-recipe',
    steps: [{ method: 'click', params: { selector: '#submit-btn' } }],
  }),
  [RECIPE_PARAM]: JSON.stringify({
    name: 'param-recipe',
    steps: [{ method: 'navigate', params: { url: 'http://127.0.0.1:1/{{path}}' } }],
    policy: { sync: false },
  }),
};

function cleanDir(dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
}

function writeFixtures(workDir) {
  for (const [name, content] of Object.entries(FIXTURES)) {
    fs.writeFileSync(path.join(workDir, name), content);
  }
  const home = path.join(workDir, 'home');
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(path.join(workDir, 'tmp'), { recursive: true });
  fs.writeFileSync(
    path.join(home, 'daemon.json'),
    JSON.stringify({
      features: [],
      pid: process.pid,
      port: stubPort,
      protocolVersion: '2.0',
      startedAt: 0,
      token: STUB_TOKEN,
      tls: false,
      version: '0.4.6',
    }, null, 2) + '\n',
  );
}

function baseEnv(workDir) {
  const env = { ...process.env };
  for (const key of ['BB_SESSION', 'BB_SESSION_SCOPE', 'BB_DAEMON_URL', 'BB_PORT', 'BB_HOME_RS']) delete env[key];
  env.BB_HOME = path.join(workDir, 'home');
  env.BB_AUTO_START = '0';
  env.BB_NO_PROBE = '1';
  env.TMP = path.join(workDir, 'tmp');
  env.TEMP = env.TMP;
  return env;
}

function runCli(side, cliArgs, workDir) {
  return new Promise((resolve) => {
    const bin = side === 'node' ? process.execPath : RUST_BIN;
    const spawnArgs = side === 'node' ? [NODE_CLI, ...cliArgs] : cliArgs;
    const child = spawn(bin, spawnArgs, {
      cwd: workDir,
      env: baseEnv(workDir),
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => { try { child.kill(); } catch { /* ignore */ } }, 60_000);
    child.stdout.on('data', (chunk) => { stdout += String(chunk); });
    child.stderr.on('data', (chunk) => { stderr += String(chunk); });
    child.on('error', (error) => {
      clearTimeout(timer);
      resolve({ code: -1, stdout, stderr: `${stderr}${error.message}` });
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code: code == null ? -1 : code, stdout, stderr });
    });
  });
}

function parseJson(stdout) {
  const line = String(stdout).split(/\r?\n/).filter((item) => item.trim().startsWith('{')).pop();
  if (!line) return null;
  try { return JSON.parse(line); } catch { return null; }
}

function listRecipeFiles(workDir) {
  const dir = path.join(workDir, 'home', 'recipes');
  if (!fs.existsSync(dir)) return [];
  return fs.readdirSync(dir)
    .filter((name) => name.endsWith('.json')
      && !name.endsWith('.run.json')
      && !name.endsWith('.report.json')
      && !name.endsWith('.diff.json'))
    .sort();
}

function canonical(value) {
  if (Array.isArray(value)) return value.map(canonical);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = canonical(value[key]);
    return out;
  }
  return value;
}

function valueType(value) {
  if (value === null) return 'null';
  if (value === undefined) return 'missing';
  return typeof value;
}

function hashKind(value) {
  if (value === null || value === undefined) return null;
  if (typeof value === 'string' && /^[0-9a-f]{64}$/.test(value)) return 'sha256';
  return 'other';
}

/** Normalise a stored recipe: order-independent, volatile fields reduced to types. */
function normalizeRecipe(recipe) {
  const r = recipe && typeof recipe === 'object' ? recipe : {};
  return canonical({
    name: r.name ?? null,
    version: r.version ?? 1,
    steps: r.steps ?? [],
    params: r.params === undefined ? null : r.params,
    policy: r.policy === undefined ? null : r.policy,
    safety: r.safety === undefined ? null : r.safety,
    approved: r.approved === true,
    approvedAt: valueType(r.approvedAt),
    approver: r.approver ?? null,
    approverHost: valueType(r.approverHost),
    stepsHash: hashKind(r.stepsHash),
    contentHash: hashKind(r.contentHash),
    expiresAt: valueType(r.expiresAt),
    expiresAfterApproved: typeof r.expiresAt === 'number' && typeof r.approvedAt === 'number'
      ? r.expiresAt > r.approvedAt
      : null,
  });
}

function projectStep(step) {
  if (!step || typeof step !== 'object') return step;
  const target = step.target && typeof step.target === 'object' ? step.target : null;
  const params = step.params && typeof step.params === 'object' ? step.params : null;
  return {
    kind: step.kind ?? null,
    method: step.method ?? null,
    selector: (target && typeof target.selector === 'string' && target.selector)
      || (params && typeof params.selector === 'string' && params.selector)
      || null,
    text: (target && typeof target.text === 'string' && target.text)
      || (params && typeof params.text === 'string' && params.text)
      || null,
    url: params && typeof params.url === 'string' ? params.url : null,
    origin: step.origin ?? null,
    path: step.path ?? null,
    ok: step.ok === false ? false : (step.ok === true ? true : null),
  };
}

/** Drafted recipe steps: only the replayable target fields matter here. */
function projectDraftStep(step) {
  if (!step || typeof step !== 'object') return step;
  const params = step.params && typeof step.params === 'object' ? step.params : null;
  return {
    method: step.method ?? null,
    selector: params && typeof params.selector === 'string' ? params.selector : null,
    text: params && typeof params.text === 'string' ? params.text : null,
    url: params && typeof params.url === 'string' ? params.url : null,
  };
}

function collectUrls(calls) {
  const urls = [];
  const walk = (value) => {
    if (Array.isArray(value)) { value.forEach(walk); return; }
    if (!value || typeof value !== 'object') return;
    if (typeof value.url === 'string' && value.url) urls.push(value.url);
    for (const child of Object.values(value)) walk(child);
  };
  for (const call of calls) {
    if (call.method === 'plan') walk(call.params.steps);
    else if (typeof call.params.url === 'string' && call.params.url) urls.push(call.params.url);
  }
  return [...new Set(urls)];
}

function confirmationKind(line) {
  if (typeof line !== 'string') return 'other';
  if (line.includes('已审批')) return 'approved';
  if (line.includes('approve 由人类执行') || line.includes('--confirm-human')) return 'human-gate';
  return 'other';
}

function projectCommand(step, cliArgs, result, workDir, calls) {
  const parsed = parseJson(result.stdout);
  const command = cliArgs[0];
  const sub = cliArgs[1];
  const out = {
    args: cliArgs.join(' '),
    code: result.code,
    ok: parsed ? parsed.ok === true : null,
    errorCode: parsed && parsed.error ? (parsed.error.code ?? null) : null,
  };
  if (!parsed) {
    out.stdout = String(result.stdout).slice(0, 800);
    out.stderr = String(result.stderr).slice(0, 800);
    return out;
  }
  const dryRun = parsed.dryRun === true;
  if (dryRun) {
    const r = parsed.result && typeof parsed.result === 'object' ? parsed.result : {};
    out.dryRun = true;
    out.plan = {
      risk: r.risk ?? null,
      steps: (Array.isArray(r.steps) ? r.steps : []).map((item) => item.method || item.action || null),
      paths: (Array.isArray(r.steps) ? r.steps : []).flatMap((item) => (Array.isArray(item.paths) ? item.paths : [])),
      confirmations: (Array.isArray(r.confirmations) ? r.confirmations : []).map(confirmationKind),
    };
  }
  if (command === 'recipe') {
    const r = parsed.result && typeof parsed.result === 'object' ? parsed.result : {};
    switch (sub) {
      case 'save':
        out.name = r.name ?? null;
        out.file = r.file ?? null;
        out.stepCount = typeof r.steps === 'number' ? r.steps : (typeof r.count === 'number' ? r.count : null);
        break;
      case 'list':
        out.dir = r.dir ?? null;
        out.recipes = (Array.isArray(r.recipes) ? r.recipes : []).map((item) => ({
          name: item.name, title: item.title, steps: item.steps, version: item.version,
          file: item.file, broken: item.broken,
        }));
        break;
      case 'show':
        out.name = r.name ?? null;
        out.recipe = r.recipe ? normalizeRecipe(r.recipe) : null;
        break;
      case 'approve':
        if (parsed.ok) {
          out.name = r.name ?? null;
          out.approved = r.approved ?? null;
          out.approver = r.approver ?? null;
        }
        break;
      case 'run':
        if (parsed.ok && !dryRun) {
          out.completed = r.completed ?? null;
          out.resultOk = r.ok ?? null;
        }
        break;
      case 'draft':
        if (parsed.ok && !dryRun) {
          out.name = r.name ?? null;
          out.file = typeof r.file === 'string' ? path.basename(r.file) : null;
          out.steps = (Array.isArray(r.steps) ? r.steps : []).map(projectDraftStep);
          out.skippedMethods = (Array.isArray(r.skipped) ? r.skipped : []).map((item) => item.method);
        }
        break;
      default:
        break;
    }
  }
  if (command === 'session' && sub === 'run-log' && parsed.ok) {
    const r = parsed.result && typeof parsed.result === 'object' ? parsed.result : {};
    const steps = Array.isArray(r.steps) ? r.steps : (Array.isArray(r.entries) ? r.entries : []);
    out.steps = steps.map(projectStep);
    out.hasSecret = JSON.stringify(parsed).includes('runlog-secret');
  }
  if (step.includeRpcMethods) out.rpcMethods = [...new Set(calls.map((call) => call.method))];
  if (step.includeRpcUrls) out.rpcUrls = collectUrls(calls);
  // Report files differ between the CLIs; only recipe definition files are compared.
  if (!(command === 'recipe' && sub === 'run')) out.files = listRecipeFiles(workDir);
  if (step.snapshot) {
    const file = path.join(workDir, 'home', 'recipes', `${step.snapshot}.json`);
    out.snapshot = fs.existsSync(file) ? normalizeRecipe(JSON.parse(fs.readFileSync(file, 'utf8'))) : null;
  }
  return out;
}

// ---------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------

function editRecipe(workDir, name, mutate) {
  const file = path.join(workDir, 'home', 'recipes', `${name}.json`);
  const recipe = JSON.parse(fs.readFileSync(file, 'utf8'));
  mutate(recipe);
  fs.writeFileSync(file, JSON.stringify(recipe, null, 2) + '\n');
}

const cases = [
  {
    name: 'store',
    noRpc: true,
    steps: [
      { cli: ['recipe', 'save', 'e2e-recipe', '--file', RECIPE_BASIC, '--json'], snapshot: 'e2e-recipe' },
      { cli: ['recipe', 'list', '--json'] },
      { cli: ['recipe', 'show', 'e2e-recipe', '--json'] },
      { cli: ['recipe', 'rm', 'e2e-recipe', '--json'] },
      { cli: ['recipe', 'list', '--json'] },
      { cli: ['recipe', 'rm', 'e2e-recipe', '--json'] },
    ],
  },
  {
    name: 'approval',
    steps: [
      { cli: ['recipe', 'save', 'e2e-recipe', '--file', RECIPE_BASIC, '--json'] },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'approve', 'e2e-recipe', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'approve', 'e2e-recipe', '--confirm-human', '--by', 'e2e', '--json'], snapshot: 'e2e-recipe' },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--json'] },
      {
        edit: (workDir) => editRecipe(workDir, 'e2e-recipe', (recipe) => {
          recipe.steps.push({ method: 'click', params: { selector: '#other' } });
        }),
      },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'approve', 'e2e-recipe', '--confirm-human', '--by', 'e2e', '--json'] },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--json'] },
      {
        edit: (workDir) => editRecipe(workDir, 'e2e-recipe', (recipe) => {
          recipe.expiresAt = Date.now() - 1000;
        }),
      },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'approve', 'e2e-recipe', '--confirm-human', '--by', 'e2e', '--json'] },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--json'] },
      { cli: ['recipe', 'rm', 'e2e-recipe', '--json'] },
    ],
  },
  {
    name: 'dry-run',
    noRpc: true,
    steps: [
      { cli: ['recipe', 'save', 'e2e-recipe', '--file', RECIPE_BASIC, '--dry-run', '--json'] },
      { cli: ['recipe', 'list', '--dry-run', '--json'] },
      { cli: ['recipe', 'show', 'e2e-recipe', '--dry-run', '--json'] },
      { cli: ['recipe', 'draft', '--name', 'drafted', '--session', 's1', '--dry-run', '--json'] },
      { cli: ['recipe', 'approve', 'e2e-recipe', '--confirm-human', '--by', 'e2e', '--dry-run', '--json'] },
      { cli: ['recipe', 'save', 'e2e-recipe', '--file', RECIPE_BASIC, '--json'] },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--dry-run', '--json'] },
      { cli: ['recipe', 'approve', 'e2e-recipe', '--confirm-human', '--by', 'e2e', '--json'] },
      { cli: ['recipe', 'run', 'e2e-recipe', '--session', 's1', '--dry-run', '--json'] },
      { cli: ['recipe', 'rm', 'e2e-recipe', '--dry-run', '--json'] },
      { cli: ['recipe', 'rm', 'e2e-recipe', '--json'] },
    ],
  },
  {
    name: 'draft',
    steps: [
      { cli: ['session', 'run-log', 's1', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'draft', '--name', 'drafted', '--session', 's1', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'approve', 'drafted', '--confirm-human', '--by', 'e2e', '--json'] },
      { cli: ['recipe', 'run', 'drafted', '--session', 's1', '--json'], includeRpcUrls: true },
      { cli: ['recipe', 'rm', 'drafted', '--json'] },
    ],
  },
  {
    name: 'params',
    steps: [
      { cli: ['recipe', 'save', 'param-recipe', '--file', RECIPE_PARAM, '--json'], snapshot: 'param-recipe' },
      { cli: ['recipe', 'approve', 'param-recipe', '--confirm-human', '--by', 'e2e', '--json'], snapshot: 'param-recipe' },
      { cli: ['recipe', 'run', 'param-recipe', '--session', 's1', '--param', 'path=from-cli', '--json'], includeRpcUrls: true },
      { cli: ['recipe', 'run', 'param-recipe', '--session', 's1', '--json'], includeRpcMethods: true },
      {
        edit: (workDir) => editRecipe(workDir, 'param-recipe', (recipe) => {
          recipe.policy = { ...(recipe.policy || {}), sync: true };
        }),
      },
      { cli: ['recipe', 'run', 'param-recipe', '--session', 's1', '--param', 'path=from-cli', '--json'], includeRpcMethods: true },
      { cli: ['recipe', 'rm', 'param-recipe', '--json'] },
    ],
  },
];

// ---------------------------------------------------------------------------
// Execution and comparison
// ---------------------------------------------------------------------------

async function runCase(testCase, side) {
  const workDir = path.join(WORK_ROOT, testCase.name);
  cleanDir(workDir);
  writeFixtures(workDir);
  stubSide = side;
  rpcLog = [];
  const commands = [];
  for (const step of testCase.steps) {
    if (typeof step.edit === 'function') {
      step.edit(workDir);
      commands.push({ edit: true });
      continue;
    }
    const start = rpcLog.length;
    const result = await runCli(side, step.cli, workDir);
    const calls = rpcLog.slice(start);
    commands.push(projectCommand(step, step.cli, result, workDir, calls));
  }
  return {
    commands,
    ...(testCase.noRpc !== undefined ? { noRpc: rpcLog.length === 0 } : {}),
  };
}

function normalizeForCompare(run) {
  return { commands: run.commands, ...(run.noRpc !== undefined ? { noRpc: run.noRpc } : {}) };
}

function diffRun(name, nodeRun, rustRun) {
  const left = normalizeForCompare(nodeRun);
  const right = normalizeForCompare(rustRun);
  const issues = [];
  if (left.noRpc !== right.noRpc) {
    issues.push(`noRpc: node=${left.noRpc} rust=${right.noRpc}`);
  }
  const count = Math.max(left.commands.length, right.commands.length);
  for (let index = 0; index < count; index += 1) {
    const a = left.commands[index];
    const b = right.commands[index];
    if (!a || !b) {
      issues.push(`命令 ${index} 缺失`);
      continue;
    }
    if (JSON.stringify(a) !== JSON.stringify(b)) {
      issues.push(`命令 ${index} 不一致：${a.args || b.args || '(edit)'}\n--- node ---\n${JSON.stringify(a, null, 2)}\n--- rust ---\n${JSON.stringify(b, null, 2)}`);
    }
  }
  if (issues.length) {
    fs.mkdirSync(DIFF_ROOT, { recursive: true });
    fs.writeFileSync(path.join(DIFF_ROOT, `${name}.txt`), issues.join('\n\n') + '\n');
  }
  return issues;
}

async function main() {
  if (CHECK && !RUST_BIN) {
    console.error('gen-recipe-cases: Rust CLI binary not found; build rust/app or pass --rust-bin <path>');
    process.exit(2);
  }
  fs.mkdirSync(WORK_ROOT, { recursive: true });
  fs.mkdirSync(EXPECTED_ROOT, { recursive: true });
  fs.mkdirSync(DIFF_ROOT, { recursive: true });
  const server = await startStub();
  const selected = cases.filter((testCase) => !ONLY || testCase.name.includes(ONLY));
  const report = { check: CHECK, rustBin: RUST_BIN, total: selected.length, passed: 0, failed: [], cases: [] };
  try {
    for (const testCase of selected) {
      const nodeRun = await runCase(testCase, 'node');
      if (!CHECK) {
        fs.writeFileSync(
          path.join(EXPECTED_ROOT, `${testCase.name}.json`),
          JSON.stringify(normalizeForCompare(nodeRun), null, 2) + '\n',
        );
        report.passed += 1;
        report.cases.push({ name: testCase.name, commands: nodeRun.commands.length });
        if (!JSON_ONLY) console.log(`  [ok] ${testCase.name} (${nodeRun.commands.length} commands)`);
        continue;
      }
      const rustRun = await runCase(testCase, 'rust');
      const issues = diffRun(testCase.name, nodeRun, rustRun);
      if (issues.length) {
        report.failed.push(testCase.name);
        report.cases.push({ name: testCase.name, issues: issues.length });
        if (!JSON_ONLY) console.log(`  [FAIL] ${testCase.name} (${issues.length} diffs)`);
      } else {
        report.passed += 1;
        report.cases.push({ name: testCase.name, commands: nodeRun.commands.length });
        if (!JSON_ONLY) console.log(`  [ok] ${testCase.name} (${nodeRun.commands.length} commands)`);
      }
    }
  } finally {
    await new Promise((resolve) => server.close(resolve));
  }
  fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n');
  if (JSON_ONLY) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(`\n${CHECK ? '对比' : '生成'}完成：${report.passed}/${report.total} 通过，${report.failed.length} 失败`);
    if (CHECK && report.failed.length) {
      console.log('失败项：' + report.failed.join(', '));
      console.log('差异明细：' + path.join(DIFF_ROOT, '<case>.txt'));
    }
  }
  if (CHECK && report.failed.length) process.exitCode = 1;
}

main().catch((error) => {
  console.error(error && error.stack ? error.stack : error);
  process.exit(1);
});
