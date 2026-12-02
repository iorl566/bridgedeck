// tools/migration/diff-mcp.mjs —— Node MCP server vs Rust MCP server 差分（Phase 2 / G2 验收）。
//
// 为什么必须单独做：CLI 的差分工具（diff-replay/diff-mock）走的是进程参数 + stdout，
// 而 MCP 是**长驻进程 + stdio 上的 newline-delimited JSON-RPC**，握手顺序、能力协商、
// 错误码形状都是另一套契约，不能用 CLI 的对照方式代替。
//
// 覆盖：
//   1. initialize（serverInfo / capabilities）
//   2. tools/list（**G2 的核心**：95 个工具的名称/顺序/描述/inputSchema）
//   3. tools/call 未知工具（错误码与消息形状）
//   4. 未知 method（JSON-RPC 错误）
//   5. tools/call 正常路径（对同一个 mock daemon，比较结果包装形状）
//
// 用法：
//   node tools/migration/diff-mcp.mjs            # 人读
//   node tools/migration/diff-mcp.mjs --json     # 写 reports/phase2/diff-mcp.json
//   node tools/migration/diff-mcp.mjs --only=tools-list
//
// 退出码：0 全部一致；1 有差异；2 Rust 二进制缺失 / 任一侧起不来（SKIP，不算通过）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const NODE_MCP = path.join(ROOT, 'mcp', 'server.mjs');
const RUST_MCP = path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-mcp.exe' : 'bb-mcp');
const REPORT_PATH = path.join(ROOT, 'reports', 'phase2', 'diff-mcp.json');
const ALLOWLIST_PATH = path.join(ROOT, 'tools', 'migration', 'diff-mcp-allowlist.json');

const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const selfCheck = argv.includes('--self-check');
const only = (argv.find((a) => a.startsWith('--only=')) || '').slice('--only='.length) || null;

function log(m) {
  if (!asJson) process.stderr.write(`[diff-mcp] ${m}\n`);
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

// ---------------------------------------------------------------------------
// mock daemon：tools/call 正常路径需要一个能应答 /rpc 的对端
// ---------------------------------------------------------------------------
async function startMock() {
  const port = await freePort();
  const seen = [];
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const raw = Buffer.concat(chunks).toString('utf8');
      if (req.method === 'GET' && String(req.url).startsWith('/health')) {
        const body = JSON.stringify({ ok: true, service: 'browser-bridge', version: '0.4.5', protocol: '2.0' });
        res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body), connection: 'close' });
        res.end(body);
        return;
      }
      let parsed = {};
      try {
        parsed = raw ? JSON.parse(raw) : {};
      } catch {
        parsed = {};
      }
      const method = parsed.method || parsed.op || '';
      seen.push(method);
      const payload = { ok: true, result: { service: 'browser-bridge', url: 'https://example.test/', title: 'Mock Page', observation: 'page text', refs: 3 } };
      const text = JSON.stringify(payload);
      res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text), connection: 'close' });
      res.end(text);
    });
  });
  await new Promise((r) => server.listen(port, '127.0.0.1', r));
  return { server, port, seen };
}

// ---------------------------------------------------------------------------
// stdio JSON-RPC 客户端（newline-delimited）
// ---------------------------------------------------------------------------
class McpClient {
  constructor(label, exe, args, env) {
    this.label = label;
    this.nextId = 100;
    this.pending = new Map();
    this.stdoutLines = [];
    this.badLines = [];
    this.stderrBytes = 0;
    this.exited = null;
    this.child = spawn(exe, args, { cwd: ROOT, env, stdio: ['pipe', 'pipe', 'pipe'] });
    const rl = readline.createInterface({ input: this.child.stdout });
    rl.on('line', (line) => {
      const trimmed = line.trim();
      if (!trimmed) return;
      this.stdoutLines.push(trimmed);
      let msg;
      try {
        msg = JSON.parse(trimmed);
      } catch {
        this.badLines.push(trimmed.slice(0, 200));
        return;
      }
      if (msg && msg.id !== undefined && this.pending.has(msg.id)) {
        const { resolve } = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        resolve(msg);
      }
    });
    this.child.stderr.on('data', (d) => {
      this.stderrBytes += d.length;
    });
    this.child.on('close', (code) => {
      this.exited = code;
      for (const [id, { reject }] of this.pending) {
        this.pending.delete(id);
        reject(new Error(`${label} 在等待 id=${id} 时退出（code=${code}）`));
      }
    });
  }

  send(message) {
    this.child.stdin.write(JSON.stringify(message) + '\n');
  }

  notify(method, params) {
    this.send({ jsonrpc: '2.0', method, ...(params ? { params } : {}) });
  }

  request(method, params, timeoutMs = 15000) {
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${this.label} 对 ${method} 在 ${timeoutMs}ms 内无响应`));
      }, timeoutMs);
      this.pending.set(id, {
        resolve: (m) => {
          clearTimeout(timer);
          resolve(m);
        },
        reject: (e) => {
          clearTimeout(timer);
          reject(e);
        },
      });
      this.send({ jsonrpc: '2.0', id, method, ...(params !== undefined ? { params } : {}) });
    });
  }

  async close() {
    try {
      this.child.stdin.end();
    } catch {
      /* ignore */
    }
    const deadline = Date.now() + 3000;
    while (this.exited === null && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 50));
    }
    if (this.exited === null) this.child.kill();
  }
}

// ---------------------------------------------------------------------------
// 归一化与比较
// ---------------------------------------------------------------------------
function normalize(value, keyHint = '') {
  if (value === null || typeof value !== 'object') {
    if (typeof value === 'string' && /^(protocolVersion|version)$/i.test(keyHint)) return '<version>';
    return value;
  }
  if (Array.isArray(value)) return value.map((v) => normalize(v, keyHint));
  const out = {};
  for (const k of Object.keys(value)) {
    // 注意 elapsedMs 等计时字段会出现在 _meta 等**嵌套**位置，必须按键名在任何层级归一化，
    // 否则同一实现自检都会因为耗时不同而报差异（首版就漏了这一层）。
    // 另外 MCP 的 _meta 用**扁平命名空间键**（如 "browser-bridge/elapsedMs"），
    // 所以键名匹配要允许前缀，否则永远抓不到（第二次踩到）。
    if (/^(?:[^/]*\/)?(pid|port|uptimeMs|startedAt|timestamp|elapsedMs|durationMs|tookMs|waitedMs|latencyMs|at)$/i.test(k)) {
      out[k] = `<${k}>`;
      continue;
    }
    out[k] = normalize(value[k], k);
  }
  return out;
}

function diffValues(a, b, pointer = '', out = []) {
  const ta = a === null ? 'null' : Array.isArray(a) ? 'array' : typeof a;
  const tb = b === null ? 'null' : Array.isArray(b) ? 'array' : typeof b;
  if (ta !== tb) {
    out.push({ pointer: pointer || '/', kind: 'type', node: ta, rust: tb });
    return out;
  }
  if (ta === 'object') {
    for (const k of Object.keys(a)) {
      if (!(k in b)) out.push({ pointer: `${pointer}/${k}`, kind: 'missing-in-rust', node: String(JSON.stringify(a[k])).slice(0, 180) });
      else diffValues(a[k], b[k], `${pointer}/${k}`, out);
    }
    for (const k of Object.keys(b)) {
      if (!(k in a)) out.push({ pointer: `${pointer}/${k}`, kind: 'extra-in-rust', rust: String(JSON.stringify(b[k])).slice(0, 180) });
    }
    return out;
  }
  if (ta === 'array') {
    if (a.length !== b.length) out.push({ pointer: pointer || '/', kind: 'array-length', node: a.length, rust: b.length });
    for (let i = 0; i < Math.min(a.length, b.length); i += 1) diffValues(a[i], b[i], `${pointer}/${i}`, out);
    return out;
  }
  if (a !== b) out.push({ pointer: pointer || '/', kind: 'value', node: String(JSON.stringify(a)).slice(0, 180), rust: String(JSON.stringify(b)).slice(0, 180) });
  return out;
}

function sha256(text) {
  // 只用于报告里的"是否同一份 schema"指纹，不需要密码学强度
  let h = 0;
  for (let i = 0; i < text.length; i += 1) {
    h = (h * 31 + text.charCodeAt(i)) >>> 0;
  }
  return h.toString(16).padStart(8, '0');
}

// ---------------------------------------------------------------------------
// 主流程
// ---------------------------------------------------------------------------
const INIT_PARAMS = { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'diff-mcp', version: '0.0.0' } };

async function main() {
  const report = {
    schema: 'bridge.diff-mcp/1',
    generatedAt: new Date().toISOString(),
    rustBinary: { path: path.relative(ROOT, RUST_MCP), exists: fs.existsSync(RUST_MCP) },
    mock: null,
    cases: [],
    summary: null,
  };

  if (!selfCheck && !fs.existsSync(RUST_MCP)) {
    report.summary = { verdict: 'SKIP', reason: `Rust MCP 二进制不存在：${path.relative(ROOT, RUST_MCP)}；先 cargo build --release -p bb-mcp` };
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    process.exitCode = 2;
    return;
  }
  if (selfCheck) report.mode = 'self-check(node-vs-node)';

  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-mcp-diff-'));
  const home = path.join(tmpRoot, 'home');
  fs.mkdirSync(home, { recursive: true });
  const mock = await startMock();
  report.mock = { port: mock.port };
  fs.writeFileSync(
    path.join(home, 'daemon.json'),
    JSON.stringify({ pid: process.pid, port: mock.port, token: 'mock-token-not-a-secret', version: '0.4.5', startedAt: Date.now(), tls: false }),
    'utf8',
  );
  const env = { ...process.env, BB_HOME: home, BB_PORT: String(mock.port), BB_NO_PROBE: '1', BB_AUTO_START: '0' };

  const cases = [
    {
      id: 'initialize',
      // initialize 的 capabilities 是"能力声明"：Rust 只声明真正实现的能力，
      // 声明得比 Node 少是**有意的诚实行为**，不是漂移。因此只比可判定的核心字段，
      // 其余差异单独记在 capabilityDelta 里（信息性，不计入 diff）。
      run: async (c) => {
        const res = await c.request('initialize', INIT_PARAMS);
        const result = (res && res.result) || {};
        const declared = Object.keys((result.capabilities && result.capabilities.experimental) || {}).sort();
        return {
          core: normalize({
            protocolVersion: result.protocolVersion,
            serverName: result.serverInfo && result.serverInfo.name,
            toolsCapability: result.capabilities && result.capabilities.tools,
          }),
          declaredCapabilities: declared,
          declaredCount: declared.length,
        };
      },
      comparator: 'initialize-core',
    },
    { id: 'tools-list', run: async (c) => normalize(await c.request('tools/list', {})) },
    { id: 'tools-call-unknown-tool', run: async (c) => normalize(await c.request('tools/call', { name: 'no_such_tool_xyz', arguments: {} })) },
    { id: 'tools-call-validation', run: async (c) => normalize(await c.request('tools/call', { name: 'browser_rule_add', arguments: {} })) },
    { id: 'unknown-method', run: async (c) => normalize(await c.request('no/such/method', {})) },
    { id: 'tools-call-ok', run: async (c) => normalize(await c.request('tools/call', { name: 'browser_brief', arguments: {} })) },
  ].filter((c) => !only || c.id === only);

  // allowlist（差异必须显式声明）
  let allowEntries = [];
  let allowInfo = { path: path.relative(ROOT, ALLOWLIST_PATH), entries: 0, error: null };
  if (!argv.includes('--no-allowlist') && fs.existsSync(ALLOWLIST_PATH)) {
    try {
      const raw = JSON.parse(fs.readFileSync(ALLOWLIST_PATH, 'utf8'));
      allowEntries = Array.isArray(raw.entries) ? raw.entries : [];
      allowInfo.entries = allowEntries.length;
    } catch (err) {
      allowInfo.error = String((err && err.message) || err);
    }
  }
  const usedAllow = new Set();

  const nodeClient = new McpClient('node-mcp', NODE, [NODE_MCP], env);
  const rustClient = selfCheck
    ? new McpClient('rust-mcp(self-check 用 node 顶替)', NODE, [NODE_MCP], env)
    : new McpClient('rust-mcp', RUST_MCP, [], env);

  try {
    await nodeClient.request('initialize', INIT_PARAMS).catch(() => null);
    await rustClient.request('initialize', INIT_PARAMS).catch(() => null);
    nodeClient.notify('notifications/initialized');
    rustClient.notify('notifications/initialized');

    for (const c of cases) {
      const entry = { id: c.id, diffs: [], verdict: 'match', nodeError: null, rustError: null };
      let nodeRes = null;
      let rustRes = null;
      try {
        nodeRes = await c.run(nodeClient);
      } catch (err) {
        entry.nodeError = String(err.message || err);
      }
      try {
        rustRes = await c.run(rustClient);
      } catch (err) {
        entry.rustError = String(err.message || err);
      }
      if (nodeRes && rustRes) {
        if (c.comparator === 'initialize-core') {
          entry.diffs.push(...diffValues(nodeRes.core, rustRes.core));
          const onlyNode = nodeRes.declaredCapabilities.filter((x) => !rustRes.declaredCapabilities.includes(x));
          const onlyRust = rustRes.declaredCapabilities.filter((x) => !nodeRes.declaredCapabilities.includes(x));
          entry.capabilityDelta = { onlyNode, onlyRust, info: 'Rust 只声明真正实现的能力；声明少是有意的诚实行为，不计入 diff。' };
        } else {
          entry.diffs.push(...diffValues(nodeRes, rustRes));
        }
      } else if (nodeRes || rustRes) {
        entry.diffs.push({ pointer: '/', kind: 'one-side-failed', node: nodeRes ? 'ok' : entry.nodeError, rust: rustRes ? 'ok' : entry.rustError });
      }
      if (c.id === 'tools-list' && nodeRes && rustRes) {
        const nodeTools = (nodeRes.result && nodeRes.result.tools) || [];
        const rustTools = (rustRes.result && rustRes.result.tools) || [];
        entry.nodeToolCount = nodeTools.length;
        entry.rustToolCount = rustTools.length;
        entry.nodeNamesHash = sha256(nodeTools.map((t) => t.name).join('\n'));
        entry.rustNamesHash = sha256(rustTools.map((t) => t.name).join('\n'));
        entry.schemaHashMatches = entry.nodeNamesHash === entry.rustNamesHash;
      }
      // allowlist：未声明的差异一律失败；声明过的单独列出（不算"一致"）
      const remaining = [];
      const allowed = [];
      for (const d of entry.diffs) {
        const idx = allowEntries.findIndex((e, i) => !usedAllow.has(i) && e.case === c.id && e.pointer === d.pointer);
        if (idx >= 0) {
          usedAllow.add(idx);
          allowed.push({ ...d, allowStatus: allowEntries[idx].status || 'accepted', allowReason: allowEntries[idx].reason || '' });
        } else {
          remaining.push(d);
        }
      }
      entry.diffs = remaining;
      if (allowed.length) entry.allowedDiffs = allowed;
      entry.verdict = entry.diffs.length ? 'diff' : allowed.length ? 'match-with-allowlist' : 'match';
      report.cases.push(entry);
    }
  } finally {
    await nodeClient.close();
    await rustClient.close();
    if (typeof mock.server.closeAllConnections === 'function') mock.server.closeAllConnections();
    mock.server.close();
    try {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  report.mock.methodsSeen = [...new Set(mock.seen)];
  const diffs = report.cases.filter((c) => c.diffs.length);
  const withAllow = report.cases.filter((c) => (c.allowedDiffs || []).length);
  const staleAllowlist = allowEntries
    .map((e, i) => ({ i, e }))
    .filter(({ i }) => !usedAllow.has(i))
    .map(({ e }) => ({ case: e.case, pointer: e.pointer, reason: e.reason || '' }));
  const toolsListCase = report.cases.find((c) => c.id === 'tools-list');
  report.allowlist = { ...allowInfo, stale: staleAllowlist };
  report.summary = {
    total: report.cases.length,
    match: report.cases.filter((c) => c.verdict === 'match').length,
    matchWithAllowlist: withAllow.length,
    diff: diffs.length,
    toolCounts: toolsListCase ? { node: toolsListCase.nodeToolCount ?? null, rust: toolsListCase.rustToolCount ?? null } : null,
    verdict: diffs.length ? 'DIFF' : withAllow.length ? 'MATCH-WITH-ALLOWLIST' : 'MATCH',
  };
  process.exitCode = diffs.length ? 1 : 0;

  try {
    fs.mkdirSync(path.dirname(REPORT_PATH), { recursive: true });
    fs.writeFileSync(REPORT_PATH, JSON.stringify(report, null, 2) + '\n', 'utf8');
    report.reportPath = path.relative(ROOT, REPORT_PATH);
  } catch (err) {
    report.reportWriteError = String((err && err.message) || err);
  }

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    return;
  }
  console.log(`MCP 差分（Node vs Rust）：${report.summary.verdict}`);
  console.log('');
  console.log('用例'.padEnd(24) + '判定'.padEnd(10) + '差异数'.padStart(7));
  for (const c of report.cases) {
    console.log(String(c.id).padEnd(24) + String(c.verdict).padEnd(10) + String(c.diffs.length).padStart(7));
  }
  if (report.summary.toolCounts) console.log(`\ntools/list：node=${report.summary.toolCounts.node} rust=${report.summary.toolCounts.rust}`);
  for (const c of diffs) {
    console.log('');
    console.log(`[${c.id}] ${c.diffs.length} 处差异`);
    for (const d of c.diffs.slice(0, 12)) console.log(`    ${d.pointer} (${d.kind})  node=${d.node ?? '-'}  rust=${d.rust ?? '-'}`);
  }
  console.log('');
  console.log(`mock 收到的 RPC 方法：${JSON.stringify(report.mock.methodsSeen)}`);
  console.log(`报告：${report.reportPath || '(未写入)'}`);
}

main().catch((err) => {
  process.stderr.write(`[diff-mcp] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
