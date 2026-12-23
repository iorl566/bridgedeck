// tests/unit/output-debug-requests.test.mjs —— 0.7.1 C6：debug requests 默认 25 条 / 16KiB 人类上限 /
// --full / --out / next_offset 无损续读 / next_since 透传 / 现有过滤参数不变。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import {
  DEBUG_REQUESTS_HUMAN_BYTES,
  buildDebugRequestsHuman,
  createDebugCommand,
  pageDebugRequests,
  resolveDebugRequestsPaging,
} from '../../cli/commands/debug.mjs';
import { ArgError } from '../../cli/lib/args.mjs';
import { OUTPUT_LIMITS, utf8Bytes } from '../../cli/lib/output-budget.mjs';

class TestBridgeError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

// 与 cli/main.mjs 的 filterDebugEntries 同口径（单测不直接 import main.mjs）。
function requestKind(entry) {
  const url = String(entry.url || '');
  if (/^(chrome-extension|moz-extension|safari-extension):/i.test(url)) return 'extension';
  const type = String(entry.type || '').toLowerCase();
  if (['script', 'stylesheet', 'image', 'font', 'media', 'css'].includes(type)) return 'resource';
  return 'business';
}
function filterDebugEntries(entries, flags) {
  let out = entries;
  const url = flags.url !== undefined ? String(flags.url) : (flags.filter !== undefined ? String(flags.filter) : '');
  if (url) out = out.filter((entry) => String(entry.url || '').includes(url));
  if (flags.method !== undefined) out = out.filter((entry) => String(entry.method || '').toUpperCase() === String(flags.method).toUpperCase());
  if (flags['resource-type'] !== undefined) out = out.filter((entry) => String(entry.type || '').toLowerCase() === String(flags['resource-type']).toLowerCase());
  if (flags.status !== undefined) out = out.filter((entry) => String(entry.status) === String(flags.status));
  if (flags.state !== undefined) {
    const state = String(flags.state).toLowerCase();
    out = out.filter((entry) => {
      const status = Number(entry.status) || 0;
      const derived = entry.error ? 'failed' : (status === 0 ? 'pending' : (status >= 400 ? 'failed' : 'complete'));
      return derived === state;
    });
  }
  if (flags.kind !== undefined && String(flags.kind) !== 'all') out = out.filter((entry) => requestKind(entry) === String(flags.kind));
  const offset = flags.offset !== undefined ? Math.max(0, Number(flags.offset) || 0) : 0;
  const limit = flags.limit !== undefined ? Math.max(0, Number(flags.limit) || 0) : 0;
  if (offset) out = out.slice(offset);
  if (limit) out = out.slice(0, limit);
  if (flags.fields !== undefined) {
    const fields = String(flags.fields).split(',').map((item) => item.trim()).filter(Boolean);
    out = out.map((entry) => {
      const picked = {};
      for (const field of fields) picked[field] = entry[field];
      return picked;
    });
  }
  return out;
}

function makeRequests(count, { url = (index) => '/api/item/' + index } = {}) {
  return Array.from({ length: count }, (_, index) => {
    const id = index + 1;
    return {
      id,
      method: index % 2 === 0 ? 'GET' : 'POST',
      status: index % 5 === 4 ? 500 : 200,
      durationMs: 10 + index,
      type: 'fetch',
      url: url(id),
    };
  });
}

function makeDebugCommand({ result = {}, jsonMode = false, handler } = {}) {
  const printed = [];
  const jsonOutputs = [];
  const rpcCalls = [];
  let isJsonMode = jsonMode;
  const cmd = createDebugCommand({
    withControl: (flags, base) => ({ session: 's1', ...base }),
    callRpc: async (method, params) => {
      rpcCalls.push({ method, params });
      if (handler) return handler(method, params);
      return { ok: true, result };
    },
    timeoutOf: () => 5000,
    renderPageBody: (body, render) => { render(); return 0; },
    emitJson: (value) => { jsonOutputs.push(value); return 0; },
    outputFailure: (body) => { throw new TestBridgeError(body.error.code, body.error.message); },
    outputJsonBody: (body) => { jsonOutputs.push(body); return 0; },
    isJson: () => isJsonMode,
    print: (line) => printed.push(line),
    parseSince: (text) => (text ? Date.parse(String(text)) : 0),
    writeFileAtomic: (file, data) => fs.writeFileSync(file, data),
    pathOfUrl: (url) => String(url || ''),
    pickJsonPointer: () => null,
    filterDebugEntries,
    HOME_DIR: os.tmpdir(),
  });
  return {
    cmd,
    printed,
    jsonOutputs,
    rpcCalls,
    setJsonMode: (value) => { isJsonMode = value === true; },
  };
}

test('分页参数纯函数：默认 25、显式 limit 优先、--full/--out 取消默认条数', () => {
  assert.equal(resolveDebugRequestsPaging({}).limit, OUTPUT_LIMITS.requestsDefaultLimit);
  assert.equal(resolveDebugRequestsPaging({}).limit, 25);
  assert.equal(resolveDebugRequestsPaging({ limit: '5' }).limit, 5);
  assert.equal(resolveDebugRequestsPaging({ full: true }).limit, null);
  assert.equal(resolveDebugRequestsPaging({ out: 'x.txt' }).limit, null);
  assert.equal(resolveDebugRequestsPaging({ full: true, limit: '5' }).limit, 5, '显式 limit 仍优先');
  assert.equal(resolveDebugRequestsPaging({ offset: '7' }).offset, 7);

  const page = pageDebugRequests([1, 2, 3, 4, 5], { offset: 2, limit: 2 });
  assert.deepEqual(page.entries, [3, 4]);
  assert.equal(page.next_offset, 4);
  assert.equal(page.hasMore, true);
  const last = pageDebugRequests([1, 2, 3, 4, 5], { offset: 4, limit: 2 });
  assert.deepEqual(last.entries, [5]);
  assert.equal(last.next_offset, null);
  assert.equal(last.hasMore, false);
});

test('debug requests 默认 25 条；--offset 无损续读；JSON 保留 next_offset/next_since', async () => {
  const requests = makeRequests(40);
  const { cmd, jsonOutputs } = makeDebugCommand({ result: { requests }, jsonMode: true });
  assert.equal(await cmd({}, ['debug', 'requests']), 0);
  const first = jsonOutputs[0].result;
  assert.equal(first.entries.length, 25);
  assert.equal(first.total, 40);
  assert.equal(first.matched, 40);
  assert.equal(first.offset, 0);
  assert.equal(first.limit, 25);
  assert.equal(first.hasMore, true);
  assert.equal(first.next_offset, 25);
  assert.equal(first.next_since, null);
  assert.equal(first.summary.truncated, true);

  assert.equal(await cmd({ offset: '25' }, ['debug', 'requests']), 0);
  const second = jsonOutputs[1].result;
  assert.equal(second.entries.length, 15);
  assert.equal(second.offset, 25);
  assert.equal(second.hasMore, false);
  assert.equal(second.next_offset, null);
  assert.equal(second.summary.truncated, false);
  const ids = [...first.entries, ...second.entries].map((entry) => entry.id);
  assert.deepEqual(ids, requests.map((entry) => entry.id), '两页合起来应无损覆盖全部请求');

  assert.equal(await cmd({ offset: '5', limit: '5' }, ['debug', 'requests']), 0);
  const middle = jsonOutputs[2].result;
  assert.deepEqual(middle.entries.map((entry) => entry.id), [6, 7, 8, 9, 10]);
  assert.equal(middle.next_offset, 10);
  assert.equal(middle.hasMore, true);
});

test('debug requests 过滤参数保持生效，并在过滤后分页', async () => {
  const matching = Array.from({ length: 40 }, (_, index) => ({
    id: index + 1, method: 'GET', status: 200, durationMs: 5, type: 'fetch', url: '/api/ok/' + (index + 1),
  }));
  const others = Array.from({ length: 20 }, (_, index) => ({
    id: 41 + index, method: 'POST', status: 500, durationMs: 9, type: 'fetch', url: '/other/' + index,
  }));
  const requests = [...matching, ...others];
  const { cmd, jsonOutputs } = makeDebugCommand({ result: { requests }, jsonMode: true });
  const filters = { filter: '/api/', method: 'GET', status: '200', kind: 'business', state: 'complete' };
  assert.equal(await cmd(filters, ['debug', 'requests']), 0);
  const page = jsonOutputs[0].result;
  assert.equal(page.matched, 40, '过滤后匹配数应为 40，而不是采集总数 60');
  assert.equal(page.total, 60);
  assert.equal(page.entries.length, 25);
  assert.equal(page.next_offset, 25);
  assert.equal(page.summary.truncated, true);
  assert.ok(page.entries.every((entry) => entry.method === 'GET' && entry.status === 200 && entry.url.startsWith('/api/')));

  // 过滤后不足一页时不应误报 truncated（原实现按采集总数比较会误报）。
  assert.equal(await cmd({ filter: '/other/' }, ['debug', 'requests']), 0);
  const other = jsonOutputs[1].result;
  assert.equal(other.matched, 20);
  assert.equal(other.entries.length, 20);
  assert.equal(other.hasMore, false);
  assert.equal(other.next_offset, null);
  assert.equal(other.summary.truncated, false);
  assert.equal(other.next_since, null);
});

test('debug requests --full 取消默认 25 条与 16KiB 上限；--limit 仍优先', async () => {
  const requests = makeRequests(40);
  const full = makeDebugCommand({ result: { requests } });
  assert.equal(await full.cmd({ full: true }, ['debug', 'requests']), 0);
  const fullText = full.printed.join('\n');
  assert.ok(!fullText.includes('已截断'));
  assert.ok(fullText.includes('请求摘要：匹配 40 / 共 40'));
  assert.ok(fullText.includes('/api/item/40'));
  assert.equal(DEBUG_REQUESTS_HUMAN_BYTES, 16 * 1024);

  const limited = makeDebugCommand({ result: { requests } });
  assert.equal(await limited.cmd({ full: true, limit: '5' }, ['debug', 'requests']), 0);
  const limitedText = limited.printed.join('\n');
  assert.ok(limitedText.includes('下一批：bridge debug requests --offset 5'));
  assert.ok(limitedText.includes('请求摘要：匹配 5 / 共 40'));
  assert.ok(!limitedText.includes('/api/item/40'));
});

test('debug requests 人类输出默认 16KiB 上限，且截断时续读游标仍在输出里', async () => {
  // 200 行大表：表格本身超过 16KiB；总 300 条保证 hasMore/next_offset 存在。
  const requests = makeRequests(300, { url: (index) => '/api/' + 'x'.repeat(130) + index });
  const { cmd, printed } = makeDebugCommand({ result: { requests } });
  assert.equal(await cmd({ limit: '200' }, ['debug', 'requests']), 0);
  const text = printed.join('\n');
  assert.match(text, /debug requests 输出已截断/);
  assert.ok(text.includes('下一批：bridge debug requests --offset 200'), '续读游标应位于表格前并保留');
  assert.ok(utf8Bytes(text) <= DEBUG_REQUESTS_HUMAN_BYTES + 512, '截断后应接近 16KiB：' + utf8Bytes(text));
  assert.match(text, /^1\s+GET/m, '截断后仍应保留开头行');

  // --full 取消字节上限：200 行全部输出。
  const full = makeDebugCommand({ result: { requests } });
  assert.equal(await full.cmd({ limit: '200', full: true }, ['debug', 'requests']), 0);
  const fullText = full.printed.join('\n');
  assert.ok(!fullText.includes('debug requests 输出已截断'), '--full 不应出现字节上限截断提示');
  assert.ok(utf8Bytes(fullText) > DEBUG_REQUESTS_HUMAN_BYTES);
  assert.ok(fullText.includes('下一批：bridge debug requests --offset 200'));
  assert.match(fullText, /^200\s+(GET|POST)/m, '--full 应包含本页最后一行');
});

test('debug requests 透传 next_since 并支持 --since 续读；不破坏 --offset', async () => {
  const requests = makeRequests(40);
  const withCursor = (method, params) => {
    assert.equal(method, 'debug.current');
    return { ok: true, result: { requests, next_since: 42 } };
  };
  const json = makeDebugCommand({ handler: withCursor, jsonMode: true });
  assert.equal(await json.cmd({ since: '42' }, ['debug', 'requests']), 0);
  assert.equal(json.rpcCalls[0].params.since, 42, '--since 应透传给 debug.current');
  const page = json.jsonOutputs[0].result;
  assert.equal(page.next_since, 42, 'JSON 应保留底层 next_since');
  assert.equal(page.since, 42);
  assert.equal(page.next_offset, 25, 'offset 游标仍可用');

  const human = makeDebugCommand({ handler: withCursor });
  assert.equal(await human.cmd({ limit: '5' }, ['debug', 'requests']), 0);
  const text = human.printed.join('\n');
  assert.match(text, /next_since=42/);
  assert.match(text, /bridge debug requests --since 42/);

  const humanSince = makeDebugCommand({ handler: withCursor });
  assert.equal(await humanSince.cmd({ since: '42', limit: '5' }, ['debug', 'requests']), 0);
  assert.ok(humanSince.printed.join('\n').includes('--offset 5 --since 42'));

  const bad = makeDebugCommand({ handler: withCursor });
  await assert.rejects(() => bad.cmd({ since: '1h' }, ['debug', 'requests']), ArgError);
  assert.equal(bad.rpcCalls.length, 0, '非法 --since 应在 RPC 前拒绝');
});

test('debug requests --out 写完整人类文本（未截断），stdout 只给路径/摘要', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-req-out-'));
  try {
    const requests = makeRequests(40);
    const out = path.join(dir, 'requests.txt');
    const { cmd, printed, rpcCalls } = makeDebugCommand({ result: { requests } });
    assert.equal(await cmd({ out }, ['debug', 'requests']), 0);
    const content = fs.readFileSync(out, 'utf8');
    assert.ok(content.includes('/api/item/40'), '--out 应写入全部 40 条（未显式 --limit 时不受默认 25 条限制）');
    assert.ok(!content.includes('已截断'));
    assert.ok(content.includes('请求摘要：匹配 40 / 共 40'));
    const receipt = printed.join('\n');
    assert.match(receipt, /完整请求列表已保存：/);
    assert.ok(receipt.includes(out));
    assert.match(receipt, /40 条/);
    assert.ok(!receipt.includes('/api/item/40'), 'stdout 只给路径/摘要');
    assert.equal(rpcCalls.length, 1);

    // 显式 --limit 时 --out 只写当前页，并在文件里保留续读游标。
    const out2 = path.join(dir, 'page.txt');
    assert.equal(await cmd({ out: out2, limit: '10' }, ['debug', 'requests']), 0);
    const pageContent = fs.readFileSync(out2, 'utf8');
    assert.ok(pageContent.includes('/api/item/10'));
    assert.ok(!pageContent.includes('/api/item/11'));
    assert.ok(pageContent.includes('下一批：bridge debug requests --offset 10'));
    assert.match(printed.join('\n'), /还有 30 条匹配未写入/);

    // 已有文件默认拒绝覆盖；--overwrite 允许。
    const before = rpcCalls.length;
    await assert.rejects(() => cmd({ out }, ['debug', 'requests']), (error) => error instanceof ArgError && /已存在/.test(error.message));
    assert.equal(rpcCalls.length, before + 1);
    assert.equal(await cmd({ out, overwrite: true }, ['debug', 'requests']), 0);
    assert.ok(fs.readFileSync(out, 'utf8').includes('/api/item/40'));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('debug requests --out 坏路径在 RPC 前拒绝；--json --out 给 JSON 收据', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-req-jsonout-'));
  try {
    const requests = makeRequests(40);
    const { cmd, jsonOutputs, rpcCalls } = makeDebugCommand({ result: { requests }, jsonMode: true });
    await assert.rejects(() => cmd({ out: dir }, ['debug', 'requests']), ArgError);
    assert.equal(rpcCalls.length, 0, '坏 --out 不应触达 daemon');

    const out = path.join(dir, 'requests.json');
    assert.equal(await cmd({ out, json: true }, ['debug', 'requests']), 0);
    const receipt = jsonOutputs[0];
    assert.equal(receipt.ok, true);
    assert.equal(receipt.result.path, out);
    assert.equal(receipt.result.returned, 40);
    assert.equal(receipt.result.next_offset, null);
    assert.equal(receipt.result.truncated, false);
    assert.ok(receipt.result.bytes > 0);
    assert.ok(fs.readFileSync(out, 'utf8').includes('/api/item/40'));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('debug requests 空结果/越界 offset 给可读提示', async () => {
  const requests = makeRequests(5);
  const none = makeDebugCommand({ result: { requests } });
  assert.equal(await none.cmd({ filter: 'zzz' }, ['debug', 'requests']), 0);
  assert.match(none.printed.join('\n'), /没有匹配的请求/);
  assert.match(none.printed.join('\n'), /请求摘要：匹配 0 \/ 共 5/);

  const beyond = makeDebugCommand({ result: { requests } });
  assert.equal(await beyond.cmd({ offset: '99' }, ['debug', 'requests']), 0);
  const text = beyond.printed.join('\n');
  assert.match(text, /当前 offset 之后没有更多请求；共 5 条匹配/);
  assert.match(text, /请求摘要：匹配 0 \/ 共 5/);
});

test('人类输出布局：续读游标在表格之前（纯函数）', () => {
  const text = buildDebugRequestsHuman({
    entries: [{ id: 1, method: 'GET', status: 200, durationMs: 3, type: 'fetch', url: '/a' }],
    summary: { matched: 1, total: 1, truncated: false, findings: [], nextSteps: [] },
    cursorLines: ['下一批：bridge debug requests --offset 1'],
  });
  assert.ok(text.startsWith('下一批：bridge debug requests --offset 1'));
  assert.ok(text.indexOf('下一批') < text.indexOf('id'));
});
