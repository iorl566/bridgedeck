// tests/unit/upload-file-url-access.test.mjs —— BSK 0.7 #28：upload 文件 URL 权限预检 + Not allowed 分类。
//
// 用假 cdpSend/execPage/isAllowedFileSchemeAccess 注入，不起真实浏览器：
//   * 权限关闭 → 在解析目标/任何 CDP 之前返回 effect_state:none 的可恢复错误（E_FORBIDDEN，非 E_INTERNAL）；
//   * 预检受 timeoutMs/取消约束，超时/取消 0 次 CDP；
//   * 全部文件带内联 base64 的 input 上传跳过预检（不误伤现有成功路径）；
//   * DOM.setFileInputFiles 的 -32000 与 Input.dispatchDragEvent 的 -32602 "Not allowed" 分类，
//     且不改变既有"非权限错误继续 base64 兜底"的行为；
//   * 默认读 chrome.extension.isAllowedFileSchemeAccess，Firefox/缺 API/抛错 fail-open。
import test from 'node:test';
import assert from 'node:assert/strict';

// 扩展 runtime 顶层会读 chrome；先装最小 stub 再动态导入。
const listener = () => ({ addListener() {}, removeListener() {} });
if (!globalThis.chrome) {
  globalThis.chrome = {
    runtime: {
      onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(),
      sendMessage: async () => ({}), getURL: (p) => 'chrome-extension://stub/' + p, lastError: null,
      getManifest: () => ({ version: '0.1.2' }),
    },
    storage: {
      session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
      local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
      onChanged: listener(),
    },
    alarms: { create: async () => {}, onAlarm: listener() },
    tabs: {
      onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
      query: async () => [], get: async () => ({ id: 1 }),
    },
    debugger: {
      onEvent: listener(), onDetach: listener(), attach: async () => {}, detach: async () => {},
      sendCommand: async () => ({}),
    },
    scripting: { executeScript: async () => [] },
  };
}

const { upload, isFileAccessDenied, FILE_URL_ACCESS_MESSAGE, FILE_URL_ACCESS_RECOVERY } =
  await import('../../extension/src/tools/file-transfer.js');
const { registerCommand, cancelCommand, unregisterCommand } =
  await import('../../extension/src/command-cancel.js');

const FILE_INPUT_DOC = {
  root: {
    nodeId: 1, nodeType: 1, nodeName: 'DOCUMENT', children: [
      { nodeType: 1, nodeName: 'INPUT', attributes: ['type', 'file'], backendNodeId: 99, children: [] },
    ],
  },
};
const NOT_ALLOWED_32000 = new Error('{"code":-32000,"message":"Not allowed"}');
const NOT_ALLOWED_32602 = new Error('{"code":-32602,"message":"Not allowed"}');

function harness(options = {}) {
  const calls = [];
  const pageCalls = [];
  const features = { acquired: [], released: [] };
  let chooserHandler = null;
  const send = async (tabId, method, params) => {
    calls.push({ tabId, method, params });
    if (options.onSend) {
      const result = await options.onSend(method, params, calls);
      if (result !== undefined) return result;
    }
    return {};
  };
  const execPage = async (tabId, name, args) => {
    pageCalls.push({ name, args });
    if (options.onPage) {
      const result = await options.onPage(name, args, pageCalls);
      if (result !== undefined) return result;
    }
    if (name === 'upload-probe') return { tag: 'button', isFileInput: false };
    if (name === 'element-rect') return { x: 20, y: 40, width: 200, height: 60 };
    if (name === 'hit-test') return { state: 'self', occludedBy: null };
    if (name === 'upload' || name === 'upload-first') return { ok: true, names: ['fallback.txt'] };
    return {};
  };
  const deps = {
    cdpSend: send,
    execPage,
    getTab: async () => ({ id: 1 }),
    acquire: async (tabId, feature) => {
      features.acquired.push(feature);
      return { tabId, handlers: new Map() };
    },
    release: async (tabId, feature) => {
      features.released.push(feature);
    },
    onEvent: (state, method, handler) => {
      chooserHandler = handler;
      return () => { chooserHandler = null; };
    },
    sleep: (ms) => new Promise((resolve) => setTimeout(resolve, Math.min(Number(ms) || 0, 5))),
    isAllowedFileSchemeAccess: options.isAllowed === undefined ? async () => true : options.isAllowed,
  };
  return {
    calls,
    pageCalls,
    features,
    deps,
    emitChooser: (event) => { if (chooserHandler) chooserHandler(event); },
  };
}

const sendMethods = (h) => h.calls.map((call) => call.method);
const expectAccessDenied = (error, { reason, phase, mechanism, cdpCode }) => {
  assert.equal(error.code, 'E_FORBIDDEN', '不能落成 E_INTERNAL，也不能是其它码：' + error.code);
  assert.match(error.message, /Allow access to file URLs/);
  assert.equal(error.data.reason, reason);
  assert.equal(error.data.effect_state, 'none');
  assert.equal(error.data.phase, phase);
  assert.equal(error.data.dispatched, false);
  assert.equal(error.data.recovery, FILE_URL_ACCESS_RECOVERY);
  if (mechanism) assert.equal(error.data.mechanism, mechanism);
  if (cdpCode !== undefined) assert.equal(error.data.cdp_code, cdpCode);
  return true;
};

test('isFileAccessDenied：只认 -32000/-32602 的 "Not allowed" 与裸文案', () => {
  assert.equal(isFileAccessDenied(NOT_ALLOWED_32000), true);
  assert.equal(isFileAccessDenied(NOT_ALLOWED_32602), true);
  assert.equal(isFileAccessDenied(new Error('Not allowed')), true);
  assert.equal(isFileAccessDenied(new Error('{"code":-32000,"message":"Other"}')), false);
  assert.equal(isFileAccessDenied(new Error('{"code":-1,"message":"Not allowed"}')), false);
  assert.equal(isFileAccessDenied(new Error('boom')), false);
  assert.equal(isFileAccessDenied(null), false);
  assert.match(FILE_URL_ACCESS_MESSAGE, /Allow access to file URLs/);
  assert.match(FILE_URL_ACCESS_RECOVERY, /chrome:\/\/extensions/);
});

test('预检拒绝（input，只有本地路径）：0 次 CDP / 0 次页面调用，错误可恢复', async () => {
  let accessChecks = 0;
  const h = harness({
    isAllowed: async () => {
      accessChecks += 1;
      return false;
    },
  });
  await assert.rejects(
    upload({ tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], files: [{ name: 'a.txt' }] }, { deps: h.deps }),
    (error) => expectAccessDenied(error, { reason: 'set_file_input_failed', phase: 'preflight' }),
  );
  assert.equal(accessChecks, 1);
  assert.equal(h.calls.length, 0, '权限预检必须发生在任何 CDP 调用之前');
  assert.equal(h.pageCalls.length, 0, '权限预检必须发生在解析目标之前');
  assert.deepEqual(h.features.acquired, []);
});

test('预检拒绝（drop）：0 次 CDP，带 mechanism=drop 与 file_drop_failed', async () => {
  const h = harness({ isAllowed: async () => false });
  await assert.rejects(
    upload({ tabId: 1, mode: 'drop', ref: '@editor', paths: ['C:\\tmp\\a.txt'] }, { deps: h.deps }),
    (error) => expectAccessDenied(error, { reason: 'file_drop_failed', phase: 'preflight', mechanism: 'drop' }),
  );
  assert.equal(h.calls.length, 0);
  assert.equal(h.pageCalls.length, 0);
  assert.deepEqual(h.features.acquired, []);
});

test('预检超时：timeoutMs 约束生效，E_TIMEOUT + effect_state:none，0 次 CDP', async () => {
  const h = harness({ isAllowed: () => new Promise(() => {}) });
  const started = Date.now();
  await assert.rejects(
    upload({ tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], timeoutMs: 25 }, { deps: h.deps }),
    (error) => {
      assert.equal(error.code, 'E_TIMEOUT');
      assert.equal(error.data.reason, 'set_file_input_failed');
      assert.equal(error.data.effect_state, 'none');
      assert.equal(error.data.phase, 'preflight');
      assert.equal(error.data.dispatched, false);
      return true;
    },
  );
  assert.ok(Date.now() - started < 2000, '预检超时不能拖成长等待');
  assert.equal(h.calls.length, 0);
  assert.equal(h.pageCalls.length, 0);
});

test('预检取消：AbortSignal → E_CANCELLED；commandId 取消 → E_CANCELLED，均 0 次 CDP', async () => {
  const controller = new AbortController();
  const h1 = harness({ isAllowed: () => new Promise(() => {}) });
  const pending = upload(
    { tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'] },
    { deps: h1.deps, signal: controller.signal },
  );
  setTimeout(() => controller.abort(), 15);
  await assert.rejects(pending, (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.equal(error.data.phase, 'preflight');
    assert.equal(error.data.effect_state, 'none');
    return true;
  });
  assert.equal(h1.calls.length, 0);
  assert.equal(h1.pageCalls.length, 0);

  const commandId = 'upload-preflight-cancel-cmd';
  registerCommand(commandId);
  const h2 = harness({ isAllowed: () => new Promise(() => {}) });
  const pending2 = upload(
    { tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'] },
    { deps: h2.deps, commandId },
  );
  setTimeout(() => cancelCommand(commandId), 15);
  await assert.rejects(pending2, (error) => {
    assert.equal(error.code, 'E_CANCELLED');
    assert.equal(error.data.phase, 'preflight');
    return true;
  });
  unregisterCommand(commandId);
  assert.equal(h2.calls.length, 0);
  assert.equal(h2.pageCalls.length, 0);
});

test('全部文件带内联 base64 的 input 上传跳过预检（不误伤现有成功路径）', async () => {
  let accessChecks = 0;
  const h = harness({
    isAllowed: async () => {
      accessChecks += 1;
      return false;
    },
    onPage: (name) => {
      if (name === 'upload-probe') return { tag: 'input', isFileInput: true };
      if (name === 'upload') return { ok: true, names: ['a.txt'] };
      return undefined;
    },
  });
  const result = await upload(
    { tabId: 1, ref: '@e1', files: [{ name: 'a.txt', base64: 'aGk=' }], paths: ['C:\\tmp\\a.txt'] },
    { deps: h.deps },
  );
  assert.equal(result.ok, true);
  assert.deepEqual(result.names, ['a.txt']);
  assert.equal(accessChecks, 0, '内联 base64 不需要 file:// 权限，不应调用 isAllowedFileSchemeAccess');
  assert.equal(h.calls.length, 0, '页面内 DataTransfer 赋值不产生 CDP 调用');
  assert.deepEqual(h.pageCalls.map((call) => call.name), ['upload-probe', 'upload']);
});

test('部分文件没有 base64 时仍做预检（并确实调用 isAllowedFileSchemeAccess）', async () => {
  let accessChecks = 0;
  const h = harness({
    isAllowed: async () => {
      accessChecks += 1;
      return false;
    },
  });
  await assert.rejects(
    upload(
      { tabId: 1, ref: '@e1', files: [{ name: 'small.txt', base64: 'aGk=' }, { name: 'big.bin' }], paths: ['C:\\tmp\\a.txt'] },
      { deps: h.deps },
    ),
    (error) => expectAccessDenied(error, { reason: 'set_file_input_failed', phase: 'preflight' }),
  );
  assert.equal(accessChecks, 1);
  assert.equal(h.calls.length, 0);
});

test('默认实现读 chrome.extension.isAllowedFileSchemeAccess：false 拒绝、true 放行、缺 API 放行', async () => {
  const previous = globalThis.chrome.extension;
  const inputTarget = (name) => (name === 'upload-probe' ? { tag: 'input', isFileInput: true } : (name === 'upload' ? { ok: true, names: ['ok.bin'] } : undefined));
  try {
    // false → 预检拒绝
    let extensionCalls = 0;
    globalThis.chrome.extension = {
      isAllowedFileSchemeAccess: async () => {
        extensionCalls += 1;
        return false;
      },
    };
    const denied = harness();
    delete denied.deps.isAllowedFileSchemeAccess;
    await assert.rejects(
      upload({ tabId: 1, ref: '@e1', files: [{ name: 'big.bin' }], paths: ['C:\\tmp\\big.bin'] }, { deps: denied.deps }),
      (error) => expectAccessDenied(error, { reason: 'set_file_input_failed', phase: 'preflight' }),
    );
    assert.equal(extensionCalls, 1, '默认实现必须真的读 chrome.extension.isAllowedFileSchemeAccess');
    assert.equal(denied.calls.length, 0);

    // true → 放行，进入页面内 upload（没有 base64 → 走完预检）
    extensionCalls = 0;
    globalThis.chrome.extension = {
      isAllowedFileSchemeAccess: async () => {
        extensionCalls += 1;
        return true;
      },
    };
    const allowed = harness({ onPage: inputTarget });
    delete allowed.deps.isAllowedFileSchemeAccess;
    const ok = await upload({ tabId: 1, ref: '@e1', files: [{ name: 'ok.bin' }], paths: ['C:\\tmp\\ok.bin'] }, { deps: allowed.deps });
    assert.equal(ok.ok, true);
    assert.equal(extensionCalls, 1);

    // 没有 chrome.extension → fail-open
    delete globalThis.chrome.extension;
    const missing = harness({ onPage: inputTarget });
    delete missing.deps.isAllowedFileSchemeAccess;
    const ok2 = await upload({ tabId: 1, ref: '@e1', files: [{ name: 'ok.bin' }], paths: ['C:\\tmp\\ok.bin'] }, { deps: missing.deps });
    assert.equal(ok2.ok, true);

    // API 抛错 → fail-open
    globalThis.chrome.extension = { isAllowedFileSchemeAccess: async () => { throw new Error('api down'); } };
    const throwing = harness({ onPage: inputTarget });
    delete throwing.deps.isAllowedFileSchemeAccess;
    const ok3 = await upload({ tabId: 1, ref: '@e1', files: [{ name: 'ok.bin' }], paths: ['C:\\tmp\\ok.bin'] }, { deps: throwing.deps });
    assert.equal(ok3.ok, true);
  } finally {
    if (previous === undefined) delete globalThis.chrome.extension;
    else globalThis.chrome.extension = previous;
  }
});

test('chooser 路径 DOM.setFileInputFiles -32000 Not allowed → E_FORBIDDEN/set_files，且仍关闭拦截', async () => {
  const h = harness({
    onSend: (method) => {
      if (method === 'DOM.setFileInputFiles') throw NOT_ALLOWED_32000;
    },
  });
  const pending = upload(
    { tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], timeoutMs: 5000 },
    { deps: h.deps },
  );
  setTimeout(() => h.emitChooser({ backendNodeId: 42 }), 20);
  await assert.rejects(pending, (error) => expectAccessDenied(error, {
    reason: 'set_file_input_failed',
    phase: 'set_files',
    cdpCode: -32000,
  }));
  const closed = h.calls.filter((call) => call.method === 'Page.setInterceptFileChooserDialog' && call.params && call.params.enabled === false);
  assert.equal(closed.length, 1, '权限拒绝也必须幂等关闭文件选择器拦截');
  assert.equal(closed[0].params.cancel, true);
  assert.ok(h.features.released.includes('upload'), '失败也要释放 upload 事务');
});

test('drop 路径 dragEnter -32602 Not allowed → E_FORBIDDEN/file_drop_failed，不再派发后续 drag', async () => {
  const h = harness({
    onSend: (method, params) => {
      if (method === 'Input.dispatchDragEvent' && params && params.type === 'dragEnter') throw NOT_ALLOWED_32602;
    },
  });
  await assert.rejects(
    upload({ tabId: 1, mode: 'drop', ref: '@editor', paths: ['C:\\tmp\\a.txt'], timeoutMs: 5000 }, { deps: h.deps }),
    (error) => expectAccessDenied(error, {
      reason: 'file_drop_failed',
      phase: 'drag_enter',
      mechanism: 'drop',
      cdpCode: -32602,
    }),
  );
  const drags = h.calls.filter((call) => call.method === 'Input.dispatchDragEvent').map((call) => call.params.type);
  assert.deepEqual(drags, ['dragEnter'], 'dragEnter 被拒后不得再发 dragOver/drop');
  assert.deepEqual(h.features.acquired, ['upload-drop']);
  assert.deepEqual(h.features.released, ['upload-drop']);
});

test('input 直接赋路径 -32000 Not allowed → E_FORBIDDEN/set_files；非权限错误仍回落 base64 兜底', async () => {
  const denied = harness({
    onSend: (method) => {
      if (method === 'DOM.getDocument') return FILE_INPUT_DOC;
      if (method === 'DOM.setFileInputFiles') throw NOT_ALLOWED_32000;
    },
    onPage: (name) => (name === 'upload-probe' ? { tag: 'input', isFileInput: true } : undefined),
  });
  await assert.rejects(
    upload({ tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], timeoutMs: 5000 }, { deps: denied.deps }),
    (error) => expectAccessDenied(error, {
      reason: 'set_file_input_failed',
      phase: 'set_files',
      cdpCode: -32000,
    }),
  );
  assert.ok(!denied.pageCalls.some((call) => call.name === 'upload'), '没有 base64 可兜底时不应退回页面内空赋值');
  assert.ok(denied.features.released.includes('upload'));

  // 非权限错误（旧行为）：继续回退到页面内 base64 赋值。
  const fallback = harness({
    onSend: (method) => {
      if (method === 'DOM.getDocument') return FILE_INPUT_DOC;
      if (method === 'DOM.setFileInputFiles') throw new Error('boom');
    },
    onPage: (name) => {
      if (name === 'upload-probe') return { tag: 'input', isFileInput: true };
      if (name === 'upload') return { ok: true, names: ['fallback.txt'] };
      return undefined;
    },
  });
  const result = await upload({ tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], timeoutMs: 5000 }, { deps: fallback.deps });
  assert.equal(result.ok, true);
  assert.ok(fallback.pageCalls.some((call) => call.name === 'upload'), '非权限错误应保留旧的回退路径');
});

test('chooser 未出现时隐藏 input 兜底 -32000：有 base64 继续兜底成功；无 base64 返回可操作错误', async () => {
  // 有 base64：预检跳过；隐藏 input 赋值被拒后走 upload-first 成功。
  const withBase64 = harness({
    onSend: (method) => {
      if (method === 'DOM.getDocument') return FILE_INPUT_DOC;
      if (method === 'DOM.setFileInputFiles') throw NOT_ALLOWED_32000;
    },
    onPage: (name) => {
      if (name === 'upload-probe') return { tag: 'button', isFileInput: false };
      if (name === 'upload-first') return { ok: true, names: ['a.txt'] };
      return undefined;
    },
  });
  const ok = await upload(
    { tabId: 1, ref: '@e1', files: [{ name: 'a.txt', base64: 'aGk=' }], paths: ['C:\\tmp\\a.txt'], timeoutMs: 120 },
    { deps: withBase64.deps },
  );
  assert.equal(ok.ok, true);
  assert.equal(ok.via, 'hidden-input');
  assert.deepEqual(ok.names, ['a.txt']);

  // 无 base64：隐藏 input 兜底被拒后没有可用兜底 → 直接返回权限错误（不是 E_NO_FILE_CHOOSER）。
  const noBase64 = harness({
    onSend: (method) => {
      if (method === 'DOM.getDocument') return FILE_INPUT_DOC;
      if (method === 'DOM.setFileInputFiles') throw NOT_ALLOWED_32000;
    },
    onPage: (name) => {
      if (name === 'upload-probe') return { tag: 'button', isFileInput: false };
      return undefined;
    },
  });
  await assert.rejects(
    upload({ tabId: 1, ref: '@e1', paths: ['C:\\tmp\\a.txt'], timeoutMs: 120 }, { deps: noBase64.deps }),
    (error) => expectAccessDenied(error, {
      reason: 'set_file_input_failed',
      phase: 'set_files',
      cdpCode: -32000,
    }),
  );
});
