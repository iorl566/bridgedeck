// tests/unit/record-await.test.mjs —— A8：wire 方法 `record.await`（对齐 BSK tool.record_await）的契约与语义。
//
// 本文件锁定四层事实：
//   1) schema / method-catalog：方法存在、参数面（timeoutMs + recording）、owner/effect/五维/可证明性；
//   2) 扩展 handler 语义（extension/src/ops.js 的 awaitRecording）：
//      - 无活跃录制 → 立即 { ok:true, active:false, waitedMs:0 }；
//      - 超时 → { ok:true, timedOut:true, active:true, waitedMs }（不抛错）；
//      - 录制结束后返回并确认落盘；指定 recording 时按 id 等待，未知 id → found:false；
//   3) MCP 映射：browser_record_await → record.await，timeout_ms 转成协议 timeoutMs 直接转发，
//      并保留历史输出字段 waited_ms / timed_out；
//   4) CLI：`record await` 子命令声明/计划存在（--recording / --timeout）。
// 扩展侧用最小 chrome stub 加载真实模块，不启动浏览器/daemon。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import { METHOD_SCHEMAS, validateMethodParams } from '../../lib/schemas.mjs';
import {
  CATALOG_BY_METHOD,
  METHOD_COUNT,
  METHOD_PROOF,
  METHOD_STATE,
  SESSION_QUEUE_BYPASS_METHODS,
  validateMethodProofs,
} from '../../lib/method-catalog.mjs';
import { isMutating } from '../../lib/methods.mjs';
import { TOOL_METHODS } from '../../mcp/tool-methods.mjs';
import { createBrowserTools } from '../../mcp/tools.mjs';
import { COMMAND_SPECS } from '../../cli/lib/command-specs.mjs';
import { buildCommandPlan, PLAN_SUBCOMMANDS } from '../../cli/lib/command-plans.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), 'utf8');

// ---------------------------------------------------------------------------
// 1. schema / method-catalog
// ---------------------------------------------------------------------------

test('schema：record.await 声明 timeoutMs + recording，且校验生效', () => {
  const schema = METHOD_SCHEMAS['record.await'];
  assert.ok(schema, 'lib/schemas.mjs 缺少 record.await');
  assert.equal(schema.type, 'object');
  assert.deepEqual(schema.properties.timeoutMs, { type: 'integer', minimum: 1 });
  assert.deepEqual(schema.properties.recording, { type: 'string' });
  // 信封字段（由目录派生）
  assert.ok(schema.properties.session);
  assert.ok(schema.properties.tabId);
  assert.deepEqual(validateMethodParams('record.await', { timeoutMs: 5000, recording: 'rec-1' }), []);
  assert.deepEqual(validateMethodParams('record.await', {}), []);
  assert.ok(validateMethodParams('record.await', { timeoutMs: 0 }).length > 0, 'timeoutMs 必须 >= 1');
  assert.ok(validateMethodParams('record.await', { timeoutMs: 'soon' }).length > 0, 'timeoutMs 必须是整数');
  assert.ok(validateMethodParams('record.await', { recording: 12 }).length > 0, 'recording 必须是字符串');
});

test('method-catalog：record.await = session/control_plane，只读、非变异、可证明性完整', () => {
  const row = CATALOG_BY_METHOD['record.await'];
  assert.ok(row, 'lib/method-catalog.mjs 缺少 record.await');
  assert.equal(row.owner, 'session');
  assert.equal(row.effect, 'control_plane');
  // 与 record.status 同分区/归属：只读控制面方法，不需要收敛、不可能是 UNKNOWN。
  assert.equal(isMutating('record.await'), false);
  assert.deepEqual({ ...METHOD_STATE['record.await'].reconcile }, { strategy: 'none', method: null });
  assert.equal(METHOD_STATE['record.await'].partial, false);
  assert.equal(METHOD_STATE['record.await'].unknown, false);
  const proof = METHOD_PROOF['record.await'];
  assert.equal(proof.rule, 'record-read');
  assert.equal(proof.effectState, 'none');
  assert.equal(proof.idempotent, true);
  assert.deepEqual([...proof.pre], ['daemon.local']);
  assert.deepEqual([...proof.post], ['read.available']);
  assert.deepEqual(validateMethodProofs(), []);
  // 等待类方法不能排进会话队列（否则同一会话的 record.stop 会被堵住）。
  assert.ok(SESSION_QUEUE_BYPASS_METHODS.includes('record.await'));
  // 方法总数只允许从改动前的计数增加到 166（本任务不删除任何方法）。
  assert.equal(METHOD_COUNT, 166);
});

// ---------------------------------------------------------------------------
// 2. 扩展 handler：dispatch 注册 + awaitRecording 语义
// ---------------------------------------------------------------------------

test('dispatch：record.await 已注册 handler，且不进入同 tab 串行链', () => {
  const source = read('extension/src/dispatch.js');
  assert.match(source, /'record\.await': \(params\) => awaitRecording\(/, 'dispatch 未注册 record.await');
  assert.match(source, /import \{[^}]*awaitRecording[^}]*\} from '\.\/ops\.js'/, 'dispatch 未从 ops.js 引入 awaitRecording');
  const unserialized = /const UNSERIALIZED_METHODS = new Set\(\[([\s\S]*?)\]\);/.exec(source);
  assert.ok(unserialized, '找不到 UNSERIALIZED_METHODS');
  assert.ok(unserialized[1].includes("'record.await'"), 'record.await 必须走非串行路径（否则等待期间无法 record.stop）');
});

/** 最小 chrome stub：够 ops.startRecording/stopRecording/awaitRecording 跑真实代码路径。 */
function installChromeStub() {
  const storage = Object.create(null);
  const listener = () => ({ addListener() {}, removeListener() {} });
  globalThis.chrome = {
    runtime: {
      getURL: (value) => 'chrome-extension://stub/' + value,
      sendMessage: async () => ({ ok: true }),
      lastError: null,
      onMessage: listener(),
      onConnect: listener(),
    },
    storage: {
      local: {
        get: async (key) => (typeof key === 'string' ? { [key]: storage[key] } : { ...storage }),
        set: async (patch) => { Object.assign(storage, patch); },
        remove: async (key) => { delete storage[key]; },
      },
      session: { get: async () => ({}), set: async () => {} },
    },
    tabs: {
      get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/', title: 'stub' }),
      query: async () => [{ id: 1, windowId: 1 }],
      sendMessage: async () => ({ ok: true }),
      captureVisibleTab: async () => 'data:image/png;base64,',
      onRemoved: listener(),
      onUpdated: listener(),
      onActivated: listener(),
    },
    scripting: { executeScript: async () => [] },
    webNavigation: { getAllFrames: async () => [{ frameId: 0 }], onCommitted: listener() },
    offscreen: { hasDocument: async () => false, createDocument: async () => {} },
    windows: { get: async () => ({ id: 1 }), update: async () => ({}) },
  };
  return storage;
}

let opsModule = null;
async function loadOps() {
  if (opsModule) return opsModule;
  installChromeStub();
  opsModule = await import('../../extension/src/ops.js');
  return opsModule;
}

test('awaitRecording：没有活跃录制时立即返回 active:false / waitedMs:0', async () => {
  const { awaitRecording } = await loadOps();
  const startedAt = Date.now();
  const result = await awaitRecording({ tabId: 99901 });
  assert.deepEqual(result, { ok: true, active: false, waitedMs: 0 });
  assert.ok(Date.now() - startedAt < 1000, '无活跃录制不应等待');
});

test('awaitRecording：指定未知 recording 立即 found:false（不假装等到了）', async () => {
  const { awaitRecording } = await loadOps();
  const result = await awaitRecording({ tabId: 99902, recording: 'rec-does-not-exist', timeoutMs: 5000 });
  assert.equal(result.ok, true);
  assert.equal(result.active, false);
  assert.equal(result.found, false);
  assert.equal(result.recording.id, 'rec-does-not-exist');
  assert.ok(result.waitedMs < 1000, '未知 id 不应干等到 timeout');
});

test('awaitRecording：录制仍在进行 → 超时返回 timedOut:true / active:true（不抛错）', async () => {
  const { startRecording, awaitRecording } = await loadOps();
  const tabId = 99903;
  const started = await startRecording({ tabId });
  assert.equal(started.ok, true);
  assert.ok(started.id, 'record.start 必须返回稳定录制 id（record.await 按 id 等待）');
  const result = await awaitRecording({ tabId, recording: started.id, timeoutMs: 200 });
  assert.equal(result.ok, true);
  assert.equal(result.timedOut, true);
  assert.equal(result.active, true);
  assert.ok(result.waitedMs >= 150 && result.waitedMs < 2000, 'waitedMs=' + result.waitedMs);
  assert.equal(result.recording.id, started.id);
});

test('awaitRecording：录制结束后返回并确认落盘（省略 recording 时等当前 tab）', async () => {
  const { startRecording, stopRecording, awaitRecording } = await loadOps();
  const tabId = 99904;
  const started = await startRecording({ tabId });
  assert.equal(started.ok, true);
  const stopping = new Promise((resolve) => setTimeout(resolve, 60)).then(() => stopRecording({ tabId }));
  const result = await awaitRecording({ tabId, timeoutMs: 5000 });
  await stopping;
  assert.equal(result.ok, true);
  assert.equal(result.active, false);
  assert.equal(result.persisted, true, '录制结束后应在历史库确认落盘');
  assert.equal(result.recording.id, started.id, 'stop 必须沿用 start 生成的录制 id');
  assert.equal(result.recording.tabId, tabId);
});

test('awaitRecording：指定 recording 时等该条录制结束并返回摘要', async () => {
  const { startRecording, stopRecording, awaitRecording } = await loadOps();
  const tabId = 99905;
  const started = await startRecording({ tabId });
  const stopping = new Promise((resolve) => setTimeout(resolve, 60)).then(() => stopRecording({ tabId }));
  const result = await awaitRecording({ tabId, recording: started.id, timeoutMs: 5000 });
  await stopping;
  assert.equal(result.ok, true);
  assert.equal(result.active, false);
  assert.equal(result.found, true);
  assert.equal(result.recording.id, started.id);
  assert.equal(result.recording.tabId, tabId);
  assert.equal(typeof result.recording.events, 'number');
});

// ---------------------------------------------------------------------------
// 3. MCP：browser_record_await 直接转发 record.await
// ---------------------------------------------------------------------------

test('MCP 映射：browser_record_await → record.await（不再是 record.status 轮询）', () => {
  assert.deepEqual(TOOL_METHODS.browser_record_await, ['record.await']);
  assert.equal(TOOL_METHODS.browser_record_await.includes('record.status'), false);
});

test('MCP 工具：timeout_ms 转成协议 timeoutMs 直接 rpc，并保留 waited_ms/timed_out 字段', async () => {
  const calls = [];
  const tools = createBrowserTools({
    rpc: async (method, params, timeoutMs) => {
      calls.push({ method, params, timeoutMs });
      return { ok: true, active: false, timedOut: true, waitedMs: 1234 };
    },
    ensureSession: async () => 's-a8',
    withSession: (sessionId, params) => ({ ...params, session: sessionId }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: '',
    state: {},
  });
  const tool = tools.find((item) => item.name === 'browser_record_await');
  assert.ok(tool, '缺少 browser_record_await');
  assert.deepEqual(Object.keys(tool.inputSchema.properties).sort(), ['session', 'timeout_ms']);
  const result = await tool.run({ timeout_ms: 4321 });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].method, 'record.await');
  assert.equal(calls[0].params.timeoutMs, 4321);
  assert.equal(calls[0].params.session, 's-a8');
  // 历史客户端依赖的输出字段保持不变（新增协议字段原样带出）。
  assert.equal(result.waited_ms, 1234);
  assert.equal(result.timed_out, true);
  assert.equal(result.waitedMs, 1234);
  assert.equal(result.timedOut, true);
});

// ---------------------------------------------------------------------------
// 4. CLI：record await 子命令
// ---------------------------------------------------------------------------

test('CLI：record await 已在 specs/order 与 dry-run 计划里', () => {
  const spec = COMMAND_SPECS.record;
  assert.ok(spec.subs.await, 'COMMAND_SPECS.record 缺少 await');
  assert.ok(spec.order.includes('await'));
  assert.equal(spec.subs.await.dryRun, true);
  assert.match(spec.subs.await.usage, /^bridge record await/);
  assert.ok(spec.subs.await.flags.recording, '缺少 --recording');
  assert.ok(PLAN_SUBCOMMANDS.record.includes('await'));

  const plan = buildCommandPlan('record', 'await', {
    flags: { recording: 'rec-7', timeout: '10s' },
    pos: ['record', 'await'],
    session: { session: 'a1b2' },
  });
  assert.equal(plan.subcommand, 'await');
  assert.equal(plan.risk, 'read_only');
  assert.deepEqual(plan.steps.map((step) => step.method), ['record.await']);
  assert.equal(plan.steps[0].params.recording, 'rec-7');
  assert.equal(plan.steps[0].params.timeoutMs, 10000);
  assert.equal(plan.steps[0].params.session, 'a1b2');
  assert.ok(plan.notes.some((note) => note.includes('timed_out')));
});

test('CLI 实现：record.mjs 有 await 分支并转发 recording/timeoutMs', () => {
  const source = read('cli/commands/record.mjs');
  assert.match(source, /if \(sub === 'await'\)/);
  assert.match(source, /callRpc\('record\.await'/);
  assert.match(source, /flags\.recording/);
});
