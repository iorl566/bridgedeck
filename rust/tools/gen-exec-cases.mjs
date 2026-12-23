// Record `bridge exec --sandbox quickjs` semantics from the current Node
// implementation, using a fake page host only: no daemon, no browser, and an
// isolated BB_HOME. The output feeds the Rust oracle test in
// rust/bb-quickjs/tests/oracle.rs.
//
// Run from the repository root (or anywhere):
//   node rust/tools/gen-exec-cases.mjs
//
// The script also runs tests/unit/exec-quickjs.test.mjs so that the recorded
// cases stay anchored to the repository's reference semantics.

import { spawnSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..', '..');
const home = path.join(repoRoot, '.tmp', 'exec-quickjs', 'oracle-home');

// Isolated state: nothing in this harness may discover or start a real daemon.
mkdirSync(home, { recursive: true });
process.env.BB_HOME = home;
process.env.BB_AUTO_START = '0';
process.env.BB_NO_PROBE = '1';

const { runQuickJS } = await import('../../cli/exec-quickjs.mjs');
const { createExecPage, pageSurface } = await import('../../lib/exec-page.mjs');

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Fake page used by both this record and rust/bb-quickjs/tests/common/mod.rs.
 * It mirrors the fake host in tests/unit/exec-quickjs.test.mjs and
 * tests/unit/exec-page.test.mjs (same read/wait/evaluate/actionable/click
 * results), with extra routes for screenshot and a slow wait.
 */
function createFakePage() {
  const calls = [];
  const call = async (method, params = {}) => {
    calls.push({ method, params });
    if (method === 'read') {
      if (params.selector === '#disabled') {
        return { fields: [{ value: 'd', disabled: true }] };
      }
      if (params.fields && params.fields.length) {
        const field = params.fields[0];
        if (field.read === 'attribute') return { fields: [{ value: 'out' }] };
        return { fields: [{ text: '按钮文案' }] };
      }
      return { fields: [{ value: 'v1', disabled: false }] };
    }
    if (method === 'wait-for-element') {
      return { satisfied: params && (params.state === 'visible' || params.state === 'attached') };
    }
    if (method === 'evaluate') return { value: 3 };
    if (method === 'actionable') return { ok: true, reason: '' };
    if (method === 'screenshot') {
      return { path: 'a.png', width: 10, dataUrl: 'data:image/png;base64,AAA' };
    }
    if (method === 'click' && params && params.selector === '#missing') {
      const error = new Error('找不到元素：' + params.selector);
      error.code = 'E_NOT_FOUND';
      error.data = { selector: params.selector };
      throw error;
    }
    if (method === 'wait-ms') {
      const ms = Number(params && params.ms) || 0;
      if (ms > 0) await sleep(ms);
      return { ok: true };
    }
    return { ok: true };
  };
  return { calls, page: createExecPage(call) };
}

const read25 = 'let last;\n'
  + Array.from({ length: 25 }, (_, index) => `last = page.read('#x${index}');`).join('\n')
  + '\nreturn last.fields[0].value;';

const cases = [
  // Pure JavaScript.
  { id: 'arith', code: 'return 1 + 2 * 3;' },
  { id: 'strings', code: "return '中文😀'.length + ':' + 'abc'.toUpperCase();" },
  {
    id: 'json-roundtrip',
    code: "return JSON.parse(JSON.stringify({ b: 1, a: [2, 3], n: null, s: 'x' }));",
  },
  {
    id: 'template-regex',
    code: "return `v=${1 + 1}` + ':' + /a+/.test('caa');",
  },
  {
    id: 'number-shape',
    code: 'return { negZero: -0, one: 1.0, big: 9007199254740993, e21: 1e21, eM7: 1e-7 };',
  },
  {
    id: 'division',
    code: 'return [1 / 0, -1 / 0, 0 / 0, 5 % 2, 2 ** 10];',
  },
  { id: 'date', code: 'return new Date(0);' },
  { id: 'json-key-order', code: 'return { b: 1, a: 2, 1: 3, 0: 4 };' },
  { id: 'undefined-result', code: 'return undefined;' },
  { id: 'nul-result', code: "return 'a\\u0000b';" },
  { id: 'function-result', code: 'return function () {};' },
  { id: 'bigint-result', code: 'return 10n;' },
  { id: 'cyclic-result', code: 'const a = {}; a.self = a; return a;' },
  {
    id: 'globals',
    code: 'return [typeof setTimeout, typeof args, typeof process, typeof require, typeof page, typeof console, typeof __bbPage, typeof __bbLog];',
  },

  // console capture.
  {
    id: 'console-levels',
    code: "console.log('hello', 'quickjs'); console.warn('w'); console.error('e'); return 1;",
  },
  {
    id: 'console-values',
    code: 'console.log({a: 1}, [1, 2], null, undefined, true, 1.5); return 0;',
  },
  {
    id: 'console-lone-surrogate',
    code: "console.log('\\ud800'); return 1;",
  },
  { id: 'console-bigint', code: 'console.log(1n); return 1;' },
  { id: 'console-cyclic', code: 'const a = {}; a.self = a; console.log(a); return 1;' },

  // QuickJS string limits (the compile configuration counts allocations the
  // same way the Node sandbox does, so this is deterministic in both).
  {
    id: 'string-too-long',
    code: "let s = 'x'; for (let i = 0; i < 32; i++) s += s; return s.length;",
  },
  {
    id: 'string-too-long-caught',
    code: "let s = 'x'; try { for (let i = 0; i < 32; i++) s += s; } catch (e) { return { name: e.name, message: e.message }; } return s.length;",
  },

  // Exceptions.
  { id: 'throw-error', code: "throw new Error('boom');" },
  {
    id: 'throw-code-data',
    code: "const e = new Error('bad'); e.code = 'E_CUSTOM'; e.data = { a: 1 }; throw e;",
  },
  { id: 'throw-primitive', code: "throw 'oops';" },
  { id: 'throw-empty', code: "throw '';" },
  { id: 'throw-undefined', code: 'throw undefined;' },
  {
    id: 'throw-bigint-data',
    code: "const e = new Error('bad'); e.code = 'E_CUSTOM'; e.data = 10n; throw e;",
  },
  { id: 'syntax-error', code: 'return (' },

  // async/await and Promise job behaviour.
  { id: 'async-await', code: "const r = await page.read('#x'); return r;" },
  { id: 'async-function', code: 'const f = async function () { return 1; }; return f;' },
  { id: 'async-arrow', code: 'const f = async x => x; return f;' },
  { id: 'await-paren', code: "const r = await(page.read('#x')); return r;" },
  {
    id: 'promise-job-not-drained',
    code: "Promise.resolve().then(() => console.log('job')); return 'sync';",
  },
  { id: 'return-promise', code: 'return Promise.resolve(42);' },
  { id: 'unhandled-rejection', code: "Promise.reject(new Error('boom')); return 1;" },

  // Timeout and the blocking-host nuance.
  { id: 'timeout-loop', code: 'while (true) {}', timeoutMs: 1000 },
  { id: 'slow-host-then-return', code: 'page.wait(1500); return 1;', timeoutMs: 1000 },
  {
    id: 'slow-host-then-loop',
    code: 'page.wait(1500); while (true) {}',
    timeoutMs: 1000,
  },

  // page / locator mapping through the fake RPC host.
  {
    id: 'page-surface',
    code: "return { page: Object.keys(page).sort(), locator: Object.keys(page.locator('#x')).sort() };",
  },
  { id: 'page-host-25', code: read25 },
  {
    id: 'page-basic-mapping',
    code: [
      "page.goto('https://example.com/');",
      "page.navigate('https://example.com/b');",
      'page.observe({ maxNodes: 3 });',
      "page.click('#a', { trusted: true });",
      "page.fill('#a', 42);",
      "page.press('Enter', { ref: '@e2' });",
      "page.read('@e3');",
      "page.evaluate('1 + 1');",
      "page.wait('10');",
      "page.waitFor('#a', { state: 'visible' });",
      'page.webmcp.list();',
      "page.webmcp.call('echo', { text: 'hi' });",
      "return 'ok';",
    ].join('\n'),
  },
  {
    id: 'locator-actions',
    code: [
      "const loc = page.locator('#kw');",
      'loc.click({ trusted: true });',
      'loc.hover();',
      'loc.focus();',
      'loc.scrollIntoView();',
      "loc.fill('x');",
      "loc.press('Enter');",
      "loc.selectOption('b');",
      "loc.waitFor({ state: 'hidden' });",
      'loc.waitForVisible();',
      'loc.waitForHidden({ timeoutMs: 50 });',
      'loc.waitForAttached();',
      'loc.waitForDetached();',
      'return null;',
    ].join('\n'),
  },
  {
    id: 'locator-reads',
    code: [
      "page.locator('#kw').fill('hi');",
      "const v = page.locator('#kw').inputValue();",
      "const t = page.locator('#out').textContent();",
      "const attr = page.locator('#out').getAttribute('id');",
      "const vis = page.locator('#out').isVisible();",
      "const cnt = page.locator('button').count();",
      "const enabled = page.locator('#kw').isEnabled();",
      "const act = page.locator('#kw').actionable();",
      'return { v, t, attr, vis, cnt, enabled, actOk: act.ok };',
    ].join('\n'),
  },
  {
    id: 'locator-probes-disabled',
    code: [
      "return { enabled: page.locator('#disabled').isEnabled(), visible: page.locator('#disabled').isVisible(), hidden: page.locator('#disabled').isHidden(), attached: page.locator('#disabled').isAttached() };",
    ].join('\n'),
  },
  {
    id: 'locator-getattribute-error',
    code: "try { page.locator('#a').getAttribute(''); } catch (e) { return e.code; }",
  },
  {
    id: 'locator-count-ref-error',
    code: "try { page.locator('@e1').count(); } catch (e) { return e.code; }",
  },
  { id: 'page-screenshot-strip', code: "return page.screenshot({ out: 'a.png' });" },
  {
    id: 'locator-screenshot-dataurl',
    code: "return page.locator('@e7').screenshot({ scope: 'viewport' });",
  },
  {
    id: 'page-fill-coercions',
    code: [
      "page.fill('#a', 42);",
      "page.fill('#a', null);",
      "page.fill('#a', true);",
      "page.fill('#a', [1, 2]);",
      "page.fill('#a', { x: 1 });",
      "page.fill('#a');",
      'return 1;',
    ].join('\n'),
  },
  {
    id: 'page-observe-wait-defaults',
    code: [
      'page.observe();',
      'page.observe(null);',
      'page.wait();',
      "page.wait('7');",
      'page.wait(2.5);',
      'page.goto(123);',
      'return 1;',
    ].join('\n'),
  },
  {
    id: 'page-click-object-target',
    code: [
      "page.click({ selector: '#o', frameId: 3 }, { trusted: true });",
      "page.locator({ selector: '#o', frameId: 3 }).click({ trusted: true });",
      "page.read('@e3');",
      'return 1;',
    ].join('\n'),
  },
  {
    id: 'page-webmcp',
    code: [
      'page.webmcp.list();',
      "page.webmcp.call('echo', { text: 'hi' });",
      "page.webmcp.call('echo');",
      'return 1;',
    ].join('\n'),
  },
  {
    id: 'page-host-error-caught',
    code: [
      "try { page.locator('#missing').click(); return 'no-throw'; }",
      'catch (e) { return { code: e.code, message: e.message, selector: e.data && e.data.selector }; }',
    ].join('\n'),
  },
  { id: 'page-host-error-uncaught', code: "page.locator('#missing').click(); return 1;" },
  { id: 'page-bad-target', code: 'page.locator(null).click(); return 1;' },
];

/**
 * Cases where the Rust sandbox intentionally differs from the Node QuickJS
 * prelude. The Node outcome is recorded; `rust` is the documented native
 * expectation checked by tests/oracle.rs.
 */
const divergenceSpecs = [
  {
    id: 'console-info',
    code: "console.info('x'); return 1;",
    nodeOk: false,
    rust: {
      ok: true,
      has_result: true,
      result: 1,
      logs: [{ level: 'log', text: 'x' }],
    },
    note: 'The native prelude also exposes console.info (mapped to the log level, like the vm sandbox).',
  },
  {
    id: 'deep-recursion',
    code: 'function f(n){ return n === 0 ? 0 : 1 + f(n - 1); } return f(100000);',
    nodeOk: false,
    rust: {
      ok: false,
      code: 'E_EXEC_FAILED',
      message: 'stack overflow',
    },
    note: 'The native build checks the C stack inside QuickJS (InternalError "stack overflow"), so the error can be caught; the Node WASM runtime hits the host stack first and throws an uncatchable "Maximum call stack size exceeded". Both fail the command without crashing.',
  },
  {
    id: 'deep-recursion-caught',
    code: "function f(n){ return n === 0 ? 0 : 1 + f(n - 1); } try { return f(100000); } catch (e) { return { name: e.name, message: e.message }; }",
    nodeOk: false,
    rust: {
      ok: true,
      has_result: true,
      result: { name: 'InternalError', message: 'stack overflow' },
      logs: [],
    },
    note: 'Unlike the Node WASM runtime, a script can catch the native stack-overflow error.',
  },
  {
    id: 'nul-in-log',
    code: "console.log('a\\u0000b'); return 1;",
    nodeOk: true,
    rust: {
      ok: true,
      has_result: true,
      result: 1,
      logs: [{ level: 'log', text: 'a\u0000b' }],
    },
    note: 'The Node asyncified console bridge truncates the text at NUL; the native callback receives the length, so the NUL is preserved. Result values keep NUL in both (see case nul-result).',
  },
];

async function recordCase(code, timeoutMs) {
  const { calls, page } = createFakePage();
  let expect;
  try {
    const out = await runQuickJS({ code, page, timeoutMs });
    expect = { ok: true, has_result: out.result !== undefined, logs: out.logs };
    if (expect.has_result) expect.result = out.result;
  } catch (error) {
    expect = {
      ok: false,
      code: error && error.code !== undefined ? error.code : null,
      message: String((error && error.message) || error),
    };
    if (error && error.data !== undefined) expect.data = error.data;
  }
  return {
    expect,
    calls: calls.map(({ method, params }) => ({ method, params })),
  };
}

const recorded = [];
for (const item of cases) {
  const timeoutMs = item.timeoutMs ?? 30000;
  const { expect, calls } = await recordCase(item.code, timeoutMs);
  if (expect.ok === false && typeof expect.code !== 'string') {
    throw new Error(`case ${item.id} failed without a stable error code: ${JSON.stringify(expect)}`);
  }
  recorded.push({
    id: item.id,
    code: item.code,
    timeout_ms: timeoutMs,
    expect,
    calls,
  });
  console.log(`${item.id}: ${expect.ok ? 'ok' : expect.code}`);
}

const divergences = [];
for (const item of divergenceSpecs) {
  const { expect } = await recordCase(item.code, 30000);
  if (expect.ok !== item.nodeOk) {
    throw new Error(
      `${item.id}: Node outcome changed (expected ok=${item.nodeOk}, got ok=${expect.ok}); review the documented divergence`,
    );
  }
  divergences.push({
    id: item.id,
    code: item.code,
    node: expect,
    node_ok: item.nodeOk,
    rust: item.rust,
    note: item.note,
  });
  console.log(`${item.id}: node=${expect.ok ? 'ok' : expect.code} (documented divergence)`);
}

// Keep the recorded cases anchored to the repository's Node unit tests.
const reference = spawnSync(
  process.execPath,
  ['--test', path.join(repoRoot, 'tests', 'unit', 'exec-quickjs.test.mjs')],
  { cwd: repoRoot, env: { ...process.env }, encoding: 'utf8' },
);
if (reference.status !== 0) {
  process.stderr.write(reference.stdout || '');
  process.stderr.write(reference.stderr || '');
  throw new Error('tests/unit/exec-quickjs.test.mjs failed; not writing stale cases');
}

const output = {
  description:
    'Recorded from the Node exec QuickJS sandbox with a fake page host: no daemon, no browser.',
  surface: pageSurface(),
  reference_tests: {
    command: 'node --test tests/unit/exec-quickjs.test.mjs',
    ok: true,
  },
  cases: recorded,
  divergences,
};
const target = path.join(repoRoot, 'rust', 'bb-quickjs', 'tests', 'cases.json');
writeFileSync(target, `${JSON.stringify(output, null, 2)}\n`, 'utf8');
console.log(`wrote ${path.relative(repoRoot, target)} (${recorded.length} cases, ${divergences.length} divergence)`);
