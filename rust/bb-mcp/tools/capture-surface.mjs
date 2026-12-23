#!/usr/bin/env node
// rust/bb-mcp/tools/capture-surface.mjs
//
// Regenerates the embedded MCP surface assets and the recorded oracle fixture
// from the JavaScript MCP server (mcp/server.mjs, Node built-ins only).
//
// Outputs (tracked):
//   rust/bb-mcp/assets/initialize.json      initialize result (snapshot dir replaced by a placeholder)
//   rust/bb-mcp/assets/prompts.json         prompts/list rows + version/completion snapshots
//   rust/bb-mcp/assets/protocol-summary.txt bridge://protocol/summary content
//   rust/bb-mcp/tests/fixtures/oracle-surface.json  recorded responses for resources/prompts/completion
//
// Isolation: a fresh BB_HOME under <repo>/.tmp is created and removed afterwards;
// no user profile directory and no live daemon/port is used.
//
// Usage: node rust/bb-mcp/tools/capture-surface.mjs
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..', '..');
const SERVER = path.join(ROOT, 'mcp', 'server.mjs');
const ASSETS = path.join(HERE, '..', 'assets');
const FIXTURES = path.join(HERE, '..', 'tests', 'fixtures');

function freePort() {
  return 0;
}

function startServer(home) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) if (!/^BB_/i.test(key)) env[key] = value;
  env.BB_HOME = home;
  env.BB_PORT = String(freePort() || 1);
  env.BB_AUTO_START = '0';
  env.BB_NO_PROBE = '1';
  env.DSH_HOME = path.join(home, 'dsh-home');
  const child = spawn(process.execPath, [SERVER], {
    cwd: ROOT,
    env,
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  let stderr = '';
  child.stderr.on('data', (chunk) => { stderr += chunk; });
  let nextId = 1;
  const waiters = new Map();
  const notifications = [];
  const rl = readline.createInterface({ input: child.stdout });
  rl.on('line', (line) => {
    const text = line.trim();
    if (!text) return;
    let message;
    try { message = JSON.parse(text); } catch { return; }
    if (message.id !== undefined && waiters.has(message.id)) {
      const waiter = waiters.get(message.id);
      waiters.delete(message.id);
      waiter.resolve(message);
    } else if (message.method !== undefined) {
      notifications.push(message);
    }
  });
  const send = (message) => child.stdin.write(JSON.stringify(message) + '\n');
  const request = (method, params, id = nextId++) => new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`timeout waiting for ${method}`)), 20000);
    waiters.set(id, {
      resolve: (message) => { clearTimeout(timer); resolve(message); },
    });
    send({ jsonrpc: '2.0', id, method, ...(params !== undefined ? { params } : {}) });
  });
  const notify = (method, params) => send({ jsonrpc: '2.0', method, ...(params !== undefined ? { params } : {}) });
  const close = async () => {
    try { child.stdin.end(); } catch { /* ignore */ }
    await new Promise((resolve) => setTimeout(resolve, 250));
    try {
      if (process.platform === 'win32') spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
      else child.kill('SIGKILL');
    } catch { /* ignore */ }
    return stderr;
  };
  return { request, notify, close, notifications, homes: home };
}

const INIT_PARAMS = { protocolVersion: '2024-11-05', capabilities: {}, clientInfo: { name: 'capture-surface', version: '0.0.0' } };

// Fixed prompt render cases (arguments are chosen to exercise required, optional and enum branches).
const PROMPT_CASES = [
  { name: 'browser_task_brief', arguments: { task: '登录并查看订单', url: 'https://example.test/', constraints: '只读' } },
  { name: 'browser_task_brief', arguments: { task: '检查页面' } },
  { name: 'debug_investigation', arguments: { symptom: '点击后无响应', target: '#submit' } },
  { name: 'cooperation_handoff', arguments: { reason: '需要人工完成验证码', session: 's1' } },
  { name: 'recipe_from_session', arguments: { goal: '登录后导出订单', session: 's1' } },
  { name: 'page_action_plan', arguments: { goal: '打开订单详情', constraints: '不要提交表单' } },
  { name: 'har_analysis', arguments: { source: 'latest', focus: 'errors' } },
  { name: 'har_analysis', arguments: { source: 'run-1.har' } },
  { name: 'network_diagnosis', arguments: { symptom: 'WebSocket 断开', url: 'https://example.test/ws', layer: 'websocket' } },
  { name: 'longshot_recovery', arguments: { failure: 'gap', url: 'https://example.test/long' } },
  { name: 'longshot_recovery', arguments: { failure: 'crash' } },
  { name: 'video_verify', arguments: { recording: 'rec-1', checks: 'sidx' } },
  { name: 'video_verify', arguments: { recording: 'rec-1' } },
];

async function main() {
  fs.mkdirSync(ASSETS, { recursive: true });
  fs.mkdirSync(FIXTURES, { recursive: true });
  const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'mcp-capture-'));
  const server = startServer(home);
  const cases = [];
  const recorded = [];
  let initialize;
  let promptsAsset;

  const call = async (label, method, params, mutate) => {
    const response = await server.request(method, params);
    let recordParams = params;
    if (mutate) recordParams = mutate(response, params);
    recorded.push({ label, method, params: recordParams, response });
    return response;
  };

  try {
    const initResponse = await server.request('initialize', INIT_PARAMS);
    if (!initResponse || !initResponse.result) throw new Error('initialize failed: ' + JSON.stringify(initResponse));
    initialize = initResponse.result;
    server.notify('notifications/initialized');
    recorded.push({ label: 'initialize', method: 'initialize', params: INIT_PARAMS, response: initResponse });

    // --- prompts asset: list rows (with version meta) + capability snapshots ---
    const promptsList = await server.request('prompts/list', {});
    promptsAsset = {
      list: promptsList.result.prompts,
      versioning: initialize.capabilities.experimental['browser-bridge/prompt-versions'],
      completion: initialize.capabilities.experimental['browser-bridge/prompt-completion'],
      completions: initialize.capabilities.experimental['browser-bridge/completions'],
    };
    recorded.push({ label: 'prompts-list', method: 'prompts/list', params: {}, response: promptsList });

    const promptsListPaged = await server.request('prompts/list', { limit: 3 });
    recorded.push({ label: 'prompts-list-limit3', method: 'prompts/list', params: { limit: 3 }, response: promptsListPaged });
    recorded.push({
      label: 'prompts-list-cursor',
      method: 'prompts/list',
      params: { limit: 3, cursor: promptsListPaged.result.nextCursor },
      response: await server.request('prompts/list', { limit: 3, cursor: promptsListPaged.result.nextCursor }),
    });

    // --- resources ---
    recorded.push({ label: 'resources-list', method: 'resources/list', params: {}, response: await server.request('resources/list', {}) });
    const listLimit = await server.request('resources/list', { limit: 2 });
    recorded.push({ label: 'resources-list-limit2', method: 'resources/list', params: { limit: 2 }, response: listLimit });
    recorded.push({
      label: 'resources-list-cursor',
      method: 'resources/list',
      params: { limit: 2, cursor: listLimit.result.nextCursor },
      response: await server.request('resources/list', { limit: 2, cursor: listLimit.result.nextCursor }),
    });
    for (const [label, params] of [
      ['resources-list-kind', { kind: 'skill-main' }],
      ['resources-list-query', { query: 'protocol' }],
      ['resources-list-sort-uri', { sort: 'uri', limit: 3 }],
      ['resources-list-sort-priority', { sort: 'priority', limit: 3 }],
      ['resources-list-mime', { mimeType: 'text/markdown' }],
      ['resources-list-cursor-bad', { cursor: 'garbage' }],
      ['resources-list-limit-bad', { limit: 0 }],
      ['resources-list-sort-bad', { sort: 'nope' }],
    ]) {
      recorded.push({ label, method: 'resources/list', params, response: await server.request('resources/list', params) });
    }
    recorded.push({ label: 'resources-templates', method: 'resources/templates/list', params: {}, response: await server.request('resources/templates/list', {}) });
    const templatesLimit = await server.request('resources/templates/list', { limit: 2 });
    recorded.push({ label: 'resources-templates-limit2', method: 'resources/templates/list', params: { limit: 2 }, response: templatesLimit });
    recorded.push({
      label: 'resources-templates-cursor',
      method: 'resources/templates/list',
      params: { limit: 2, cursor: templatesLimit.result.nextCursor },
      response: await server.request('resources/templates/list', { limit: 2, cursor: templatesLimit.result.nextCursor }),
    });

    const readCases = [
      ['read-skill', 'bridge://skill/SKILL.md'],
      ['read-skill-reference', 'bridge://skill/references/environment.md'],
      ['read-protocol-summary', 'bridge://protocol/summary'],
      ['read-update-state', 'bridge://update/state'],
      ['read-observation-latest-missing', 'bridge://observation/latest'],
      ['read-evidence-latest-missing', 'bridge://debug/evidence/latest'],
      ['read-journal-latest-missing', 'bridge://debug/journal/latest'],
      ['read-unknown', 'bridge://nope'],
      ['read-bad-scheme', 'http://example.com/x'],
      ['read-skill-reference-missing', 'bridge://skill/references/not-a-real.md'],
      ['read-skill-reference-traversal', 'bridge://skill/references/..%2F..%2Fpackage.json'],
      ['read-protocol-page1', 'bridge://protocol/summary?limit=100'],
      ['read-protocol-page2', 'bridge://protocol/summary?limit=100&cursor=100'],
      ['read-protocol-limit-bad', 'bridge://protocol/summary?limit=0'],
      ['read-protocol-query-bad', 'bridge://protocol/summary?nope=1'],
      ['read-protocol-offset-cursor-conflict', 'bridge://protocol/summary?offset=1&cursor=2'],
      ['read-uri-number', 42],
    ];
    for (const [label, uri] of readCases) {
      recorded.push({ label, method: 'resources/read', params: { uri }, response: await server.request('resources/read', { uri }) });
    }

    // --- prompts/get ---
    for (const [index, item] of PROMPT_CASES.entries()) {
      recorded.push({
        label: `prompts-get-${index}`,
        method: 'prompts/get',
        params: item,
        response: await server.request('prompts/get', item),
      });
    }
    for (const [label, params] of [
      ['prompts-get-unknown', { name: 'nope_prompt', arguments: {} }],
      ['prompts-get-missing-arg', { name: 'debug_investigation', arguments: {} }],
      ['prompts-get-bad-enum-required', { name: 'longshot_recovery', arguments: { failure: 'not-a-real-failure' } }],
      ['prompts-get-bad-enum-optional', { name: 'har_analysis', arguments: { source: 'x.har', focus: 'nope' } }],
      ['prompts-get-unknown-arg', { name: 'browser_task_brief', arguments: { task: 'x', extra: 'y' } }],
      ['prompts-get-version-exact', { name: 'har_analysis', arguments: { source: 'latest' }, version: '1.0.0' }],
      ['prompts-get-version-future', { name: 'har_analysis', arguments: { source: 'latest' }, version: '1.0.1' }],
      ['prompts-get-version-major', { name: 'har_analysis', arguments: { source: 'latest' }, version: '9.9.9' }],
      ['prompts-get-version-invalid', { name: 'har_analysis', arguments: { source: 'latest' }, version: 'abc' }],
      ['prompts-get-version-latest', { name: 'har_analysis', arguments: { source: 'latest' }, version: 'latest' }],
      ['prompts-get-version-meta', { name: 'har_analysis', arguments: { source: 'latest' }, _meta: { version: '1.0.0' } }],
      ['prompts-get-arguments-array', { name: 'har_analysis', arguments: ['latest'] }],
    ]) {
      recorded.push({ label, method: 'prompts/get', params, response: await server.request('prompts/get', params) });
    }

    // --- completion/complete ---
    const completionCases = [
      ['completion-prompt-enum-all', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: '' } }],
      ['completion-prompt-enum-prefix', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: 'err' } }],
      ['completion-prompt-enum-case', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: 'ERR' } }],
      ['completion-prompt-enum-substring', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: 'tim' } }],
      ['completion-prompt-enum-none', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'focus', value: 'zzz' } }],
      ['completion-prompt-freeform', { ref: { type: 'ref/prompt', name: 'browser_task_brief' }, argument: { name: 'task', value: 'x' } }],
      ['completion-prompt-session-empty', { ref: { type: 'ref/prompt', name: 'cooperation_handoff' }, argument: { name: 'session', value: '' } }],
      ['completion-prompt-source-latest', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'source', value: 'lat' } }],
      ['completion-resource-skill', { ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' }, argument: { name: 'name', value: '' } }],
      ['completion-resource-skill-prefix', { ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' }, argument: { name: 'name', value: 'env' } }],
      ['completion-resource-skill-paged', { ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' }, argument: { name: 'name', value: '' }, limit: 2 }],
      ['completion-resource-sessions', { ref: { type: 'ref/resource', uri: 'bridge://observation/{session}' }, argument: { name: 'session', value: '' } }],
      ['completion-unknown-prompt', { ref: { type: 'ref/prompt', name: 'nope_prompt' }, argument: { name: 'x', value: '' } }],
      ['completion-unknown-arg', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { name: 'nope', value: '' } }],
      ['completion-wrong-variable', { ref: { type: 'ref/resource', uri: 'bridge://observation/{session}' }, argument: { name: 'wrong', value: '' } }],
      ['completion-unknown-template', { ref: { type: 'ref/resource', uri: 'bridge://nope/{x}' }, argument: { name: 'x', value: '' } }],
      ['completion-bad-ref-type', { ref: { type: 'ref/other', name: 'x' }, argument: { name: 'x', value: '' } }],
      ['completion-missing-ref', { argument: { name: 'x', value: '' } }],
      ['completion-missing-argument', { ref: { type: 'ref/prompt', name: 'har_analysis' } }],
      ['completion-missing-arg-name', { ref: { type: 'ref/prompt', name: 'har_analysis' }, argument: { value: '' } }],
      ['completion-empty-ref-name', { ref: { type: 'ref/prompt', name: '' }, argument: { name: 'x', value: '' } }],
      ['completion-resource-missing-uri', { ref: { type: 'ref/resource' }, argument: { name: 'x', value: '' } }],
    ];
    for (const [label, params] of completionCases) {
      recorded.push({ label, method: 'completion/complete', params, response: await server.request('completion/complete', params) });
    }
    const completionPaged = await server.request('completion/complete', {
      ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' },
      argument: { name: 'name', value: '' },
      limit: 2,
    });
    if (completionPaged.result && completionPaged.result.nextCursor) {
      const params = {
        ref: { type: 'ref/resource', uri: 'bridge://skill/references/{name}' },
        argument: { name: 'name', value: '' },
        limit: 2,
        cursor: completionPaged.result.nextCursor,
      };
      recorded.push({ label: 'completion-resource-skill-paged-cursor', method: 'completion/complete', params, response: await server.request('completion/complete', params) });
    }

    // --- resources/subscribe & unsubscribe ---
    const subscribeCases = [
      ['subscribe-no-uri', {}],
      ['subscribe-unknown', { uri: 'bridge://nope' }],
      ['subscribe-bad-query', { uri: 'bridge://protocol/summary?limit=0' }],
      ['subscribe-protocol', { uri: 'bridge://protocol/summary' }],
      ['subscribe-protocol-again', { uri: 'bridge://protocol/summary' }],
      ['unsubscribe-protocol', { uri: 'bridge://protocol/summary' }],
      ['unsubscribe-unknown', { uri: 'bridge://observation/never-subscribed' }],
      ['subscribe-session', { uri: 'bridge://observation/s-fake' }],
      ['subscribe-latest', { uri: 'bridge://observation/latest' }],
      ['subscribe-with-query', { uri: 'bridge://protocol/summary?limit=10' }],
    ];
    for (const [label, params] of subscribeCases) {
      recorded.push({ label, method: label.startsWith('unsubscribe') ? 'resources/unsubscribe' : 'resources/subscribe', params, response: await server.request(label.startsWith('unsubscribe') ? 'resources/unsubscribe' : 'resources/subscribe', params) });
    }
    // list after subscriptions to capture active/counters
    recorded.push({ label: 'resources-list-with-subs', method: 'resources/list', params: {}, response: await server.request('resources/list', {}) });
    recorded.push({ label: 'resources-read-unknown-uri-type', method: 'resources/read', params: { uri: null }, response: await server.request('resources/read', { uri: null }) });

    // --- write assets ---
    const cleanInitialize = JSON.parse(JSON.stringify(initialize));
    const snapshots = cleanInitialize.capabilities.experimental['browser-bridge/snapshots'];
    snapshots.dir = '__SNAPSHOT_DIR__';
    fs.writeFileSync(path.join(ASSETS, 'initialize.json'), JSON.stringify(cleanInitialize, null, 2) + '\n', 'utf8');
    fs.writeFileSync(path.join(ASSETS, 'prompts.json'), JSON.stringify(promptsAsset, null, 2) + '\n', 'utf8');
    const protocolSummary = recorded.find((item) => item.label === 'read-protocol-summary');
    fs.writeFileSync(path.join(ASSETS, 'protocol-summary.txt'), protocolSummary.response.result.contents[0].text, 'utf8');

    // Replace machine-specific home paths with a stable placeholder so the fixture is
    // portable across machines/checkouts; the Rust test normalizes its own BB_HOME the same way.
    const sanitize = (value) => {
      if (typeof value === 'string') {
        let out = value;
        for (const variant of [home, home.replace(/\\/g, '/'), home.replace(/\\/g, '\\\\')]) {
          if (variant) out = out.split(variant).join('<BB_HOME>');
        }
        return out;
      }
      if (Array.isArray(value)) return value.map(sanitize);
      if (value && typeof value === 'object') {
        const out = {};
        for (const [key, item] of Object.entries(value)) out[key] = sanitize(item);
        return out;
      }
      return value;
    };
    const fixture = {
      schema: 'bridge.mcp-surface-oracle/1',
      source: 'mcp/server.mjs (JavaScript MCP server)',
      capturedAt: new Date().toISOString(),
      initialize: sanitize(initResponse.result),
      cases: recorded.map((item) => ({ ...item, response: sanitize(item.response) })),
    };
    fs.writeFileSync(path.join(FIXTURES, 'oracle-surface.json'), JSON.stringify(fixture, null, 2) + '\n', 'utf8');
    console.log(`capture-surface: initialize instructions=${initialize.instructions.length} chars, prompts=${promptsAsset.list.length}, cases=${recorded.length}`);
  } finally {
    const stderr = await server.close();
    if (stderr.trim()) console.error('server stderr:', stderr.trim().slice(0, 400));
    try { fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 }); } catch { /* ignore */ }
  }
}

main().catch((error) => {
  console.error('capture-surface failed:', error && error.stack ? error.stack : error);
  process.exitCode = 1;
});
