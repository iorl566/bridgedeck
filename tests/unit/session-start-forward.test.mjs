// tests/unit/session-start-forward.test.mjs —— R13 session 窗口启动偏好（A2/A3）：
// `session start --minimized` 与 `open --reuse-window` 的 newTab 不能是死参数。
//
// 锁定三段链路：
//   1) 契约：lib/schemas.mjs 的 SESSION_START_EXTRAS 声明 minimized/newTab（session.start 与
//      session.start_tracked 共用），布尔类型校验生效；
//   2) 转发：daemon/session-start.js 只在 true 时把 minimized/newTab 放进 window.newAgent 命令参数，
//      缺省/false 时不下发（不给扩展塞语义不明的字段），其它参数（focus/noFocus/incognito/width/height）不变；
//   3) 消费：扩展 window.newAgent 读取这两个字段（minimized 真落到 windows.create state:'minimized'；
//      newTab 在新建窗口场景无额外动作，显式读取并指向 window.ensureAgent 的复用语义）；
//   4) CLI：`session start --minimized` 不能被参数解析器当成未知选项（BOOL_FLAGS 注册 + dry-run 参数）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync } from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { METHOD_SCHEMAS, validateMethodParams } from '../../lib/schemas.mjs';
import { createSessionStart } from '../../daemon/session-start.js';

const ROOT = new URL('../../', import.meta.url);
const REPO_DIR = fileURLToPath(ROOT);
const CLI_PATH = fileURLToPath(new URL('cli/bridge.mjs', ROOT));
const DAEMON_SOURCE = readFileSync(new URL('daemon/session-start.js', ROOT), 'utf8');
const EXT_TABS_SOURCE = readFileSync(new URL('extension/src/tabs.js', ROOT), 'utf8');
const EXT_DISPATCH_SOURCE = readFileSync(new URL('extension/src/dispatch.js', ROOT), 'utf8');

class TestBridgeError extends Error {
  constructor(code, message, data) {
    super(message);
    this.code = code;
    if (data !== undefined) this.data = data;
  }
}

/** 取出 tabs.js 里 newAgentWindow 的函数体（到下一个顶层 export 为止）。 */
function newAgentWindowBody() {
  const start = EXT_TABS_SOURCE.indexOf('export async function newAgentWindow');
  assert.ok(start >= 0, 'extension/src/tabs.js 应存在 newAgentWindow');
  const next = EXT_TABS_SOURCE.indexOf('\nexport ', start + 10);
  assert.ok(next > start, 'newAgentWindow 函数体应可定位');
  return EXT_TABS_SOURCE.slice(start, next);
}

/**
 * 直接 import daemon 的 createSessionStart，用假依赖跑真实 startSession：
 * window.newAgent 走假 sendCommand（记录调用参数），不碰浏览器/网络。
 */
function makeHarness() {
  const calls = [];
  const sessions = new Map();
  const instance = { instanceId: 'inst-1', conn: { closed: false } };
  let sessionSeq = 0;
  const deps = {
    log: () => {},
    isControllerInfo: () => true,
    BridgeError: TestBridgeError,
    normalizeStartToken: (token) => token,
    startJournal: {
      get: () => null,
      begin: () => {},
      ready: () => {},
      fail: () => {},
    },
    sessions,
    instances: new Map([['inst-1', instance]]),
    tabControls: {
      tabOwnerSession: () => null,
      claimTab: () => ({ ok: true }),
      syncTabControl: () => null,
    },
    findInstanceForTab: async () => null,
    crypto: { randomUUID: () => 'uuid-1' },
    tabReservations: { release: () => {} },
    getBorrowConfirm: () => undefined,
    sendCommand: async (_instance, method, params) => {
      calls.push({ method, params });
      if (method === 'window.newAgent') return { tabId: 11, windowId: 22, url: 'about:blank', title: '' };
      return {};
    },
    pickInstance: () => instance,
    newSessionId: () => 'sess-' + (sessionSeq += 1),
    sessionState: { prepare: () => {}, begin: () => {}, activate: () => {}, fail: () => {} },
    createSessionRecord: (args) => ({ ...args }),
    normalizeDomains: () => null,
    saveSessions: () => {},
    tabControl: { attach: () => {}, setMode: () => {} },
    sendInstanceEvent: () => {},
    lease: null,
  };
  const { startSession } = createSessionStart(deps);
  return {
    startSession,
    sessions,
    newAgentCalls: () => calls.filter((call) => call.method === 'window.newAgent'),
  };
}

test('契约：SESSION_START_EXTRAS 声明 minimized/newTab，且两个 session 方法都生效', () => {
  for (const method of ['session.start', 'session.start_tracked']) {
    const properties = METHOD_SCHEMAS[method].properties;
    assert.deepEqual(properties.minimized, { type: 'boolean' }, method + ' 缺 minimized');
    assert.deepEqual(properties.newTab, { type: 'boolean' }, method + ' 缺 newTab');
    // 布尔契约：合法值放行，字符串拒绝（否则 CLI 传 "true" 会静默变真值）。
    assert.deepEqual(validateMethodParams(method, { minimized: true, newTab: true }), []);
    assert.deepEqual(validateMethodParams(method, { minimized: false, newTab: false }), []);
    assert.ok(validateMethodParams(method, { minimized: 'true' }).length > 0, method + ' 应拒绝字符串 minimized');
    assert.ok(validateMethodParams(method, { newTab: 'yes' }).length > 0, method + ' 应拒绝字符串 newTab');
  }
});

test('转发：session.start 传 minimized/newTab=true 时，window.newAgent 收到两者', async () => {
  const harness = makeHarness();
  await harness.startSession({ minimized: true, newTab: true, focus: false }, 1000);
  const calls = harness.newAgentCalls();
  assert.equal(calls.length, 1, '新窗口启动应只下发一次 window.newAgent');
  assert.equal(calls[0].params.minimized, true);
  assert.equal(calls[0].params.newTab, true);
  // 其它参数维持既有语义（不因新增字段改变）。
  assert.equal(calls[0].params.focus, false);
  assert.equal(calls[0].params.noFocus, false);
  assert.equal(calls[0].params.incognito, false);
});

test('转发：未传或 false 时不给 window.newAgent 塞 minimized/newTab', async () => {
  const bare = makeHarness();
  await bare.startSession({}, 1000);
  const bareParams = bare.newAgentCalls()[0].params;
  assert.equal(Object.hasOwn(bareParams, 'minimized'), false, '缺省不应下发 minimized');
  assert.equal(Object.hasOwn(bareParams, 'newTab'), false, '缺省不应下发 newTab');

  const explicitFalse = makeHarness();
  await explicitFalse.startSession({ minimized: false, newTab: false }, 1000);
  const falseParams = explicitFalse.newAgentCalls()[0].params;
  assert.equal(Object.hasOwn(falseParams, 'minimized'), false, 'false 不应下发 minimized');
  assert.equal(Object.hasOwn(falseParams, 'newTab'), false, 'false 不应下发 newTab');
});

test('转发：新增字段不影响既有的 width/height/incognito 透传', async () => {
  const harness = makeHarness();
  await harness.startSession({ width: 1280, height: 800, incognito: true, minimized: true }, 1000);
  const params = harness.newAgentCalls()[0].params;
  assert.equal(params.width, 1280);
  assert.equal(params.height, 800);
  assert.equal(params.incognito, true);
  assert.equal(params.minimized, true);
  assert.equal(Object.hasOwn(params, 'newTab'), false);
});

test('源码守护：daemon 的 window.newAgent 调用确实转发 minimized/newTab（不是只声明）', () => {
  assert.match(
    DAEMON_SOURCE,
    /'window\.newAgent'[\s\S]{0,600}?params\.minimized === true/,
    'daemon/session-start.js 应在 window.newAgent 参数里消费 params.minimized',
  );
  assert.match(
    DAEMON_SOURCE,
    /'window\.newAgent'[\s\S]{0,600}?params\.newTab === true/,
    'daemon/session-start.js 应在 window.newAgent 参数里消费 params.newTab',
  );
});

test('源码守护（只读）：扩展 window.newAgent 消费 minimized/newTab 且路由指向它', () => {
  // dispatch 把 window.newAgent 路由到 newAgentWindow；改路由会让上面的转发失效。
  assert.match(EXT_DISPATCH_SOURCE, /'window\.newAgent':\s*newAgentWindow/, 'window.newAgent 应路由到 newAgentWindow');
  const body = newAgentWindowBody();
  // minimized 必须是真行为：新窗口 state:'minimized' 且不抢焦点。
  assert.match(body, /params\.minimized === true/, 'newAgentWindow 应读取 params.minimized');
  assert.match(body, /state: 'minimized'/, 'newAgentWindow 应把 minimized 落到 windows.create 的 state');
  // newTab：newAgentWindow 每次都新建窗口（自带 about:blank），复用窗口新开 tab 在 window.ensureAgent；
  // 这里必须显式读取并说明，避免 daemon 下发的参数成为死参数。
  assert.match(body, /params\.newTab === true/, 'newAgentWindow 应读取 params.newTab');
  assert.match(body, /window\.ensureAgent/, 'newAgentWindow 应说明 newTab 的复用语义由 window.ensureAgent 实现');
});

test('CLI 端到端：session start --minimized 可解析并进入 session.start 参数（dry-run）', () => {
  const home = mkdtempSync(path.join(os.tmpdir(), 'bb-sessionwin-'));
  const result = spawnSync(process.execPath, [CLI_PATH, 'session', 'start', '--minimized', '--dry-run', '--json'], {
    cwd: REPO_DIR,
    encoding: 'utf8',
    timeout: 60000,
    env: { ...process.env, BB_HOME: home, BB_NO_PROBE: '1', BB_AUTO_START: '0', BB_SESSION_SCOPE: '', BB_SESSION: '' },
  });
  assert.equal(result.status, 0, 'session start --minimized 不应被参数解析器拒绝：' + result.stdout + result.stderr);
  const lines = String(result.stdout || '').trim().split('\n').filter(Boolean);
  const body = JSON.parse(lines[lines.length - 1]);
  assert.equal(body.ok, true);
  const start = (body.result.steps || []).find((step) => step.method === 'session.start');
  assert.ok(start, 'dry-run 应包含 session.start 步骤');
  assert.equal(start.params.minimized, true, '--minimized 应转成 session.start 的 params.minimized');
});

test('CLI：open --reuse-window 把 newTab=true 设进 session.start 参数（A3）', async () => {
  const { createSchemaLedgerCommands } = await import('../../cli/commands/schema-ledger.mjs');
  const { ArgError } = await import('../../cli/lib/args.mjs');
  const calls = [];
  const build = () => createSchemaLedgerCommands({
    loadSchemaInfo: async () => ({ describeMethod: () => null, listMethods: () => [], schemaFlags: () => ({}) }),
    BridgeError: TestBridgeError,
    isJson: () => false,
    emitJson: () => {},
    print: () => {},
    callRpc: async (method, params) => {
      calls.push({ method, params });
      return method === 'session.start' ? { ok: true, result: { sessionId: 's1', tabId: 2, windowId: 3 } } : { ok: true, result: {} };
    },
    timeoutOf: () => 5000,
    outputFailure: () => 1,
    outputJsonBody: () => 0,
    ArgError,
    isControllerInfo: () => true,
    spec: {},
  });
  await build().cmdOpenAlias({ 'reuse-window': true }, ['open', 'https://example.com/']);
  const start = calls.find((call) => call.method === 'session.start');
  assert.ok(start, 'open 应发出 session.start');
  assert.equal(start.params.newTab, true, '--reuse-window 应设 session.start 的 params.newTab');

  const plainCalls = [];
  const plain = createSchemaLedgerCommands({
    loadSchemaInfo: async () => ({ describeMethod: () => null, listMethods: () => [], schemaFlags: () => ({}) }),
    BridgeError: TestBridgeError,
    isJson: () => false,
    emitJson: () => {},
    print: () => {},
    callRpc: async (method, params) => {
      plainCalls.push({ method, params });
      return method === 'session.start' ? { ok: true, result: { sessionId: 's2', tabId: 2, windowId: 3 } } : { ok: true, result: {} };
    },
    timeoutOf: () => 5000,
    outputFailure: () => 1,
    outputJsonBody: () => 0,
    ArgError,
    isControllerInfo: () => true,
    spec: {},
  });
  await plain.cmdOpenAlias({}, ['open', 'https://example.com/']);
  const plainStart = plainCalls.find((call) => call.method === 'session.start');
  assert.ok(plainStart, 'open 应发出 session.start');
  assert.equal(Object.hasOwn(plainStart.params, 'newTab'), false, '未给 --reuse-window 时不应设 newTab');
});
