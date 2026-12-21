// tests/unit/mock-cors.test.mjs —— BSK 0.7 #18：debug mock 跨域 CORS / preflight。
//
// 两部分：
//   1) 纯函数（network-rule-eval.js）：mock/预检响应头、预检识别、Fetch 路径的方法/资源类型过滤；
//   2) rules.js 运行时：用最小 chrome stub 捕获 Fetch.requestPaused 事件，验证
//      - 跨域 fulfill：预检由规则回 204 且不计 hit；实际请求 200/201 带 ACAO/credentials/expose；
//      - modify：预检交给真实端点（continueRequest，不计 hit），实际请求才改头；
//      - requestMethods：GET 不命中 POST 规则；
//      - block 规则在 Fetch 路径也能答预检（DNR 仍负责实际请求）。
import test from 'node:test';
import assert from 'node:assert/strict';
import {
  fetchResourceTypeTokens,
  headerValue,
  mockCorsHeaders,
  preflightCorsHeaders,
  preflightMethod,
  ruleMatchesRequest,
} from '../../extension/src/lib/network-rule-eval.js';

const ORIGIN = 'http://127.0.0.1:4100';
const CROSS = 'http://localhost:4100';

// ---------------------------------------------------------------- 纯函数

test('headerValue：对象/数组头都大小写不敏感，缺失返回 undefined', () => {
  assert.equal(headerValue({ Origin: ORIGIN, 'X-Test': '1' }, 'origin'), ORIGIN);
  assert.equal(headerValue({ 'x-test': '1' }, 'X-Test'), '1');
  assert.equal(headerValue([{ name: 'Access-Control-Request-Method', value: 'POST' }], 'access-control-request-method'), 'POST');
  assert.equal(headerValue(null, 'origin'), undefined);
  assert.equal(headerValue({ origin: '' }, 'origin'), '');
});

test('preflightMethod：仅 OPTIONS + Access-Control-Request-Method 才算预检', () => {
  assert.equal(preflightMethod({ method: 'OPTIONS', headers: { 'access-control-request-method': 'post' } }), 'POST');
  assert.equal(preflightMethod({ method: 'options', headers: { 'Access-Control-Request-Method': 'Delete' } }), 'DELETE');
  assert.equal(preflightMethod({ method: 'OPTIONS', headers: {} }), null);
  assert.equal(preflightMethod({ method: 'OPTIONS', headers: { 'access-control-request-method': '  ' } }), null);
  assert.equal(preflightMethod({ method: 'POST', headers: { 'access-control-request-method': 'POST' } }), null);
  assert.equal(preflightMethod(null), null);
});

test('mockCorsHeaders：跨域补 origin/credentials/expose；同源/无 Origin/规则自带 ACAO 不补', () => {
  const cross = mockCorsHeaders(
    { url: `${CROSS}/api/x`, headers: { Origin: ORIGIN } },
    { 'content-type': 'application/json', 'x-mock': 'yes' },
  );
  assert.deepEqual(cross, {
    'access-control-allow-origin': ORIGIN,
    'access-control-allow-credentials': 'true',
    'access-control-expose-headers': 'content-type, x-mock',
  });
  // 规则自己设置 ACAO（任意大小写）→ 完全让位，不自动补/覆盖。
  assert.deepEqual(
    mockCorsHeaders({ url: `${CROSS}/api/x`, headers: { origin: ORIGIN } }, { 'Access-Control-Allow-Origin': '*' }),
    {},
  );
  // 同源 / 无 Origin / 非法 URL → 不补。
  assert.deepEqual(mockCorsHeaders({ url: `${ORIGIN}/api/x`, headers: { origin: ORIGIN } }, { 'content-type': 'text/plain' }), {});
  assert.deepEqual(mockCorsHeaders({ url: `${CROSS}/api/x`, headers: {} }, { 'content-type': 'text/plain' }), {});
  assert.deepEqual(mockCorsHeaders({ url: 'not a url', headers: { origin: ORIGIN } }, { 'content-type': 'text/plain' }), {});
  // 暴露头里不含 access-control-*（避免把 CORS 控制头暴露成业务头）。
  const onlyCors = mockCorsHeaders({ url: `${CROSS}/api/x`, headers: { Origin: ORIGIN } }, { 'access-control-allow-headers': 'x' });
  assert.equal(onlyCors['access-control-expose-headers'], undefined);
});

test('preflightCorsHeaders：回显 origin/method/request-headers，max-age=0', () => {
  const headers = preflightCorsHeaders({
    url: `${CROSS}/api/x`,
    headers: {
      Origin: ORIGIN,
      'Access-Control-Request-Method': 'POST',
      'Access-Control-Request-Headers': 'content-type, x-trace',
    },
  }, 'POST');
  assert.deepEqual(headers, [
    { name: 'access-control-allow-origin', value: ORIGIN },
    { name: 'access-control-allow-credentials', value: 'true' },
    { name: 'access-control-allow-methods', value: 'POST' },
    { name: 'access-control-allow-headers', value: 'content-type, x-trace' },
    { name: 'access-control-max-age', value: '0' },
  ]);
  // 没有 Origin/Request-Headers 时的兜底：* 且不发明 allow-headers。
  const bare = preflightCorsHeaders({ url: `${CROSS}/api/x`, headers: {} }, 'get');
  assert.deepEqual(bare, [
    { name: 'access-control-allow-origin', value: '*' },
    { name: 'access-control-allow-credentials', value: 'true' },
    { name: 'access-control-allow-methods', value: 'GET' },
    { name: 'access-control-max-age', value: '0' },
  ]);
});

test('fetchResourceTypeTokens：XHR/Fetch → xmlhttprequest，Document → main/sub_frame', () => {
  assert.deepEqual(fetchResourceTypeTokens('XHR'), ['xmlhttprequest']);
  assert.deepEqual(fetchResourceTypeTokens('Fetch'), ['xmlhttprequest']);
  assert.deepEqual(fetchResourceTypeTokens(''), ['xmlhttprequest']);
  assert.deepEqual(fetchResourceTypeTokens('Document'), ['main_frame', 'sub_frame']);
  assert.deepEqual(fetchResourceTypeTokens('Script'), ['script']);
  assert.deepEqual(fetchResourceTypeTokens('Image'), ['image']);
  assert.deepEqual(fetchResourceTypeTokens('Weird'), ['other']);
});

test('ruleMatchesRequest：URL + requestMethods + resourceTypes 过滤；preflight 用被请求方法', () => {
  const postOnly = { urlPattern: '*/cross*', action: 'fulfill', requestMethods: ['post'], matcher: /^.*cross.*$/i };
  const req = (method) => ({ url: `${CROSS}/cross`, method });
  assert.equal(ruleMatchesRequest(postOnly, req('POST')).matched, true);
  assert.equal(ruleMatchesRequest(postOnly, req('GET')).matched, false);
  assert.equal(ruleMatchesRequest(postOnly, req('GET')).reason, 'request-method');
  // 预检：OPTIONS 本身不是规则方法，但 Access-Control-Request-Method=POST 命中。
  assert.equal(ruleMatchesRequest(postOnly, { url: `${CROSS}/cross`, method: 'OPTIONS' }, { requestedMethod: 'POST' }).matched, true);
  assert.equal(ruleMatchesRequest(postOnly, { url: `${CROSS}/cross`, method: 'OPTIONS' }, { requestedMethod: 'GET' }).matched, false);
  // 资源类型：只给 Fetch/XHR 的规则不碰 script。
  const xhrOnly = { urlPattern: '*/cross*', action: 'fulfill', resourceTypes: ['xmlhttprequest'] };
  assert.equal(ruleMatchesRequest(xhrOnly, { url: `${CROSS}/cross`, method: 'GET' }, { resourceType: 'XHR' }).matched, true);
  assert.equal(ruleMatchesRequest(xhrOnly, { url: `${CROSS}/cross`, method: 'GET' }, { resourceType: 'Script' }).matched, false);
  assert.equal(ruleMatchesRequest(xhrOnly, { url: `${CROSS}/cross`, method: 'GET' }, { resourceType: 'Script' }).reason, 'resource-type');
  // excludedResourceTypes 生效；未知 Fetch 类型按 other 处理。
  const noOther = { urlPattern: '*/cross*', action: 'fulfill', excludedResourceTypes: ['other'] };
  assert.equal(ruleMatchesRequest(noOther, { url: `${CROSS}/cross`, method: 'GET' }, { resourceType: 'Weird' }).matched, false);
  // 未配置方法/资源类型：只看 URL（旧行为）。
  assert.equal(ruleMatchesRequest({ urlPattern: '*/cross*', action: 'fulfill' }, { url: `${CROSS}/cross`, method: 'GET' }).matched, true);
  assert.equal(ruleMatchesRequest({ urlPattern: '*/cross*', action: 'fulfill' }, { url: `${CROSS}/other`, method: 'GET' }).matched, false);
  // 禁用规则不命中。
  assert.equal(ruleMatchesRequest({ urlPattern: '*', action: 'fulfill', enabled: false }, { url: `${CROSS}/cross` }).matched, false);
});

// ---------------------------------------------------------------- rules.js 运行时

const calls = [];
const injected = [];
let eventListener = null;
const storage = new Map();
globalThis.chrome = {
  storage: {
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    local: {
      get: async (key) => {
        if (key == null) return Object.fromEntries(storage);
        return storage.has(key) ? { [key]: storage.get(key) } : {};
      },
      set: async (values) => {
        for (const [key, value] of Object.entries(values || {})) storage.set(key, value);
      },
      remove: async (key) => {
        storage.delete(key);
      },
    },
  },
  scripting: {
    executeScript: async ({ func, args }) => {
      injected.push({ func, args: JSON.parse(JSON.stringify(args || [])) });
      return [];
    },
  },
  debugger: {
    attach: async () => {},
    detach: async () => {},
    sendCommand: async (target, method, params) => {
      calls.push({ method, params: JSON.parse(JSON.stringify(params || {})) });
      return {};
    },
    onEvent: {
      addListener: (fn) => {
        eventListener = fn;
      },
      removeListener: () => {},
    },
    onDetach: { addListener: () => {}, removeListener: () => {} },
  },
  declarativeNetRequest: { updateSessionRules: async () => ({}) },
  tabs: { get: async (tabId) => ({ id: tabId, url: 'about:blank' }) },
};

const rules = await import('../../extension/src/rules.js');

/** 等异步 Fetch 处理器把 CDP 调用写进 calls。 */
async function waitFor(predicate, label = 'condition') {
  const started = Date.now();
  while (Date.now() - started < 2000) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error('等待超时：' + label + '；calls=' + JSON.stringify(calls.map((call) => call.method)));
}

function emitPaused(tabId, event) {
  assert.ok(eventListener, 'chrome.debugger.onEvent 监听器未注册');
  eventListener({ tabId }, 'Fetch.requestPaused', event);
}

function headerOf(call, name) {
  const hit = (call.params.responseHeaders || []).find((item) => item.name.toLowerCase() === name);
  return hit ? hit.value : undefined;
}

const requestHeaders = (extra = {}) => ({ Origin: ORIGIN, ...extra });

test('跨域 fulfill：预检 204 不计 hit，实际请求 201 带 CORS 头且只计 1 次', async () => {
  const tabId = 91_001;
  calls.length = 0;
  const added = await rules.ruleAdd({
    tabId,
    rule: {
      urlPattern: '*/cross*',
      action: 'fulfill',
      status: 201,
      headers: { 'content-type': 'application/json', 'x-mock': 'yes' },
      body: '{"source":"cross-mock"}',
    },
  });
  assert.equal(added.ok, true);
  calls.length = 0;

  // 预检：OPTIONS + Access-Control-Request-Method: POST。
  emitPaused(tabId, {
    requestId: 'pre-1',
    resourceType: 'XHR',
    request: {
      url: `${CROSS}/cross`,
      method: 'OPTIONS',
      headers: requestHeaders({
        'Access-Control-Request-Method': 'POST',
        'Access-Control-Request-Headers': 'content-type, x-trace',
      }),
    },
  });
  await waitFor(() => calls.length === 1, '预检应答');
  assert.equal(calls[0].method, 'Fetch.fulfillRequest');
  assert.equal(calls[0].params.responseCode, 204);
  assert.equal(calls[0].params.body, '');
  assert.equal(headerOf(calls[0], 'access-control-allow-origin'), ORIGIN);
  assert.equal(headerOf(calls[0], 'access-control-allow-methods'), 'POST');
  assert.equal(headerOf(calls[0], 'access-control-allow-headers'), 'content-type, x-trace');
  assert.equal(headerOf(calls[0], 'access-control-max-age'), '0');
  let listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 0, '预检不能算 hit');

  // 实际请求：POST → 201 + CORS 头 + JSON body。
  emitPaused(tabId, {
    requestId: 'req-1',
    resourceType: 'XHR',
    request: { url: `${CROSS}/cross`, method: 'POST', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 2, '实际请求 mock');
  const fulfilled = calls[1];
  assert.equal(fulfilled.method, 'Fetch.fulfillRequest');
  assert.equal(fulfilled.params.responseCode, 201);
  assert.equal(headerOf(fulfilled, 'access-control-allow-origin'), ORIGIN);
  assert.equal(headerOf(fulfilled, 'access-control-allow-credentials'), 'true');
  assert.match(headerOf(fulfilled, 'access-control-expose-headers'), /content-type/);
  assert.match(headerOf(fulfilled, 'access-control-expose-headers'), /x-mock/);
  assert.equal(headerOf(fulfilled, 'x-mock'), 'yes');
  assert.equal(Buffer.from(fulfilled.params.body, 'base64').toString('utf8'), '{"source":"cross-mock"}');
  listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 1, '只有实际请求计数');
  await rules.ruleClear({ tabId });
});

test('同源 mock 不补 CORS 头；规则自带 ACAO 时不覆盖；HEAD 空 body', async () => {
  const tabId = 91_002;
  await rules.ruleAdd({ tabId, rule: { urlPattern: '*/same*', action: 'fulfill', status: 200, body: 'ok', headers: { 'content-type': 'text/plain' } } });
  calls.length = 0;
  emitPaused(tabId, {
    requestId: 's-1',
    resourceType: 'XHR',
    request: { url: `${ORIGIN}/same`, method: 'GET', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 1, '同源 mock');
  assert.equal(headerOf(calls[0], 'access-control-allow-origin'), undefined);
  assert.equal(headerOf(calls[0], 'x-other'), undefined);
  await rules.ruleClear({ tabId });

  await rules.ruleAdd({
    tabId,
    rule: { urlPattern: '*/own*', action: 'fulfill', status: 200, body: 'ok', headers: { 'Access-Control-Allow-Origin': 'https://other.test', 'x-mock': '1' } },
  });
  calls.length = 0;
  emitPaused(tabId, {
    requestId: 's-2',
    resourceType: 'XHR',
    request: { url: `${CROSS}/own`, method: 'HEAD', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 1, '自定义 ACAO');
  assert.equal(headerOf(calls[0], 'access-control-allow-origin'), 'https://other.test');
  assert.equal(headerOf(calls[0], 'access-control-allow-credentials'), undefined);
  assert.equal(calls[0].params.body, '', 'HEAD 响应不应带 body');
  await rules.ruleClear({ tabId });
});

test('modify：预检 continueRequest 且不计 hit，实际请求才改头', async () => {
  const tabId = 91_003;
  await rules.ruleAdd({
    tabId,
    rule: { urlPattern: '*/mod*', action: 'modify', headers: { 'x-test': 'changed' } },
  });
  calls.length = 0;
  emitPaused(tabId, {
    requestId: 'm-pre',
    resourceType: 'XHR',
    request: {
      url: `${CROSS}/mod`,
      method: 'OPTIONS',
      headers: requestHeaders({ 'Access-Control-Request-Method': 'POST' }),
    },
  });
  await waitFor(() => calls.length === 1, 'modify 预检放行');
  assert.equal(calls[0].method, 'Fetch.continueRequest');
  assert.equal(calls[0].params.requestId, 'm-pre');
  assert.equal(calls[0].params.headers, undefined, '预检不应被规则改写');
  let listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 0);

  emitPaused(tabId, {
    requestId: 'm-req',
    resourceType: 'XHR',
    request: { url: `${CROSS}/mod`, method: 'POST', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 2, 'modify 实际请求');
  assert.equal(calls[1].method, 'Fetch.continueRequest');
  assert.deepEqual(calls[1].params.headers, [{ name: 'x-test', value: 'changed' }]);
  listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 1);
  await rules.ruleClear({ tabId });
});

test('requestMethods：POST 规则不命中 GET；预检按 Access-Control-Request-Method 判定', async () => {
  const tabId = 91_004;
  await rules.ruleAdd({
    tabId,
    rule: { urlPattern: '*/onlypost*', action: 'fulfill', status: 200, body: 'post-ok', requestMethods: ['POST'] },
  });
  calls.length = 0;
  // GET 不命中 → continueRequest；规则 hit 保持 0。
  emitPaused(tabId, {
    requestId: 'g-1',
    resourceType: 'XHR',
    request: { url: `${CROSS}/onlypost`, method: 'GET', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 1, 'GET 放行');
  assert.equal(calls[0].method, 'Fetch.continueRequest');
  let listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 0);

  // 预检 ACRM=POST → 规则 204。
  emitPaused(tabId, {
    requestId: 'g-pre',
    resourceType: 'XHR',
    request: {
      url: `${CROSS}/onlypost`,
      method: 'OPTIONS',
      headers: requestHeaders({ 'Access-Control-Request-Method': 'POST' }),
    },
  });
  await waitFor(() => calls.length === 2, 'POST 预检');
  assert.equal(calls[1].method, 'Fetch.fulfillRequest');
  assert.equal(calls[1].params.responseCode, 204);
  listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 0, '预检不计 hit');

  // 预检 ACRM=GET → 不命中规则 → continueRequest。
  emitPaused(tabId, {
    requestId: 'g-pre2',
    resourceType: 'XHR',
    request: {
      url: `${CROSS}/onlypost`,
      method: 'OPTIONS',
      headers: requestHeaders({ 'Access-Control-Request-Method': 'GET' }),
    },
  });
  await waitFor(() => calls.length === 3, 'GET 预检放行');
  assert.equal(calls[2].method, 'Fetch.continueRequest');

  // 实际 POST → fulfill + hit 1。
  emitPaused(tabId, {
    requestId: 'g-2',
    resourceType: 'XHR',
    request: { url: `${CROSS}/onlypost`, method: 'POST', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 4, 'POST 命中');
  assert.equal(calls[3].method, 'Fetch.fulfillRequest');
  listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules[0].hits, 1);
  await rules.ruleClear({ tabId });
});

test('页面内 fetch hook：requestMethods 过滤（POST 规则不拦 GET）', async () => {
  const tabId = 91_006;
  injected.length = 0;
  await rules.ruleAdd({
    tabId,
    rule: { urlPattern: '*/hooked*', action: 'fulfill', status: 202, body: 'mocked', requestMethods: ['POST'] },
  });
  const hook = injected[injected.length - 1];
  assert.ok(hook && typeof hook.func === 'function', 'rule_add 必须注入页面 hook');
  const originalCalls = [];
  const fakeWindow = {
    __bbRules: [],
    fetch: async (...args) => {
      originalCalls.push(args);
      return { original: true };
    },
    XMLHttpRequest: function FakeXhr() {},
  };
  const hadWindow = Object.prototype.hasOwnProperty.call(globalThis, 'window');
  const previousWindow = globalThis.window;
  globalThis.window = fakeWindow;
  try {
    hook.func(...hook.args);
    const getResult = await fakeWindow.fetch('http://localhost:4100/hooked', { method: 'GET' });
    assert.deepEqual(getResult, { original: true }, 'GET 不应被 POST 规则拦截');
    assert.equal(originalCalls.length, 1);
    const postResult = await fakeWindow.fetch('http://localhost:4100/hooked', { method: 'POST' });
    assert.equal(postResult.status, 202);
    assert.equal(await postResult.text(), 'mocked');
    assert.equal(originalCalls.length, 1, '命中规则后不应再发真实请求');
  } finally {
    if (hadWindow) globalThis.window = previousWindow;
    else delete globalThis.window;
    await rules.ruleClear({ tabId });
  }
});

test('block 规则在 Fetch 路径也能答预检（204，不计 hit）；实际请求仍交给 DNR', async () => {
  const tabId = 91_005;
  // 先加一条 modify 规则让 Fetch 路径启用（block 本身走 DNR）。
  await rules.ruleAdd({ tabId, rule: { urlPattern: '*/other*', action: 'modify', headers: { 'x-keep': '1' } } });
  await rules.ruleAdd({ tabId, rule: { urlPattern: '*/blocked*', action: 'block' } });
  calls.length = 0;
  emitPaused(tabId, {
    requestId: 'b-pre',
    resourceType: 'XHR',
    request: {
      url: `${CROSS}/blocked`,
      method: 'OPTIONS',
      headers: requestHeaders({ 'Access-Control-Request-Method': 'POST' }),
    },
  });
  await waitFor(() => calls.length === 1, 'block 预检');
  assert.equal(calls[0].method, 'Fetch.fulfillRequest');
  assert.equal(calls[0].params.responseCode, 204);
  assert.equal(headerOf(calls[0], 'access-control-allow-origin'), ORIGIN);
  const listed = await rules.ruleList({ tabId });
  assert.equal(listed.rules.find((item) => item.action === 'block').hits, 0, 'block 预检不计 hit');
  // 实际请求：Fetch 路径不处理 block（交给 DNR），直接放行。
  emitPaused(tabId, {
    requestId: 'b-req',
    resourceType: 'XHR',
    request: { url: `${CROSS}/blocked`, method: 'POST', headers: requestHeaders() },
  });
  await waitFor(() => calls.length === 2, 'block 实际请求放行');
  assert.equal(calls[1].method, 'Fetch.continueRequest');
  await rules.ruleClear({ tabId });
});
