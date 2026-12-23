// Differential CLI harness for the ported `debug` command group.
//
// Runs the JavaScript CLI (`cli/bridge.mjs`) and the Rust CLI (`bridge.exe` /
// `bb-cli.exe`) against the same isolated working directory and an in-process
// stub daemon, then compares exit codes, stdout, stderr and every produced file
// after masking dynamic timestamps/ids.
//
// Usage:
//   node rust/tools/gen-debug-cases.mjs                 # record Node expectations
//   node rust/tools/gen-debug-cases.mjs --check         # Node vs Rust
//   node rust/tools/gen-debug-cases.mjs --check --rust-bin <path>
//   node rust/tools/gen-debug-cases.mjs --only <substr>
//
// The corpus/expectations live under `.tmp/debug-cases/` (local evidence, not
// tracked). Multi-source HAR merge, waterfall attribution and the HAR
// round-trip self-check are intentionally not exercised: the debug slice's
// `har-import` only writes the core archive fields (see the audit note).
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..', '..');
const node = process.execPath;
const nodeCli = path.join(repoRoot, 'cli', 'bridge.mjs');
const casesRoot = path.join(repoRoot, '.tmp', 'debug-cases');
const workRoot = path.join(casesRoot, 'work');
const expectedRoot = path.join(casesRoot, 'expected');
const diffRoot = path.join(casesRoot, 'diffs');

const args = process.argv.slice(2);
const CHECK = args.includes('--check');
const ONLY = (() => {
  const index = args.indexOf('--only');
  return index >= 0 && args[index + 1] ? args[index + 1] : '';
})();
const RUST_BIN = (() => {
  const index = args.indexOf('--rust-bin');
  if (index >= 0 && args[index + 1]) return path.resolve(args[index + 1]);
  for (const candidate of [
    path.join(repoRoot, 'rust', 'app', 'target', 'release', 'bridge.exe'),
    path.join(repoRoot, 'rust', 'target', 'release', 'bridge.exe'),
    path.join(repoRoot, 'rust', 'target', 'release', 'bb-cli.exe'),
    path.join(repoRoot, 'rust', 'target', 'debug', 'bb-cli.exe'),
  ]) {
    if (fs.existsSync(candidate)) return candidate;
  }
  return '';
})();

// ---------------------------------------------------------------------------
// Fixtures (all object keys are sorted so the Rust RPC layer's serde_json parse
// of stub responses yields the same order the JavaScript CLI sees).
// ---------------------------------------------------------------------------

function sortDeep(value) {
  if (Array.isArray(value)) return value.map(sortDeep);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = sortDeep(value[key]);
    return out;
  }
  return value;
}

const T0 = 1_700_000_000_000;

const requests = [
  {
    commandId: 'cmd-1',
    durationMs: 40,
    error: null,
    id: 1,
    method: 'GET',
    startedAt: T0 + 200,
    status: 200,
    type: 'Fetch',
    url: 'https://example.test/api/cart',
  },
  {
    commandId: 'cmd-2',
    durationMs: 700,
    error: null,
    id: 2,
    method: 'POST',
    startedAt: T0 + 300,
    status: 500,
    type: 'Fetch',
    url: 'https://example.test/api/order',
  },
  {
    durationMs: 0,
    error: 'net::ERR_ABORTED',
    id: 3,
    method: 'GET',
    startedAt: T0 + 400,
    status: null,
    type: 'XHR',
    url: 'https://example.test/api/cart',
  },
];

const consoleEntries = [
  { at: T0 + 500, level: 'error', text: 'boom' },
  { at: T0 + 600, level: 'log', text: 'hello' },
];

const gaps = [
  { category: 'not-subscribed', kind: 'trace-subscription', phase: 'trace', reason: 'tracing-not-started' },
  { category: 'incomplete', count: 1, kind: 'request-pending', phase: 'network', reason: 'pending' },
];

const coverage = {
  complete: false,
  counts: {
    console: { observed: 2, total: 2 },
    frames: { errors: 0, observed: 1, subscribed: true },
    journal: { byType: { start: 1 }, evicted: 0, observed: 1 },
    requests: { bytes: 512, failed: 1, finished: 2, httpErrors: 1, observed: 3, pending: 1, total: 4 },
    screenshots: { observed: 0, subscribed: false },
    session: { active: true, bodies: false, durationMs: 1000, endedAt: null, startedAt: 1 },
    trace: { observed: 0, subscribed: false },
    websockets: { observed: 0, total: 0 },
  },
  observedPhases: ['session', 'network', 'console', 'journal'],
  phases: {
    console: { count: 2, observed: true, ratio: 1, subscribed: true },
    journal: { count: 1, observed: true, ratio: 1, subscribed: true },
    network: { count: 3, observed: true, ratio: 0.75, subscribed: true },
    session: { count: 1, observed: true, ratio: 1, subscribed: true },
    trace: { count: 0, observed: false, ratio: null, subscribed: false },
  },
  score: { console: 1, journal: 1, overall: 0.82, phase: 0.9, request: 0.5 },
  subscribedPhases: ['session', 'network', 'console', 'journal'],
  version: 1,
};

const correlation = {
  byMethod: { GET: 2, POST: 1 },
  byStatus: { '200': 2, '500': 1 },
  journalEvents: 1,
  linked: 2,
  linkedScreenshots: 0,
  orphanTraceEvents: 0,
  requests: 3,
  screenshots: 0,
  slowest: [{ durationMs: 700, id: 2, method: 'POST', url: 'https://example.test/api/order' }],
  timeAligned: true,
  traceEvents: 0,
  unlinked: 1,
  version: 1,
};

const journal = [{ at: T0 + 100, ok: true, type: 'start' }];

const current = {
  active: true,
  bodies: false,
  complete: false,
  console: consoleEntries,
  context: { title: 'Mock Page', url: 'https://example.test/app' },
  correlation,
  coverage,
  frames: [{ frameId: 0, url: 'https://example.test/app' }],
  gaps,
  journal,
  journalSummary: {
    byType: { start: 1 },
    count: 1,
    evictions: { total: 0 },
    timeRange: { from: T0 + 100, to: T0 + 100 },
    version: 1,
  },
  name: 'mock-debug',
  requests,
  screenshots: [],
  startedAt: T0,
  tabId: 7,
  timeline: [],
  title: 'Mock Page',
  url: 'https://example.test/app',
  websockets: {
    sockets: [
      {
        closed: false,
        error: null,
        frames: [
          { direction: 'send', opcode: 1, payload: 'ping' },
          { direction: 'receive', opcode: 1, payload: 'pong' },
        ],
        id: 1,
        url: 'wss://example.test/ws',
      },
    ],
    total: 1,
  },
};

function detailFor(request) {
  const timing = {
    durationMs: request.durationMs,
    finishedAt: request.startedAt + request.durationMs,
    responseAt: request.startedAt + request.durationMs,
    startedAt: request.startedAt,
  };
  const timings = {
    blockedMs: 0,
    breakdownSumMs: request.durationMs,
    connectMs: -1,
    contentDownloadMs: 0,
    derivedFrom: 'duration',
    dnsMs: -1,
    open: false,
    queueingMs: 0,
    receiveMs: 0,
    reconciled: true,
    sendMs: -1,
    sslMs: -1,
    totalMs: request.durationMs,
    ttfbMs: request.durationMs,
    waitMs: -1,
  };
  const entry = {
    chunkCount: 0,
    chunked: false,
    commandId: request.commandId || null,
    durationMs: request.durationMs,
    error: request.error || null,
    finished: true,
    frame: { frameId: '0', path: '0', url: 'https://example.test/app' },
    frameId: '0',
    fromCache: false,
    id: request.id,
    method: request.method,
    mime: 'application/json',
    protocol: 'h2',
    requestBytes: 0,
    requestId: `req-${request.id}`,
    resourceType: request.type,
    responseBytes: 0,
    startedAt: request.startedAt,
    status: request.status,
    streaming: false,
    timings,
    transferSize: 0,
    type: request.type,
    url: request.url,
  };
  // Header arrays: the JavaScript CLI's human `--part headers|all` calls
  // `.slice(0, 30)` on these fields and throws for the object form the real
  // extension returns; the array form is what HAR accepts, so both CLIs can be
  // compared on it.
  const detail = {
    entry,
    requestHeaders: [
      { name: 'accept', value: 'application/json' },
      { name: 'x-test', value: '1' },
    ],
    responseBase64: false,
    responseHeaders: [{ name: 'content-type', value: 'application/json' }],
    timing,
    timings,
  };
  if (request.id === 1) detail.responseBody = '{"ok":true}';
  if (request.id === 2) {
    detail.requestBody = '{"qty":1}';
    detail.responseBody = '{"error":"boom"}';
  }
  return detail;
}

const details = Object.fromEntries(requests.map((request) => [String(request.id), detailFor(request)]));

const stopResult = {
  complete: false,
  console: 2,
  correlation,
  coverage,
  gaps,
  id: 'dbg-mock-1',
  journalExport: { bytes: 900, events: 5, gaps: 2, requests: 3, verified: false, verifyReason: 'digest-mismatch' },
  record: { journalSummary: { byType: { start: 1, stop: 1 }, count: 5, evictions: { total: 0 } } },
  requests: 3,
};

const operations = [
  { commandId: 'cmd-1', durationMs: 20, id: 'op-1', method: 'click', ok: true, sessionId: 'abcd1234efgh', ts: T0 + 250 },
  { durationMs: 5, id: 'op-2', method: 'evaluate', ok: false, ts: T0 + 500 },
];

const pinned = ['req-1'];
const rules = [{ action: 'block', hits: 0, id: 1, status: 'enabled', urlPattern: '*/api/*' }];

const fetchProbe = (params) => ({
  paused: 2,
  urls: ['https://example.test/api/a', 'https://example.test/api/b'],
  windowMs: Number(params.ms) || 1500,
});

// Stub RPC behaviour. `mode` lets a case make debug.current/history fail so the
// `debug status` history fallback and empty result path are covered.
let stubMode = 'normal';
function stubResult(method, params) {
  if (stubMode === 'history' && method === 'debug.current') {
    return { error: { code: 'E_NOT_FOUND', message: '当前没有调试采集' } };
  }
  if (stubMode === 'none' && (method === 'debug.current' || method === 'debug.history')) {
    return { error: { code: 'E_NOT_FOUND', message: '当前没有调试采集' } };
  }
  switch (method) {
    case 'debug.start':
      return { result: { bodies: params.bodies === true, tabId: 7 } };
    case 'debug.stop':
      return { result: stopResult };
    case 'debug.current':
      return { result: current };
    case 'debug.request': {
      const detail = details[String(params.id)];
      if (!detail) return { error: { code: 'E_NOT_FOUND', message: '找不到请求 id=' + params.id } };
      return { result: detail };
    }
    case 'debug.coverage':
      return {
        result: {
          active: true,
          bufferTruncated: false,
          complete: false,
          console: { errors: 1, total: 2 },
          coverage,
          gaps,
          journal: { byType: { start: 1 }, count: 1, evictions: { total: 0 }, version: 1 },
          journalStats: { bytes: 200, events: 1, evictions: 0, sessions: 1 },
          pinned: 0,
          requests: { httpErrors: 1, total: 3, truncatedUrls: 0 },
          tabId: 7,
        },
      };
    case 'debug.performance':
      return {
        result: {
          metrics: {
            cls: 0.2,
            domContentLoaded: 2500,
            lcp: 3000,
            load: 4000,
            longTasks: { count: 6, maxMs: 300 },
            paints: [{ name: 'first-contentful-paint', startTime: 900 }],
            resources: { count: 200, transferBytes: 3_145_728 },
            ttfb: 1200,
          },
        },
      };
    case 'debug.history':
      return { result: { history: [{ console: 2, id: 'dbg-mock-1', name: 'mock-debug', requests: 3, startedAt: T0 }] } };
    case 'debug.capabilities':
      return { result: { actions: ['pin', 'unpin'], parts: ['all', 'headers'] } };
    case 'debug.pin':
      return { result: { id: params.id, pinned: params.pinned === true } };
    case 'debug.pinned':
      return { result: { pinned } };
    case 'debug.rule_add':
    case 'debug.rule_list':
    case 'debug.rule_enable':
    case 'debug.rule_disable':
      return { result: { rules } };
    case 'debug.rule_remove':
      return { result: { rules: [] } };
    case 'debug.rule_clear':
      return { result: { cleared: 1 } };
    case 'debug.rule_export':
      return { result: { rules } };
    case 'debug.rule_import':
      return { result: { imported: Array.isArray(params.rules) ? params.rules.length : 1 } };
    case 'debug.fetch_probe':
      return { result: fetchProbe(params) };
    case 'operations.list':
      return { result: { entries: operations, operations } };
    case 'operations.get':
      return { result: { entry: operations[0] } };
    case 'network.replay':
      return {
        result: {
          body: '{"ok":true}',
          durationMs: 5,
          replay: { deterministic: true, executed: true, ok: true, token: 'tok-1' },
          status: 200,
        },
      };
    default:
      return { error: { code: 'E_UNKNOWN_METHOD', message: 'unknown method ' + method } };
  }
}

// ---------------------------------------------------------------------------
// Offline fixtures
// ---------------------------------------------------------------------------

const archiveRequests = requests;
function archiveFixture(id, createdAt, expiresAt, subset, complete) {
  return sortDeep({
    coverage: { complete },
    createdAt,
    expiresAt,
    gaps: complete ? [] : [{ count: 1, kind: 'archive-budget', reason: 'max-requests' }],
    id,
    journal: [],
    page: { title: 'Mock Page', url: 'https://example.test/app' },
    performance: null,
    requests: subset,
    session: 's1',
    summary: { bytes: 100 + subset.length, commands: 1, console: 0, journal: 0, requests: subset.length },
    version: 1,
  });
}

const archiveA = archiveFixture('archive-a', '2023-11-14T22:13:20.000Z', '2099-01-01T00:00:00.000Z', archiveRequests, true);
const archiveB = archiveFixture('archive-b', '2023-11-15T22:13:20.000Z', '2099-01-01T00:00:00.000Z', [archiveRequests[0]], true);
const archiveC = archiveFixture('archive-c', '2023-11-16T22:13:20.000Z', '2099-01-01T00:00:00.000Z', [archiveRequests[1]], false);
const archiveExpired = archiveFixture('archive-expired', '2020-01-01T00:00:00.000Z', '2020-02-01T00:00:00.000Z', [archiveRequests[0]], true);

const harInput = sortDeep({
  log: {
    creator: { name: 'BridgeDeck', version: '0.3.1' },
    entries: [
      {
        _resourceType: 'Fetch',
        cache: {},
        request: {
          bodySize: 0,
          headers: [{ name: 'accept', value: 'application/json' }],
          httpVersion: 'HTTP/1.1',
          method: 'GET',
          url: 'https://example.test/api/cart',
        },
        response: {
          _transferSize: 11,
          bodySize: 11,
          content: { mimeType: 'application/json', size: 11, text: '{"ok":true}' },
          headers: [{ name: 'content-type', value: 'application/json' }],
          httpVersion: 'HTTP/1.1',
          redirectURL: '',
          status: 200,
          statusText: '',
        },
        startedDateTime: '2023-11-14T22:13:20.200Z',
        time: 40,
        timings: { blocked: -1, connect: -1, dns: -1, receive: 0, send: 0, ssl: -1, wait: 40 },
      },
      {
        _resourceType: 'Fetch',
        cache: {},
        request: {
          bodySize: 9,
          headers: [{ name: 'content-type', value: 'application/json' }],
          httpVersion: 'HTTP/1.1',
          method: 'POST',
          postData: { mimeType: 'application/json', text: '{"qty":1}' },
          url: 'https://example.test/api/order',
        },
        response: {
          _transferSize: 16,
          bodySize: 16,
          content: { mimeType: 'application/json', size: 16, text: '{"error":"boom"}' },
          headers: [{ name: 'content-type', value: 'application/json' }],
          httpVersion: 'HTTP/1.1',
          redirectURL: '',
          status: 500,
          statusText: '',
        },
        startedDateTime: '2023-11-14T22:13:20.300Z',
        time: 700,
        timings: { blocked: -1, connect: -1, dns: -1, receive: 0, send: 0, ssl: -1, wait: 700 },
      },
    ],
    pages: [
      {
        id: 'page_1',
        pageTimings: {},
        startedDateTime: '2023-11-14T22:13:20.200Z',
        title: 'Mock Page',
      },
    ],
    version: '1.2',
  },
});

const fixtures = {
  'snapshot.json': JSON.stringify(sortDeep(current), null, 2) + '\n',
  'archive-a.json': JSON.stringify(archiveA, null, 2) + '\n',
  'archive-b.json': JSON.stringify(archiveB, null, 2) + '\n',
  'archive-c.json': JSON.stringify(archiveC, null, 2) + '\n',
  'archive-expired.json': JSON.stringify(archiveExpired, null, 2) + '\n',
  'har.json': JSON.stringify(harInput, null, 2) + '\n',
  'rule.json': JSON.stringify({ action: 'block', urlPattern: '*/api/*' }, null, 2) + '\n',
  'rules.json': JSON.stringify({ rules }, null, 2) + '\n',
  'dir/archive-a.json': JSON.stringify(archiveA, null, 2) + '\n',
  'dir/archive-b.json': JSON.stringify(archiveB, null, 2) + '\n',
  'dir/archive-c.json': JSON.stringify(archiveC, null, 2) + '\n',
  'dir/notes.json': JSON.stringify({ hello: 1 }, null, 2) + '\n',
  'dir/readme.txt': 'not a debug archive\n',
  'dir-prune/archive-expired.json': JSON.stringify(archiveExpired, null, 2) + '\n',
  'dir-prune/archive-b.json': JSON.stringify(archiveB, null, 2) + '\n',
  'out/.keep': '',
};

// ---------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------

const cases = [
  {
    name: 'analyze',
    run: [
      ['debug', 'analyze', '--file', 'snapshot.json', '--json'],
      ['debug', 'analyze', '--file', 'snapshot.json'],
      ['debug', 'analyze', '--file', 'snapshot.json', '--min-duration', '100', '--json'],
    ],
  },
  {
    name: 'query',
    run: [
      ['debug', 'query', '--file', 'snapshot.json', '--json'],
      ['debug', 'query', '--file', 'snapshot.json', '--filter', '/api/cart', '--method', 'get', '--status', '200', '--json'],
      ['debug', 'query', '--file', 'snapshot.json', '--filter', '/api/', '--min-duration', '500', '--kind', 'business', '--json'],
      ['debug', 'query', '--file', 'snapshot.json'],
      ['debug', 'query', '--file', 'snapshot.json', '--filter', 'nope', '--json'],
      ['debug', 'query', '--dir', 'dir', '--json'],
      ['debug', 'query', '--dir', 'dir', '--filter', '/api/order', '--json'],
      ['debug', 'query', '--dir', 'dir', '--filter', '/api/'],
    ],
  },
  {
    name: 'evidence',
    run: [
      ['debug', 'evidence', '--file', 'snapshot.json', '--json'],
      ['debug', 'evidence', '--file', 'snapshot.json', '--output', 'out/evidence.json', '--json'],
      ['debug', 'evidence', '--file', 'snapshot.json'],
    ],
  },
  {
    name: 'archives',
    run: [
      ['debug', 'archives', '--dir', 'dir', '--json'],
      ['debug', 'archives', '--dir', 'dir'],
      ['debug', 'archives', '--dir', 'dir', '--prune', '--json'],
    ],
  },
  {
    name: 'archives-max',
    run: [['debug', 'archives', '--dir', 'dir', '--max', '1', '--json']],
  },
  {
    name: 'archives-prune',
    run: [['debug', 'archives', '--dir', 'dir-prune', '--prune', '--json']],
  },
  {
    name: 'status',
    run: [
      ['debug', 'status', '--json'],
      ['debug', 'status'],
    ],
  },
  { name: 'status-history', stubMode: 'history', run: [['debug', 'status', '--json'], ['debug', 'status']] },
  { name: 'status-none', stubMode: 'none', run: [['debug', 'status', '--json'], ['debug', 'status']] },
  {
    name: 'coverage',
    run: [
      ['debug', 'coverage', '--json'],
      ['debug', 'coverage'],
    ],
  },
  {
    name: 'performance',
    run: [
      ['debug', 'performance', '--insight', '--json'],
      ['debug', 'performance', '--insight'],
      ['debug', 'performance', '--json'],
      ['debug', 'performance'],
    ],
  },
  {
    name: 'aggregate',
    run: [
      ['debug', 'aggregate', '--json'],
      ['debug', 'aggregate', '--filter', '/api/', '--slow-ms', '500', '--json'],
      ['debug', 'aggregate', '--filter', '/api/', '--slow-ms', '500'],
      ['debug', 'aggregate', '--filter', 'nope', '--json'],
    ],
  },
  {
    name: 'duplicates',
    run: [
      ['debug', 'duplicates', '--window-ms', '10000', '--json'],
      ['debug', 'duplicates', '--window-ms', '10000'],
      ['debug', 'duplicates', '--window-ms', '10', '--json'],
    ],
  },
  {
    name: 'requests',
    run: [
      ['debug', 'requests', '--json'],
      ['debug', 'requests', '--filter', '/api/', '--json'],
      ['debug', 'requests', '--method', 'GET', '--limit', '1', '--json'],
      ['debug', 'requests', '--limit', '1'],
      ['debug', 'requests', '--kind', 'resource', '--json'],
      ['debug', 'requests', '--state', 'failed', '--json'],
      ['debug', 'requests', '--fields', 'id,method,url', '--json'],
      ['debug', 'requests', '--offset', '2', '--json'],
      ['debug', 'requests', '--filter', 'nope', '--json'],
      ['debug', 'requests', '--filter', 'nope'],
      ['debug', 'requests', '--out', 'out/requests.txt', '--json'],
      ['debug', 'requests', '--out', 'out/requests2.txt'],
    ],
  },
  {
    name: 'request',
    run: [
      ['debug', 'request', '2', '--json'],
      ['debug', 'request', '1', '--part', 'metadata', '--json'],
      ['debug', 'request', '2', '--part', 'all'],
      ['debug', 'request', '2', '--part', 'metadata'],
      ['debug', 'request', '2', '--part', 'headers'],
      ['debug', 'request', '2', '--max-chars', '5', '--json'],
      ['debug', 'request', '1', '--pointer', '/ok', '--json'],
      ['debug', 'request', '1', '--part', 'response', '--pointer', '/ok'],
    ],
  },
  {
    name: 'console-pages',
    run: [
      ['debug', 'console', '--json'],
      ['debug', 'console'],
      ['debug', 'pages', '--json'],
      ['debug', 'pages'],
    ],
  },
  {
    name: 'ws',
    run: [
      ['debug', 'ws', '--json'],
      ['debug', 'ws', '--output', 'out/ws.json', '--json'],
      ['debug', 'ws', '--limit', '1', '--json'],
      ['debug', 'ws'],
    ],
  },
  {
    name: 'journal',
    run: [
      ['debug', 'journal', '--json'],
      ['debug', 'journal', '--merged', '--json'],
      ['debug', 'journal', '--merged'],
      ['debug', 'journal'],
      ['debug', 'journal', '--limit', '1', '--json'],
    ],
  },
  {
    name: 'operations',
    run: [
      ['debug', 'operations', '--limit', '10', '--json'],
      ['debug', 'operations', '--limit', '10'],
      ['debug', 'operation', 'op-1', '--with-requests', '--json'],
      ['debug', 'operation', 'op-1', '--with-requests'],
      ['debug', 'operation', 'op-1', '--json'],
      ['debug', 'activity', '--json'],
      ['debug', 'activity'],
      ['debug', 'activity', '--limit', '2', '--json'],
    ],
  },
  {
    name: 'rules',
    run: [
      ['debug', 'rule_add', '--rule', '{"action":"block","urlPattern":"*/api/*"}', '--json'],
      ['debug', 'rule_add', '--rule-file', 'rule.json'],
      ['debug', 'rule_list', '--json'],
      ['debug', 'rule_list'],
      ['debug', 'rule_enable', '1', '--json'],
      ['debug', 'rule_disable', '1'],
      ['debug', 'rule_remove', '1'],
      ['debug', 'rule_clear', '--json'],
      ['debug', 'rule_export', '--output', 'out/rules.json', '--json'],
      ['debug', 'rule_export', '--output', 'out/rules2.json'],
      ['debug', 'rule_import', '--file', 'rules.json', '--json'],
      ['debug', 'rule_import', 'rules.json'],
    ],
  },
  {
    name: 'pins',
    run: [
      ['debug', 'pin', 'req-1', '--json'],
      ['debug', 'pin', 'req-1'],
      ['debug', 'unpin', 'req-1', '--json'],
      ['debug', 'pinned', '--json'],
      ['debug', 'pinned'],
      ['debug', 'capabilities', '--json'],
      ['debug', 'capabilities'],
    ],
  },
  {
    name: 'fetch-probe-replay',
    run: [
      ['debug', 'fetch_probe', '--json'],
      ['debug', 'fetch_probe', '--ms', '300', '--json'],
      ['debug', 'fetch_probe'],
      ['debug', 'replay', '2', '--json'],
      ['debug', 'replay', '2'],
      ['debug', 'replay', '--replay-file', 'har.json', '--json'],
      ['debug', 'replay', '--replay-file', 'har.json'],
    ],
  },
  {
    name: 'export',
    run: [['debug', 'export', '--output', 'out/export.json', '--json']],
  },
  {
    name: 'archive',
    run: [
      ['debug', 'archive', '--output', 'out/archive.json', '--name', 'arch-x', '--json'],
      ['debug', 'archive', '--output', 'out/archive2.json', '--name', 'arch-y', '--max-requests', '1'],
      ['debug', 'archive', '--output', 'out/archive3.json', '--name', 'arch-z', '--max-console', '1', '--json'],
      ['debug', 'archives', '--dir', 'out', '--json'],
      ['debug', 'query', '--dir', 'out', '--json'],
    ],
  },
  {
    name: 'stop',
    run: [
      ['debug', 'stop', '--json'],
      ['debug', 'stop'],
      ['debug', 'start', '--name', 'case', '--bodies', '--json'],
      ['debug', 'start'],
      ['debug', 'history', '--json'],
      ['debug', 'history'],
    ],
  },
  {
    name: 'har',
    run: [
      ['debug', 'har', '--output', 'out/debug.har', '--json'],
      ['debug', 'har', '--output', 'out/debug2.har', '--limit', '1'],
    ],
  },
  {
    name: 'har-flow',
    run: [
      ['debug', 'har-import', 'har.json', '--output', 'out/imported.json', '--name', 'har-a', '--json'],
      ['debug', 'analyze', '--file', 'out/imported.json', '--json'],
      ['debug', 'query', '--file', 'out/imported.json', '--filter', '/api/', '--json'],
    ],
    // Single-source import writes the core archive fields; multi-source merge,
    // waterfall attribution and round-trip evidence are out of this slice.
    skipFiles: ['out/imported.json'],
  },
  {
    name: 'network-replay-har',
    run: [
      ['network', 'replay-har', 'har.json', '--all', '--limit', '3', '--session', 's1', '--json'],
      ['network', 'replay-har', 'har.json', '--all', '--session', 's1'],
      ['network', 'replay-har', 'har.json', '--entry', '1', '--session', 's1', '--json'],
      ['network', 'replay-har', 'har.json', '--filter', '/api/order', '--session', 's1', '--json'],
      ['network', 'replay-har', 'har.json', '--filter', '/api/order', '--session', 's1'],
    ],
  },
  {
    name: 'rpc-errors',
    run: [
      ['debug', 'request', '999', '--json'],
      ['debug', 'request', '999'],
      ['debug', 'archives', '--dir', 'missing-dir', '--json'],
      ['debug', 'query', '--dir', 'missing-dir', '--json'],
    ],
  },
  {
    name: 'dry-run-json',
    run: [
      ['debug', 'start', '--name', 'x', '--dry-run', '--json'],
      ['debug', 'stop', '--dry-run', '--json'],
      ['debug', 'status', '--dry-run', '--json'],
      ['debug', 'requests', '--filter', '/api/', '--since', '5', '--out', 'out/r.txt', '--dry-run', '--json'],
      ['debug', 'har-import', 'har.json', '--output', 'out/a.json', '--dry-run', '--json'],
      ['debug', 'ws', '--output', 'out/ws.json', '--dry-run', '--json'],
      ['debug', 'har', '--output', 'out/d.har', '--limit', '5', '--dry-run', '--json'],
      ['debug', 'request', '2', '--dry-run', '--json'],
      ['debug', 'console', '--dry-run', '--json'],
      ['debug', 'pages', '--dry-run', '--json'],
      ['debug', 'performance', '--insight', '--dry-run', '--json'],
      ['debug', 'aggregate', '--slow-ms', '500', '--dry-run', '--json'],
      ['debug', 'operations', '--limit', '5', '--since', '1h', '--dry-run', '--json'],
      ['debug', 'operation', 'op-1', '--with-requests', '--dry-run', '--json'],
      ['debug', 'coverage', '--dry-run', '--json'],
      ['debug', 'duplicates', '--window-ms', '500', '--dry-run', '--json'],
      ['debug', 'fetch_probe', '--ms', '500', '--dry-run', '--json'],
      ['debug', 'capabilities', '--dry-run', '--json'],
      ['debug', 'pin', 'req-1', '--dry-run', '--json'],
      ['debug', 'unpin', 'req-1', '--dry-run', '--json'],
      ['debug', 'pinned', '--dry-run', '--json'],
      ['debug', 'activity', '--limit', '3', '--dry-run', '--json'],
      ['debug', 'rule_add', '--rule-file', 'rule.json', '--dry-run', '--json'],
      ['debug', 'rule_enable', '1', '--dry-run', '--json'],
      ['debug', 'rule_disable', '1', '--dry-run', '--json'],
      ['debug', 'rule_remove', '1', '--dry-run', '--json'],
      ['debug', 'rule_list', '--dry-run', '--json'],
      ['debug', 'rule_clear', '--dry-run', '--json'],
      ['debug', 'rule_export', '--output', 'out/rules.json', '--dry-run', '--json'],
      ['debug', 'rule_import', '--file', 'rules.json', '--dry-run', '--json'],
      ['debug', 'export', '--output', 'out/e.json', '--dry-run', '--json'],
      ['debug', 'archives', '--dir', 'dir', '--prune', '--max', '2', '--dry-run', '--json'],
      ['debug', 'archive', '--output', 'out/a.json', '--dry-run', '--json'],
      ['debug', 'query', '--file', 'har.json', '--dry-run', '--json'],
      ['debug', 'query', '--dir', 'dir', '--dry-run', '--json'],
      ['debug', 'evidence', '--file', 'snapshot.json', '--output', 'out/ev.json', '--dry-run', '--json'],
      ['debug', 'evidence', '--dry-run', '--json'],
      ['debug', 'analyze', '--file', 'snapshot.json', '--min-duration', '100', '--dry-run', '--json'],
      ['debug', 'analyze', '--dry-run', '--json'],
      ['debug', 'journal', '--merged', '--limit', '5', '--dry-run', '--json'],
      ['debug', 'replay', '2', '--dry-run', '--json'],
      ['debug', 'replay', '--replay-file', 'har.json', '--dry-run', '--json'],
      ['debug', 'history', '--dry-run', '--json'],
    ],
  },
  {
    name: 'dry-run-human',
    run: [
      ['debug', 'requests', '--filter', '/api/', '--dry-run'],
      ['debug', 'rule_add', '--rule-file', 'rule.json', '--dry-run'],
      ['debug', 'archives', '--dir', 'dir', '--prune', '--max', '2', '--dry-run'],
      ['debug', 'har', '--output', 'out/d.har', '--dry-run'],
      ['debug', 'fetch_probe', '--dry-run'],
      ['debug', 'query', '--file', 'har.json', '--dry-run'],
    ],
  },
];

// ---------------------------------------------------------------------------
// Stub daemon
// ---------------------------------------------------------------------------

let stubServer = null;
let stubPort = 0;
const STUB_TOKEN = 'a'.repeat(32);

function startStub() {
  return new Promise((resolve) => {
    stubServer = http.createServer((req, res) => {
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
        try {
          body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
        } catch {
          body = {};
        }
        const outcome = stubResult(String(body.method || ''), body.params || {});
        let payload;
        if (outcome.error) payload = { ok: false, error: outcome.error };
        else payload = { ok: true, result: sortDeep(outcome.result) };
        const text = JSON.stringify(payload);
        res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) });
        res.end(text);
      });
    });
    stubServer.listen(0, '127.0.0.1', () => {
      stubPort = stubServer.address().port;
      resolve();
    });
  });
}

// ---------------------------------------------------------------------------
// Execution helpers
// ---------------------------------------------------------------------------

function cleanDir(dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
}

function writeFixtures(workDir) {
  for (const [name, content] of Object.entries(fixtures)) {
    const target = path.join(workDir, name);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
  }
  const home = path.join(workDir, 'home');
  fs.mkdirSync(home, { recursive: true });
  fs.writeFileSync(
    path.join(home, 'daemon.json'),
    JSON.stringify(
      {
        features: [],
        pid: process.pid,
        port: stubPort,
        protocolVersion: '2.0',
        startedAt: T0,
        token: STUB_TOKEN,
        tls: false,
        version: '0.4.6',
      },
      null,
      2,
    ) + '\n',
  );
}

function walkFiles(root, base = root, out = []) {
  for (const entry of fs.readdirSync(root, { withFileTypes: true })) {
    const full = path.join(root, entry.name);
    const rel = path.relative(base, full).split(path.sep).join('/');
    if (entry.isDirectory()) walkFiles(full, base, out);
    else out.push(rel);
  }
  return out;
}

function mask(text) {
  return String(text)
    .replace(/\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z/g, '<ISO>')
    .replace(/\b(debug|har)-\d{10,}\b/g, '$1-<NOW>');
}

function baseEnv(workDir, extra = {}) {
  const env = { ...process.env, ...extra };
  for (const key of ['BB_SESSION', 'BB_SESSION_SCOPE', 'BB_DAEMON_URL', 'BB_PORT']) delete env[key];
  env.BB_HOME = path.join(workDir, 'home');
  env.BB_AUTO_START = '0';
  env.BB_NO_PROBE = '1';
  env.TMP = path.join(workDir, 'tmp');
  env.TEMP = env.TMP;
  fs.mkdirSync(env.TMP, { recursive: true });
  return env;
}

function runSide(bin, cliArgs, workDir) {
  return new Promise((resolve) => {
    const child = spawn(bin, cliArgs, {
      cwd: workDir,
      env: baseEnv(workDir),
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch { /* 忽略 */ }
    }, 60_000);
    child.stdout.on('data', (chunk) => { stdout += String(chunk); });
    child.stderr.on('data', (chunk) => { stderr += String(chunk); });
    child.on('error', (error) => {
      clearTimeout(timer);
      resolve({ code: -1, stdout: mask(stdout), stderr: mask(`${stderr}${error.message}`) });
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code: code == null ? -1 : code, stdout: mask(stdout), stderr: mask(stderr) });
    });
  });
}

function snapshotFiles(workDir, testCase) {
  const files = {};
  const skip = new Set(['home']);
  for (const rel of walkFiles(workDir).sort()) {
    const top = rel.split('/')[0];
    if (skip.has(top)) continue;
    if (rel.startsWith('tmp/')) continue;
    if ((testCase.skipFiles || []).includes(rel)) continue;
    if (rel.endsWith('.har')) {
      // HAR files are compared too, but via parsed JSON is unnecessary: the
      // masked text comparison catches field/order/validation drift.
    }
    files[rel] = mask(fs.readFileSync(path.join(workDir, rel), 'utf8'));
  }
  return files;
}

function stamp() {
  return Date.now();
}

async function runCase(testCase, side) {
  // Both sides run in the same absolute directory: command output embeds
  // resolved paths, so the directory must match for a textual comparison.
  const workDir = path.join(workRoot, testCase.name);
  cleanDir(workDir);
  writeFixtures(workDir);
  const before = new Set(walkFiles(workDir));
  stubMode = testCase.stubMode || 'normal';
  const bin = side === 'node' ? node : RUST_BIN;
  const prefix = side === 'node' ? [nodeCli] : [];
  if (!bin) throw new Error('找不到 Rust CLI 二进制（用 --rust-bin 指定）');
  const commands = [];
  for (const cliArgs of testCase.run) {
    const startedAt = stamp();
    const result = await runSide(bin, [...prefix, ...cliArgs], workDir);
    commands.push({ args: cliArgs, code: result.code, stdout: result.stdout, stderr: result.stderr, ms: stamp() - startedAt });
  }
  const files = snapshotFiles(workDir, testCase);
  return { commands, files, before: [...before].sort() };
}

function normalizeForCompare(run) {
  return {
    commands: run.commands.map((command) => ({
      args: command.args,
      code: command.code,
      stdout: command.stdout,
      stderr: command.stderr,
    })),
    files: run.files,
  };
}

function diffRun(name, nodeRun, rustRun) {
  const left = normalizeForCompare(nodeRun);
  const right = normalizeForCompare(rustRun);
  const issues = [];
  for (let index = 0; index < Math.max(left.commands.length, right.commands.length); index += 1) {
    const a = left.commands[index];
    const b = right.commands[index];
    if (!a || !b) {
      issues.push(`命令 ${index} 缺失`);
      continue;
    }
    if (a.code !== b.code) issues.push(`[$] ${a.args.join(' ')}\n  exit: node=${a.code} rust=${b.code}`);
    if (a.stdout !== b.stdout) issues.push(`[$] ${a.args.join(' ')}\n  stdout:\n--- node ---\n${a.stdout}\n--- rust ---\n${b.stdout}`);
    if (a.stderr !== b.stderr) issues.push(`[$] ${a.args.join(' ')}\n  stderr:\n--- node ---\n${a.stderr}\n--- rust ---\n${b.stderr}`);
  }
  const leftFiles = Object.keys(left.files);
  const rightFiles = Object.keys(right.files);
  for (const file of leftFiles) {
    if (!(file in right.files)) {
      issues.push(`文件缺失：${file}（node 有、rust 无）`);
      continue;
    }
    if (left.files[file] !== right.files[file]) {
      issues.push(`文件不同：${file}\n--- node ---\n${left.files[file]}\n--- rust ---\n${right.files[file]}`);
    }
  }
  for (const file of rightFiles) {
    if (!(file in left.files)) issues.push(`文件缺失：${file}（rust 有、node 无）`);
  }
  if (issues.length) {
    fs.mkdirSync(diffRoot, { recursive: true });
    fs.writeFileSync(path.join(diffRoot, `${name}.txt`), issues.join('\n\n'));
  }
  return issues;
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function main() {
  if (CHECK && !RUST_BIN) {
    console.error('找不到 Rust CLI 二进制；用 --rust-bin 指定');
    process.exit(1);
  }
  fs.mkdirSync(workRoot, { recursive: true });
  fs.mkdirSync(expectedRoot, { recursive: true });
  fs.mkdirSync(diffRoot, { recursive: true });
  await startStub();
  const selected = cases.filter((testCase) => !ONLY || testCase.name.includes(ONLY));
  const report = { node: process.version, rustBin: RUST_BIN, check: CHECK, total: selected.length, passed: 0, failed: [], cases: [] };
  try {
    for (const testCase of selected) {
      const nodeRun = await runCase(testCase, 'node');
      if (!CHECK) {
        fs.writeFileSync(
          path.join(expectedRoot, `${testCase.name}.json`),
          JSON.stringify(normalizeForCompare(nodeRun), null, 2) + '\n',
        );
        report.passed += 1;
        report.cases.push({ name: testCase.name, commands: nodeRun.commands.length });
        console.log(`  [ok] ${testCase.name} (${nodeRun.commands.length} commands)`);
        continue;
      }
      const rustRun = await runCase(testCase, 'rust');
      const issues = diffRun(testCase.name, nodeRun, rustRun);
      if (issues.length) {
        report.failed.push(testCase.name);
        report.cases.push({ name: testCase.name, issues: issues.length });
        console.log(`  [FAIL] ${testCase.name} (${issues.length} diffs)`);
      } else {
        report.passed += 1;
        report.cases.push({ name: testCase.name, commands: nodeRun.commands.length });
        console.log(`  [ok] ${testCase.name} (${nodeRun.commands.length} commands)`);
      }
    }
  } finally {
    await new Promise((resolve) => stubServer.close(resolve));
  }
  fs.writeFileSync(path.join(casesRoot, 'cli-parity.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(`\n${CHECK ? '对比' : '生成'}完成：${report.passed}/${report.total} 通过，${report.failed.length} 失败`);
  if (CHECK && report.failed.length) {
    console.log('失败项：' + report.failed.join(', '));
    console.log('差异明细：' + path.join(diffRoot, '<case>.txt'));
    process.exitCode = 1;
  }
}

main().catch((error) => {
  console.error(error && error.stack ? error.stack : error);
  process.exit(1);
});
