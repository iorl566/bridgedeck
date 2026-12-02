// tools/mcp-freeze.mjs —— MCP 工具面契约冻结（Phase 2 单一源）。
//
// 目的：把 95 个 MCP 工具的「对外契约」——名称、顺序、描述、inputSchema、映射的协议方法、
// 审批分级——从 Node 侧单一源抽取成**稳定 JSON**，供：
//   1. `crates/bb-mcp` 直接嵌入（include_str!），保证 Rust 侧不手写任何工具表；
//   2. `tools/migration/diff-mcp.mjs` 与 Node 实测 `tools/list` 对账；
//   3. 文档/审计引用同一份数据。
//
// 单一源：mcp/tools.mjs 的 createBrowserTools(ctx) + mcp/tool-methods.mjs 的 TOOL_METHODS
//         + mcp/tool-policy.mjs 的 deriveTier/policyFor。
//
// 用法：
//   node tools/mcp-freeze.mjs            # 生成 protocol/mcp-tools.json
//   node tools/mcp-freeze.mjs --check    # 漂移门禁（不一致 exit 1）
//
// 约束：只读 mcp/**；只写 protocol/mcp-tools.json。不启动 MCP server、不连 daemon。

import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT = path.join(ROOT, 'protocol', 'mcp-tools.json');

/**
 * 直接向 Node MCP server 发 initialize + tools/list，取回**真实的** tools/list 条目。
 *
 * 为什么不用 `createBrowserTools()` 重新拼装：Node 对外输出的每个条目还带
 * `title` / `annotations` / `_meta.policy`（含 approvalGrade、featureGates 等），
 * 这些由 server.mjs 现场派生。重新拼装等于在生成器里再实现一遍 Node 的逻辑，
 * 一旦 Node 改了就会静默漂移；直接取真实输出才是"单一源"。
 */
async function captureNodeToolsList() {
  const home = fs.mkdtempSync(path.join(requireTempRoot(), 'bb-mcp-freeze-'));
  const child = spawn(process.execPath, [path.join(ROOT, 'mcp', 'server.mjs')], {
    cwd: ROOT,
    env: { ...process.env, BB_HOME: home, BB_AUTO_START: '0', BB_NO_PROBE: '1' },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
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
      const timer = setTimeout(() => reject(new Error(`Node MCP 对 ${method} 无响应`)), 20000);
      waiters.set(id, (m) => {
        clearTimeout(timer);
        resolve(m);
      });
      child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n');
    });
  try {
    await request('initialize', {
      protocolVersion: '2024-11-05',
      capabilities: {},
      clientInfo: { name: 'mcp-freeze', version: '0.0.0' },
    });
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', method: 'notifications/initialized' }) + '\n');
    const res = await request('tools/list', {});
    if (!res || !res.result || !Array.isArray(res.result.tools)) {
      throw new Error('Node MCP tools/list 返回结构不符合预期');
    }
    return { tools: res.result.tools, meta: res.result._meta ?? null };
  } finally {
    try {
      child.kill();
    } catch {
      /* ignore */
    }
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }
}

function requireTempRoot() {
  return process.env.TEMP || process.env.TMP || '/tmp';
}

/** Windows 上动态 import 绝对路径必须转成 file:// URL，否则报 ERR_UNSUPPORTED_ESM_URL_SCHEME。 */
const load = (relative) => import(pathToFileURL(path.join(ROOT, relative)).href);

const { createBrowserTools } = await load('mcp/tools.mjs');
const { TOOL_METHODS } = await load('mcp/tool-methods.mjs');
const { deriveTier, policyFor, APPROVAL_ALWAYS } = await load('mcp/tool-policy.mjs');

/** 构造工具只需要 ctx 存在；`run` 不会被调用，但工厂可能在构造期读 ctx 字段。 */
function stubCtx() {
  const never = async () => {
    throw new Error('mcp-freeze: ctx.rpc/runCliJson 不应在冻结阶段被调用');
  };
  return {
    rpc: never,
    ensureSession: never,
    withSession: (_session, params) => params,
    parseDurationMs: (value, fallback = 0) => (value === undefined ? fallback : Number(value)),
    runCliJson: never,
    HOME: path.join(ROOT, '.tmp', 'mcp-freeze-home'),
    state: { sessionId: null, sessionScope: null },
  };
}

const tools = createBrowserTools(stubCtx());

/** 稳定序列化：对象键递归排序，保证逐字节可复现。 */
function stable(value) {
  if (Array.isArray(value)) return value.map(stable);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = stable(value[key]);
    return out;
  }
  return value;
}

const rows = tools.map((tool, index) => {
  const policy = tool.policy || policyFor(tool.name, tool);
  return {
    index,
    name: tool.name,
    method: TOOL_METHODS[tool.name] ?? null,
    description: tool.description ?? '',
    inputSchema: stable(tool.inputSchema ?? { type: 'object', properties: {} }),
    tier: deriveTier(tool),
    approvalAlways: APPROVAL_ALWAYS.includes(tool.name),
    policy: policy
      ? {
          tier: policy.tier ?? null,
          requiresApproval: policy.requiresApproval === true,
          noApprovalReason: policy.noApprovalReason ?? null,
        }
      : null,
  };
});

const methodsUsed = [...new Set(rows.map((r) => r.method).filter(Boolean))].sort();
const missingMethod = rows.filter((r) => !r.method).map((r) => r.name);
const duplicateNames = rows
  .map((r) => r.name)
  .filter((name, i, all) => all.indexOf(name) !== i);

const schemaHash = createHash('sha256')
  .update(JSON.stringify(stable(rows.map((r) => ({ name: r.name, description: r.description, inputSchema: r.inputSchema })))))
  .digest('hex');

// 捕获 Node 真实 tools/list 条目（含 title/annotations/_meta.policy），作为对外契约的一部分。
const captured = await captureNodeToolsList();
const alignment = captured.tools.map((tool, i) => ({ i, captured: tool.name, frozen: rows[i] ? rows[i].name : null }));
const misaligned = alignment.filter((a) => a.captured !== a.frozen);
if (misaligned.length) {
  throw new Error(
    `工具顺序/名称不一致，冻结会错位：${JSON.stringify(misaligned.slice(0, 5))}（captured=${captured.tools.length} frozen=${rows.length}）`,
  );
}
const listEntries = stable(captured.tools);
const listHash = createHash('sha256').update(JSON.stringify(listEntries)).digest('hex');

const payload = {
  schema: 'bridge.mcp-tools/1',
  generator: 'tools/mcp-freeze.mjs',
  source: ['mcp/tools.mjs', 'mcp/tool-methods.mjs', 'mcp/tool-policy.mjs', 'mcp/server.mjs（tools/list 实测条目）'],
  counts: {
    tools: rows.length,
    distinctMethods: methodsUsed.length,
    duplicateNames: duplicateNames.length,
    toolsWithoutMethod: missingMethod.length,
    listEntries: listEntries.length,
  },
  schemaHash,
  listHash,
  methodsUsed,
  tools: rows,
  listEntries,
  listMeta: captured.meta ? stable(captured.meta) : null,
};

const text = JSON.stringify(payload, null, 2) + '\n';
const check = process.argv.includes('--check');

if (check) {
  if (!fs.existsSync(OUT)) {
    console.error(`mcp-freeze --check: 缺少 ${path.relative(ROOT, OUT)}，先运行 node tools/mcp-freeze.mjs`);
    process.exit(1);
  }
  const current = fs.readFileSync(OUT, 'utf8');
  if (current === text) {
    console.log(`mcp-freeze --check: OK  tools=${rows.length} methods=${methodsUsed.length} schemaHash=${schemaHash.slice(0, 16)}…`);
    process.exit(0);
  }
  const a = current.split('\n');
  const b = text.split('\n');
  const at = a.findIndex((line, i) => line !== b[i]);
  console.error(`mcp-freeze --check: DRIFT 首个差异行 ${at + 1}`);
  console.error(`  磁盘: ${JSON.stringify(a[at] ?? '<eof>')}`);
  console.error(`  生成: ${JSON.stringify(b[at] ?? '<eof>')}`);
  console.error('  修复：node tools/mcp-freeze.mjs');
  process.exit(1);
}

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, text, 'utf8');
console.log(`mcp-freeze: 写入 ${path.relative(ROOT, OUT)}（${Buffer.byteLength(text)} 字节）`);
console.log(`mcp-freeze: tools=${rows.length} distinctMethods=${methodsUsed.length} schemaHash=${schemaHash.slice(0, 16)}…`);
if (duplicateNames.length) console.log(`mcp-freeze: 警告 重复工具名 ${duplicateNames.length}：${duplicateNames.slice(0, 5).join(',')}`);
if (missingMethod.length) console.log(`mcp-freeze: 警告 无映射方法 ${missingMethod.length}：${missingMethod.slice(0, 5).join(',')}`);
