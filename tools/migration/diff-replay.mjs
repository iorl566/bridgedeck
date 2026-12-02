// tools/migration/diff-replay.mjs —— Node CLI vs Rust CLI 差分回放（Phase 1 验收基础设施）。
//
// 目的：证明"行为不漂移"。没有它，165 方法里任何一个命令的 Rust 实现都无法验收。
//
// 设计要点
//   1) **同一个 daemon**：两个被测 CLI 面对同一个隔离 daemon，状态完全一致，
//      否则比的是"两个 daemon 的状态"而不是"两个 CLI 的行为"。
//   2) **隔离**：BB_HOME=OS 临时目录、BB_PORT=随机空闲端口、BB_NO_PROBE=1，
//      绝不触碰用户真实 daemon（本机 52900）。
//   3) **归一化后再比**：pid / port / startedAt / uptime / 绝对路径 / 随机 id 必然不同，
//      不做归一化就永远 diff，做了归一化又可能把真差异吃掉 —— 所以保留 --inject-diff 负向测试，
//      证明归一化没有把差异也吞掉。
//   4) **token 永不输出**：归一化里 token 一律替换为 <redacted>，报告里不出现明文。
//
// 用法
//   node tools/migration/diff-replay.mjs                 # 全量用例
//   node tools/migration/diff-replay.mjs --only=status-json
//   node tools/migration/diff-replay.mjs --json          # 机器可读（写 reports/phase1/diff-replay.json）
//   node tools/migration/diff-replay.mjs --self-check    # Node vs Node 自检（应 0 差异）
//   node tools/migration/diff-replay.mjs --inject-diff   # 负向测试：故意注入差异，必须被报出
//
// 退出码：0 全部一致（含 expected-diff）；1 存在真实差异；2 Rust 二进制缺失（SKIP，不算通过）。

import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = path.join(ROOT, 'target', 'release', 'bb-cli.exe');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase1', 'diff-replay.json');
const ALLOWLIST_PATH = path.join(ROOT, 'tools', 'migration', 'diff-allowlist.json');

const argv = process.argv.slice(2);
const hasFlag = (name) => argv.includes(name);
const flagValue = (name) => {
  const hit = argv.find((a) => a.startsWith(name + '='));
  return hit ? hit.slice(name.length + 1) : null;
};

const asJson = hasFlag('--json');
const selfCheck = hasFlag('--self-check');
const injectDiff = hasFlag('--inject-diff');
const onlyFilter = flagValue('--only');

function log(msg) {
  if (!asJson) process.stderr.write(`[diff-replay] ${msg}\n`);
}

function round(x, d = 2) {
  return Number(Number(x).toFixed(d));
}

function findFreePort() {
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

function runOnce(exe, args, options = {}) {
  const started = process.hrtime.bigint();
  const r = spawnSync(exe, args, {
    cwd: ROOT,
    env: options.env || process.env,
    encoding: 'utf8',
    timeout: options.timeoutMs || 60_000,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const wallMs = Number(process.hrtime.bigint() - started) / 1e6;
  return {
    status: r.status,
    signal: r.signal,
    stdout: r.stdout || '',
    stderr: r.stderr || '',
    wallMs: round(wallMs, 3),
    error: r.error ? String(r.error.message || r.error) : null,
  };
}

function isPidAlive(pid) {
  if (!pid) return false;
  const r = spawnSync('tasklist', ['/FI', `PID eq ${pid}`, '/NH'], { encoding: 'utf8', timeout: 15_000 });
  return r.status === 0 && String(r.stdout || '').includes(String(pid));
}

function sleepSync(ms) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

// ---------------------------------------------------------------------------
// 归一化：把"必然不同"的值换成占位符；结构与类型必须保留
// ---------------------------------------------------------------------------

/** 键名 -> 占位符（大小写不敏感）。注意：这里只处理"计数器/时间/标识"类易变键。 */
const VOLATILE_KEYS = [
  [/^(pid)$/i, '<pid>'],
  [/^(port)$/i, '<port>'],
  [/^(token)$/i, '<redacted>'],
  [/^(at|ts|now)$/i, '<timestamp>'],
  [/^(startedat|startedatms|starttime|createdat|updatedat|connectedat|servedat|completedat|lastseenat)$/i, '<timestamp>'],
  [/^(uptimems|elapsedms|durationms|tookms|waitedms|latencyms)$/i, '<duration>'],
];

/** 字符串内容的归一化（端口/时间戳/临时路径/仓库路径）。 */
function normalizeString(value, ctx) {
  let out = value;
  // 端口
  out = out.replace(/127\.0\.0\.1:(\d+)/g, '127.0.0.1:<port>');
  out = out.replace(/\bport[ =:]+\d+/gi, 'port=<port>');
  // ISO 时间戳
  out = out.replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z?/g, '<timestamp>');
  // 隔离 home / 临时目录 / 各角色专属 home / 仓库绝对路径
  if (ctx.pathPlaceholders) {
    for (const p of ctx.pathPlaceholders) {
      if (p) out = out.split(p).join('<BB_HOME>');
    }
  }
  if (ctx.home) out = out.split(ctx.home).join('<BB_HOME>');
  if (ctx.tmpRoot) out = out.split(ctx.tmpRoot).join('<tmp>');
  out = out.split(ROOT).join('<repo>');
  out = out.replace(/\\\\/g, '/').split(path.sep).join('/');
  // 残留的反斜杠路径（Windows）
  out = out.replace(/[A-Za-z]:\\[^\s"']*/g, '<abs-path>');
  return out;
}

function normalize(value, ctx, keyHint = '') {
  if (value === null || value === undefined) return value;
  if (typeof value === 'string') {
    const rule = VOLATILE_KEYS.find(([re]) => re.test(keyHint));
    if (rule) return rule[1];
    return normalizeString(value, ctx);
  }
  if (typeof value === 'number') {
    const rule = VOLATILE_KEYS.find(([re]) => re.test(keyHint));
    if (rule) return rule[1];
    return value;
  }
  if (typeof value === 'boolean') {
    const rule = VOLATILE_KEYS.find(([re]) => re.test(keyHint));
    return rule ? rule[1] : value;
  }
  if (Array.isArray(value)) return value.map((item) => normalize(item, ctx, keyHint));
  if (typeof value === 'object') {
    const out = {};
    for (const k of Object.keys(value).sort()) out[k] = normalize(value[k], ctx, k);
    return out;
  }
  return value;
}

/** 解析 stdout 为 JSON；不是 JSON 返回 null。 */
function parseJson(text) {
  const t = String(text || '').trim();
  if (!t) return null;
  try {
    return JSON.parse(t);
  } catch {
    return null;
  }
}

// ---------------------------------------------------------------------------
// 差异比较（逐路径列出，便于直接贴进报告）
// ---------------------------------------------------------------------------

function typeName(v) {
  if (v === null) return 'null';
  if (Array.isArray(v)) return 'array';
  return typeof v;
}

function diffValues(a, b, pointer = '', out = []) {
  const ta = typeName(a);
  const tb = typeName(b);
  if (ta !== tb) {
    out.push({ pointer: pointer || '/', kind: 'type', node: `${ta}:${JSON.stringify(a)}`, rust: `${tb}:${JSON.stringify(b)}` });
    return out;
  }
  if (ta === 'object') {
    const ka = Object.keys(a).sort();
    const kb = Object.keys(b).sort();
    for (const k of ka) {
      if (!(k in b)) out.push({ pointer: `${pointer}/${k}`, kind: 'missing-in-rust', node: String(JSON.stringify(a[k])).slice(0, 200) });
    }
    for (const k of kb) {
      if (!(k in a)) out.push({ pointer: `${pointer}/${k}`, kind: 'extra-in-rust', rust: String(JSON.stringify(b[k])).slice(0, 200) });
    }
    for (const k of ka) {
      if (k in b) diffValues(a[k], b[k], `${pointer}/${k}`, out);
    }
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) {
      out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    }
    const n = Math.min(a.length, b.length);
    for (let i = 0; i < n; i += 1) diffValues(a[i], b[i], `${pointer}/${i}`, out);
    return out;
  }
  if (a !== b) out.push({ pointer: pointer || '/', kind: 'value', node: String(JSON.stringify(a)).slice(0, 200), rust: String(JSON.stringify(b)).slice(0, 200) });
  return out;
}

// ---------------------------------------------------------------------------
// 用例定义
// ---------------------------------------------------------------------------

function buildCases(ctx) {
  // 注意：错误路径用例必须给两个角色**各自独立但等价**的 home，
  // 否则第一个 CLI 可能顺手建了目录/文件，导致第二个 CLI 走到不同分支，
  // 比较的就不是"两个 CLI 的行为"而是"两次运行的状态差异"（自检会立刻暴露这一点）。
  const cases = [
    {
      id: 'status-json',
      desc: 'status --json（同一 daemon）',
      nodeArgs: ['status', '--json'],
      rustArgs: ['status', '--json'],
      comparator: 'json',
      nodeEnv: ctx.env,
      rustEnv: ctx.env,
    },
    {
      id: 'status-text',
      desc: 'status（文本表格）',
      nodeArgs: ['status'],
      rustArgs: ['status'],
      comparator: 'text',
      nodeEnv: ctx.env,
      rustEnv: ctx.env,
    },
    {
      id: 'version',
      desc: '--version（版本号本身允许不同）',
      nodeArgs: ['--version'],
      rustArgs: ['--version'],
      comparator: 'version',
      nodeEnv: ctx.env,
      rustEnv: ctx.env,
    },
    {
      id: 'help',
      desc: '--help（Node 有 30+ 子命令，Rust 当前是子集）',
      nodeArgs: ['--help'],
      rustArgs: ['--help'],
      comparator: 'exitcode-only',
      expectedDiffReason: 'Node help 列出全部已实现子命令；Rust 当前只实现 status，帮助文本必然是子集。',
      nodeEnv: ctx.env,
      rustEnv: ctx.env,
    },
    {
      id: 'read-no-session',
      desc: 'read --json（真实隔离 daemon、无浏览器扩展 → 无会话错误路径）',
      nodeArgs: ['read', '--json'],
      rustArgs: ['read', '--json'],
      comparator: 'json+exit',
      nodeEnv: ctx.env,
      rustEnv: ctx.env,
    },
    {
      id: 'click-no-session',
      desc: 'click --json（无会话错误路径）',
      nodeArgs: ['click', '@e1', '--json'],
      rustArgs: ['click', '@e1', '--json'],
      comparator: 'json+exit',
      nodeEnv: ctx.env,
      rustEnv: ctx.env,
    },
    {
      id: 'no-daemon',
      desc: 'status --json 指向不存在的 BB_HOME（无 daemon 路径）',
      nodeArgs: ['status', '--json'],
      rustArgs: ['status', '--json'],
      comparator: 'json+exit',
      // 关键：BB_PORT 必须指向一个**没有人监听**的端口，否则 CLI 可能回退去连
      // 那个还活着的隔离 daemon，导致同一用例时而成功时而失败（自检会暴露这种不确定性）。
      nodeEnv: { ...ctx.env, BB_HOME: ctx.nodeNoHome, BB_PORT: String(ctx.deadPort), BB_AUTO_START: '0' },
      rustEnv: { ...ctx.env, BB_HOME: ctx.rustNoHome, BB_PORT: String(ctx.deadPort), BB_AUTO_START: '0' },
    },
    {
      id: 'bad-home',
      desc: 'status --json 指向含损坏 daemon.json 的 BB_HOME',
      nodeArgs: ['status', '--json'],
      rustArgs: ['status', '--json'],
      comparator: 'json+exit',
      nodeEnv: { ...ctx.env, BB_HOME: ctx.nodeBadHome, BB_PORT: String(ctx.deadPort), BB_AUTO_START: '0' },
      rustEnv: { ...ctx.env, BB_HOME: ctx.rustBadHome, BB_PORT: String(ctx.deadPort), BB_AUTO_START: '0' },
    },
  ];
  return onlyFilter ? cases.filter((c) => c.id === onlyFilter) : cases;
}

// ---------------------------------------------------------------------------
// 差异 allowlist：计划 §5 要求"差异必须显式 allowlist"。
// 没有 allowlist 机制，"100% 差分"就只能靠人肉记住哪些差异是已知的；
// 有了它，未声明的差异一律阻断，已声明差异必须带理由与被审状态。
// 条目匹配规则：case + pointer 精确匹配（不做前缀/正则，避免"一处声明放过一片差异"）。
// ---------------------------------------------------------------------------

function loadAllowlist() {
  if (hasFlag('--no-allowlist')) return { entries: [], disabled: true };
  if (!fs.existsSync(ALLOWLIST_PATH)) return { entries: [], missing: true };
  try {
    const raw = JSON.parse(fs.readFileSync(ALLOWLIST_PATH, 'utf8'));
    return { entries: Array.isArray(raw.entries) ? raw.entries : [], schema: raw.schema || null };
  } catch (err) {
    return { entries: [], error: String((err && err.message) || err) };
  }
}

function applyAllowlist(caseId, diffs, allowEntries, usedIndexes) {
  const blocking = [];
  const allowed = [];
  for (const d of diffs) {
    const idx = allowEntries.findIndex((e, i) => !usedIndexes.has(i) && e.case === caseId && e.pointer === d.pointer);
    if (idx >= 0) {
      usedIndexes.add(idx);
      allowed.push({ ...d, allowReason: allowEntries[idx].reason || '', allowStatus: allowEntries[idx].status || 'accepted' });
    } else {
      blocking.push(d);
    }
  }
  return { blocking, allowed };
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------

async function main() {
  const rustAvailable = fs.existsSync(RUST_CLI) && !selfCheck;
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-diff-'));
  const home = path.join(tmpRoot, 'home');
  const nodeNoHome = path.join(tmpRoot, 'node-no-home');
  const rustNoHome = path.join(tmpRoot, 'rust-no-home');
  const nodeBadHome = path.join(tmpRoot, 'node-bad-home');
  const rustBadHome = path.join(tmpRoot, 'rust-bad-home');
  fs.mkdirSync(home, { recursive: true });
  // no-daemon 用例：两边都给"不存在的目录"（且互不相同），保证谁都不能替对方建目录而改变分支
  // bad-home 用例：两边都给同样的非法 daemon.json，验证 E_CONFIG_INVALID 路径
  for (const dir of [nodeBadHome, rustBadHome]) {
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'daemon.json'), '{ "port": 1234, "token": "x", ', 'utf8');
  }

  const port = await findFreePort();
  // 错误路径用例专用：一个"确认无人监听"的端口（拿到就释放，不会再被本进程占用）
  const deadPort = await findFreePort();
  const env = {
    ...process.env,
    BB_HOME: home,
    BB_PORT: String(port),
    BB_NO_PROBE: '1',
    BB_DAEMON_TRACE: '0',
  };

  const report = {
    schema: 'bridge.diff-replay/1',
    generatedAt: new Date().toISOString(),
    mode: selfCheck ? 'self-check(node-vs-node)' : injectDiff ? 'negative-test(inject-diff)' : 'node-vs-rust',
    rustCli: { path: path.relative(ROOT, RUST_CLI), exists: fs.existsSync(RUST_CLI) },
    isolation: {
      bbHome: 'OS 临时目录（运行结束删除）',
      bbPort: '随机空闲端口',
      bbNoProbe: '1',
      userDaemonTouched: false,
    },
    daemon: null,
    cases: [],
    summary: null,
  };

  let daemonPid = null;
  let cleanupInfo = null;
  let allowlistInfo = { path: path.relative(ROOT, ALLOWLIST_PATH), entries: 0, disabled: false, missing: false, error: null };
  let staleAllowlist = [];
  const usedAllowIndexes = new Set();

  try {
    log(`隔离 BB_HOME=${home} port=${port}`);
    const warmUp = runOnce(NODE, [NODE_CLI, 'status', '--json', '--port', String(port)], { env, timeoutMs: 90_000 });
    const daemonJson = path.join(home, 'daemon.json');
    if (warmUp.status !== 0 || !fs.existsSync(daemonJson)) {
      report.daemon = {
        started: false,
        reason: `隔离 daemon 未拉起（exit=${warmUp.status}）`,
        stderrTail: warmUp.stderr.split(/\r?\n/).filter(Boolean).slice(-6),
      };
      log('隔离 daemon 未拉起，终止（不假装有结果）');
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }
    const info = JSON.parse(fs.readFileSync(daemonJson, 'utf8'));
    daemonPid = Number(info.pid);
    report.daemon = {
      started: true,
      pid: daemonPid,
      requestedPort: port,
      actualPort: info.port,
      portMatchesRequested: info.port === port,
      version: info.version || null,
      tls: info.tls === true,
      uptimeMs: null,
    };
    if (info.port !== port) {
      report.daemon.reason = '隔离 daemon 端口与请求端口不一致，可能落到真实端口段；为安全起见终止';
      process.stdout.write(JSON.stringify(report, null, 2) + '\n');
      process.exitCode = 2;
      return;
    }

    const ctx = {
      home,
      tmpRoot,
      nodeNoHome,
      rustNoHome,
      nodeBadHome,
      rustBadHome,
      env,
      deadPort,
      pathPlaceholders: [home, nodeNoHome, rustNoHome, nodeBadHome, rustBadHome, tmpRoot],
    };
    const cases = buildCases(ctx);
    const allowlist = loadAllowlist();
    allowlistInfo = {
      path: path.relative(ROOT, ALLOWLIST_PATH),
      disabled: Boolean(allowlist.disabled),
      missing: Boolean(allowlist.missing),
      error: allowlist.error || null,
      entries: allowlist.entries.length,
    };

    for (const c of cases) {
      const nodeRes = runOnce(NODE, [NODE_CLI, ...c.nodeArgs], { env: c.nodeEnv, timeoutMs: 60_000 });
      let rustRes;
      if (selfCheck) {
        rustRes = runOnce(NODE, [NODE_CLI, ...c.rustArgs], { env: c.rustEnv, timeoutMs: 60_000 });
      } else if (rustAvailable) {
        rustRes = runOnce(RUST_CLI, c.rustArgs, { env: c.rustEnv, timeoutMs: 60_000 });
      } else {
        rustRes = null;
      }

      const entry = {
        id: c.id,
        desc: c.desc,
        comparator: c.comparator,
        node: { exitCode: nodeRes.status, wallMs: nodeRes.wallMs, stdoutBytes: nodeRes.stdout.length, stderrBytes: nodeRes.stderr.length },
        rust: rustRes ? { exitCode: rustRes.status, wallMs: rustRes.wallMs, stdoutBytes: rustRes.stdout.length, stderrBytes: rustRes.stderr.length } : null,
        diffs: [],
        verdict: 'skipped',
        note: null,
      };

      if (!rustRes) {
        entry.note = `Rust 二进制不存在：${path.relative(ROOT, RUST_CLI)}（先构建再跑）`;
        report.cases.push(entry);
        continue;
      }

      // ---- 比较 ----
      if (c.comparator === 'json' || c.comparator === 'json+exit') {
        const nodeJson = parseJson(nodeRes.stdout) ?? parseJson(nodeRes.stderr);
        const rustJson = parseJson(rustRes.stdout) ?? parseJson(rustRes.stderr);
        if (nodeJson === null || rustJson === null) {
          entry.diffs.push({
            pointer: '/',
            kind: 'not-json',
            node: nodeJson === null ? truncate(nodeRes.stdout || nodeRes.stderr) : 'json-ok',
            rust: rustJson === null ? truncate(rustRes.stdout || rustRes.stderr) : 'json-ok',
          });
        } else {
          const nJson = normalize(nodeJson, ctx);
          const rJson = normalize(rustJson, ctx);
          if (injectDiff) {
            // 负向测试：故意改掉一个字段，必须被 diffValues 抓出来
            rJson.__injected = 'diff-probe';
          }
          entry.diffs.push(...diffValues(nJson, rJson));
          entry.normalizedNode = nJson;
          entry.normalizedRust = rJson;
        }
        if (c.comparator === 'json+exit' && nodeRes.status !== rustRes.status) {
          entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.status, rust: rustRes.status });
        }
      } else if (c.comparator === 'text') {
        const nText = normalizeString(nodeRes.stdout.trim(), ctx);
        const rText = normalizeString(rustRes.stdout.trim(), ctx);
        if (injectDiff) entry.diffs.push(...diffLineSets(nText, rText, 'INJECTED-AS-EXPECTED'));
        else if (nText !== rText) entry.diffs.push(...diffLineSets(nText, rText));
        if (nodeRes.status !== rustRes.status) {
          entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.status, rust: rustRes.status });
        }
      } else if (c.comparator === 'version') {
        const isSemver = (s) => /^\d+\.\d+\.\d+/.test(String(s).trim());
        entry.note = `node=${String(nodeRes.stdout).trim()} rust=${String(rustRes.stdout).trim()}（版本号允许不同，但都必须是 semver）`;
        if (!isSemver(nodeRes.stdout)) entry.diffs.push({ pointer: '/stdout', kind: 'value', node: truncate(nodeRes.stdout), rust: 'expected-semver' });
        if (!isSemver(rustRes.stdout)) entry.diffs.push({ pointer: '/stdout', kind: 'value', node: 'expected-semver', rust: truncate(rustRes.stdout) });
        if (nodeRes.status !== rustRes.status) {
          entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.status, rust: rustRes.status });
        }
      } else if (c.comparator === 'exitcode-only') {
        entry.note = c.expectedDiffReason || null;
        if (nodeRes.status !== rustRes.status) {
          entry.diffs.push({ pointer: '/exitCode', kind: 'value', node: nodeRes.status, rust: rustRes.status });
        }
        if (!String(nodeRes.stdout || '').trim()) entry.diffs.push({ pointer: '/stdout', kind: 'empty', node: 'non-empty' });
        if (!String(rustRes.stdout || '').trim()) entry.diffs.push({ pointer: '/stdout', kind: 'empty', rust: 'non-empty' });
      }

      const allow = applyAllowlist(c.id, entry.diffs, allowlist.entries, usedAllowIndexes);
      entry.diffs = allow.blocking;
      if (allow.allowed.length) entry.allowedDiffs = allow.allowed;
      if (allow.blocking.length === 0 && allow.allowed.length === 0) entry.verdict = 'match';
      else if (allow.blocking.length === 0) entry.verdict = 'match-with-allowlist';
      else if (c.expectedDiffReason) entry.verdict = 'expected-diff';
      else entry.verdict = 'diff';
      report.cases.push(entry);
    }

    staleAllowlist = allowlist.entries
      .map((e, i) => ({ index: i, e }))
      .filter(({ index }) => !usedAllowIndexes.has(index))
      .map(({ e }) => ({ case: e.case, pointer: e.pointer, reason: e.reason || '' }));
  } finally {
    // 清理：只停自己登记的 pid，然后删临时目录
    const attempts = [];
    if (daemonPid) {
      const stop = runOnce(NODE, [NODE_CLI, 'daemon', 'stop', '--json'], { env, timeoutMs: 30_000 });
      attempts.push({ via: 'cli daemon stop --json', status: stop.status });
      const deadline = Date.now() + 10_000;
      while (Date.now() < deadline && isPidAlive(daemonPid)) sleepSync(150);
      if (isPidAlive(daemonPid)) {
        const kill = spawnSync('taskkill', ['/PID', String(daemonPid), '/T', '/F'], { encoding: 'utf8', timeout: 20_000 });
        attempts.push({ via: 'taskkill', status: kill.status });
      }
    }
    let tmpRemoved = false;
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
      tmpRemoved = !fs.existsSync(tmpRoot);
    } catch {
      tmpRemoved = false;
    }
    cleanupInfo = { attempts, daemonPidAliveAfterStop: daemonPid ? isPidAlive(daemonPid) : null, tmpRemoved };
  }

  const counts = report.cases.reduce(
    (acc, c) => {
      acc[c.verdict] = (acc[c.verdict] || 0) + 1;
      return acc;
    },
    {},
  );
  report.summary = {
    total: report.cases.length,
    match: counts.match || 0,
    matchWithAllowlist: counts['match-with-allowlist'] || 0,
    diff: counts.diff || 0,
    expectedDiff: counts['expected-diff'] || 0,
    skipped: counts.skipped || 0,
    allowlist: allowlistInfo,
    staleAllowlist,
    cleanup: cleanupInfo,
    verdict: null,
  };
  if (report.summary.skipped === report.summary.total) {
    report.summary.verdict = 'SKIP';
    process.exitCode = 2;
  } else if (report.summary.diff > 0) {
    report.summary.verdict = 'DIFF';
    process.exitCode = 1;
  } else {
    report.summary.verdict = 'MATCH';
    process.exitCode = 0;
  }

  try {
    fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
    fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');
    report.reportPath = path.relative(ROOT, REPORT_PATH);
  } catch (err) {
    report.reportWriteError = String(err && err.message ? err.message : err);
  }

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }

  // 人读摘要
  console.log(`差分回放（${report.mode}）：${report.summary.verdict}`);
  console.log('');
  console.log('用例'.padEnd(18) + '判定'.padEnd(22) + '差异数'.padStart(7) + '  exit(node/rust)');
  for (const c of report.cases) {
    const ex = c.rust ? `${c.node.exitCode}/${c.rust.exitCode}` : `${c.node.exitCode}/-`;
    console.log(String(c.id).padEnd(18) + String(c.verdict).padEnd(22) + String(c.diffs.length).padStart(7) + '  ' + ex);
  }
  const withDiffs = report.cases.filter((c) => c.diffs.length);
  if (withDiffs.length) {
    console.log('');
    console.log('差异明细：');
    for (const c of withDiffs) {
      console.log(`  [${c.id}] ${c.diffs.length} 处`);
      for (const d of c.diffs.slice(0, 12)) {
        console.log(`    ${d.pointer} (${d.kind})  node=${d.node ?? '-'}  rust=${d.rust ?? '-'}`);
      }
      if (c.diffs.length > 12) console.log(`    … 其余 ${c.diffs.length - 12} 处见 JSON`);
    }
  }
  console.log('');
  console.log(`清理：${JSON.stringify(report.summary.cleanup)}`);
  console.log(`报告：${report.reportPath || '(未写入)'}`);
}

function truncate(s, n = 200) {
  const t = String(s || '').replace(/\s+/g, ' ').trim();
  return t.length > n ? t.slice(0, n) + '…' : t;
}

/** 逐行比较文本，返回带行号的差异（避免整块文本无法定位）。 */
function diffLineSets(a, b, marker = null) {
  const al = String(a).split('\n');
  const bl = String(b).split('\n');
  const out = [];
  const n = Math.max(al.length, bl.length);
  for (let i = 0; i < n; i += 1) {
    const la = al[i];
    const lb = bl[i];
    if (la === lb) continue;
    out.push({ pointer: `/line/${i + 1}`, kind: marker || 'value', node: la === undefined ? '<absent>' : truncate(la, 160), rust: lb === undefined ? '<absent>' : truncate(lb, 160) });
    if (out.length >= 40) break;
  }
  return out;
}

main().catch((err) => {
  process.stderr.write(`[diff-replay] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
