// src/dialogs.js —— 原生对话框拦截（chrome.debugger / Page.javascriptDialogOpening）
import { bridgeError } from './errors.js';
import { acquire, onEvent, release, send } from './debugger.js';
import { log } from './log.js';
import { bidiSend, findBidiContextForTab, isFirefoxBidiConnected, onBidiEvent } from './firefox-bidi.js';

// Enhanced Mode：BiDi browsingContext.userPromptOpened（beforeunload 等原生对话框）。
const bidiContextTabs = new Map(); // browsingContext -> tabId
const bidiDialogState = { seq: 0 };
const bidiOrphanDialogs = [];

async function resolveBidiTab(context) {
  const cached = bidiContextTabs.get(context);
  if (cached != null) return cached;
  try {
    const tree = await bidiSend('browsingContext.getTree', { maxDepth: 0 });
    const found = (tree && tree.contexts || []).find((item) => item.context === context);
    const url = found && found.url ? String(found.url).replace(/#.*$/, '').replace(/\/$/, '') : '';
    if (!url) return null;
    const tabs = await chrome.tabs.query({});
    const tab = tabs.find((item) => item && String(item.url || '').replace(/#.*$/, '').replace(/\/$/, '') === url);
    if (tab && Number.isInteger(tab.id)) {
      bidiContextTabs.set(context, tab.id);
      return tab.id;
    }
  } catch {
    // 忽略
  }
  return null;
}

async function handleBidiPrompt(params = {}) {
  const context = params.context;
  if (!context) return;
  const rawType = String(params.type || 'alert');
  const type = rawType === 'beforeunload' ? 'beforeUnload' : rawType;
  const tabId = await resolveBidiTab(context);
  const state = tabId != null ? runtime.get(tabId) : null;
  const policy = (state && state.policy) || DEFAULT_POLICY;
  const accept = policy[type] === 'accept';
  const promptedText = typeof params.defaultValue === 'string' ? params.defaultValue : undefined;
  const payload = { context, accept };
  if (accept && type === 'prompt') payload.userText = String(policy.promptText || '');
  let handled = false;
  let handleError = '';
  try {
    await bidiSend('browsingContext.handleUserPrompt', payload);
    handled = true;
  } catch (error) {
    handleError = String((error && error.message) || error || 'handleUserPrompt failed');
    log('BiDi 处理原生对话框失败：' + handleError);
  }
  const entry = {
    id: 'bidi-' + (++bidiDialogState.seq),
    type,
    message: String(params.message == null ? '' : params.message),
    action: handled ? (accept ? 'accept' : 'dismiss') : 'failed',
    at: Date.now(),
    auto: true,
    context,
    ...(promptedText !== undefined ? { defaultPrompt: promptedText } : {}),
    ...(type === 'prompt' ? { promptText: accept ? String(policy.promptText || '') : null } : {}),
    ...(handleError ? { error: handleError } : {}),
  };
  if (state) {
    state.dialogs = Array.isArray(state.dialogs) ? state.dialogs : [];
    state.dialogs.push(entry);
    if (state.dialogs.length > 200) state.dialogs.shift();
  } else {
    bidiOrphanDialogs.push(entry);
    if (bidiOrphanDialogs.length > 200) bidiOrphanDialogs.shift();
  }
}

onBidiEvent('browsingContext.userPromptOpened', (params) => {
  void handleBidiPrompt(params).catch((error) => log('BiDi 对话框事件异常：' + ((error && error.message) || error)));
});

const DEFAULT_POLICY = {
  alert: 'dismiss',
  confirm: 'dismiss',
  prompt: 'dismiss',
  beforeUnload: 'dismiss',
  promptText: '',
  queue: false,
};

// Firefox 标准模式：没有 chrome.debugger，用页面 MAIN world 的 alert/confirm/prompt hook 自动按策略处理并记录。
function firefoxDialogFallback() {
  return typeof chrome !== 'undefined' && typeof chrome.debugger === 'undefined';
}

function firefoxDialogHook(policy) {
  if (globalThis.__BB_DIALOG_HOOK__) {
    globalThis.__BB_DIALOG_HOOK__.policy = policy || {};
    return;
  }
  const store = Array.isArray(globalThis.__BB_DIALOGS__) ? globalThis.__BB_DIALOGS__ : (globalThis.__BB_DIALOGS__ = []);
  const state = {
    policy: policy || {},
    seq: store.length,
    original: { alert: window.alert, confirm: window.confirm, prompt: window.prompt },
  };
  globalThis.__BB_DIALOG_HOOK__ = state;
  const record = (type, message, defaultPrompt) => {
    state.seq += 1;
    const p = state.policy || {};
    const accept = p[type] === 'accept';
    const entry = {
      id: 'ff-' + state.seq,
      type,
      message: String(message == null ? '' : message),
      action: accept ? 'accept' : 'dismiss',
      at: Date.now(),
      auto: true,
    };
    if (defaultPrompt !== undefined) entry.defaultPrompt = String(defaultPrompt);
    if (type === 'prompt') entry.promptText = accept ? String(p.promptText || '') : null;
    store.push(entry);
    if (store.length > 200) store.shift();
    return entry;
  };
  window.alert = function alert(message) {
    record('alert', message);
  };
  window.confirm = function confirm(message) {
    return record('confirm', message).action === 'accept';
  };
  window.prompt = function prompt(message, defaultValue) {
    const entry = record('prompt', message, defaultValue);
    return entry.action === 'accept' ? String(entry.promptText == null ? '' : entry.promptText) : null;
  };
}

function firefoxReadDialogs() {
  return Array.isArray(globalThis.__BB_DIALOGS__) ? globalThis.__BB_DIALOGS__ : [];
}

function firefoxResolveDialog(id, accept, promptText) {
  const list = Array.isArray(globalThis.__BB_DIALOGS__) ? globalThis.__BB_DIALOGS__ : [];
  const entry = list.find((item) => item && item.id === id);
  if (!entry) return { ok: false, error: 'not found' };
  entry.action = accept ? 'accept' : 'dismiss';
  if (entry.type === 'prompt') entry.promptText = accept ? String(promptText || '') : null;
  entry.resolvedAt = Date.now();
  return { ok: true, id: entry.id, action: entry.action };
}

function firefoxRestoreDialogHook() {
  const state = globalThis.__BB_DIALOG_HOOK__;
  if (state && state.original) {
    window.alert = state.original.alert;
    window.confirm = state.original.confirm;
    window.prompt = state.original.prompt;
  }
  delete globalThis.__BB_DIALOG_HOOK__;
}

async function installFirefoxDialogHook(tabId, policy) {
  try {
    await chrome.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      world: 'MAIN',
      func: firefoxDialogHook,
      args: [policy || {}],
    });
    return true;
  } catch (error) {
    log('Firefox 对话框 hook 注入失败 tab=' + tabId + '：' + ((error && error.message) || error));
    return false;
  }
}

async function readFirefoxDialogs(tabId) {
  try {
    const result = await chrome.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      world: 'MAIN',
      func: firefoxReadDialogs,
    });
    const first = Array.isArray(result) ? result[0] : null;
    return Array.isArray(first && first.result) ? first.result : [];
  } catch {
    return [];
  }
}

try {
  chrome.webNavigation?.onCommitted?.addListener((details) => {
    if (!firefoxDialogFallback() || !details || details.frameId !== 0) return;
    const state = runtime.get(details.tabId);
    if (!state || !state.installed) return;
    void installFirefoxDialogHook(details.tabId, state.policy);
  });
} catch {
  // 测试环境可能没有 webNavigation
}

const QUEUE_TIMEOUT_MS = 60000;
const runtime = new Map(); // tabId -> { policy, dialogs: [], pending, installed }
const openedListeners = new Map(); // tabId -> Set<fn>
let dialogSeq = 0;

function normalizePolicy(raw) {
  const input = raw && typeof raw === 'object' ? raw : {};
  const pick = (key) => (input[key] === 'accept' ? 'accept' : input[key] === 'dismiss' ? 'dismiss' : DEFAULT_POLICY[key]);
  return {
    alert: pick('alert'),
    confirm: pick('confirm'),
    prompt: pick('prompt'),
    beforeUnload: pick('beforeUnload'),
    promptText: typeof input.promptText === 'string' ? input.promptText : '',
    queue: input.queue === true,
  };
}

function requireTabId(params) {
  if (!params || !Number.isInteger(params.tabId)) {
    throw bridgeError('E_BAD_ARG', '缺少 tabId（由 daemon 注入）');
  }
  return params.tabId;
}

async function answerDialog(tabId, accept, promptText) {
  const params = accept
    ? { accept: true, promptText: typeof promptText === 'string' ? promptText : '' }
    : { accept: false };
  await send(tabId, 'Page.handleJavaScriptDialog', params);
}

/** 订阅"该 tab 打开了原生对话框"。返回取消函数。 */
export function onDialogOpened(tabId, callback) {
  let set = openedListeners.get(tabId);
  if (!set) {
    set = new Set();
    openedListeners.set(tabId, set);
  }
  set.add(callback);
  return () => {
    const current = openedListeners.get(tabId);
    if (!current) return;
    current.delete(callback);
    if (!current.size) openedListeners.delete(tabId);
  };
}

function notifyOpened(tabId, dialog) {
  const set = openedListeners.get(tabId);
  if (!set) return;
  for (const callback of [...set]) {
    try {
      callback({ id: dialog.id, type: dialog.type, message: dialog.message, defaultPrompt: dialog.defaultPrompt });
    } catch (error) {
      log('对话框监听回调异常', error && error.message);
    }
  }
}

/** 该 tab 当前挂起的对话框（没有则 null）。 */
export function pendingDialog(tabId) {
  const state = runtime.get(tabId);
  if (!state || !state.pending) return null;
  return {
    id: state.pending.dialog.id,
    type: state.pending.dialog.type,
    message: state.pending.dialog.message,
    defaultPrompt: state.pending.dialog.defaultPrompt,
  };
}

async function handleOpening(tabId, event) {
  const state = runtime.get(tabId);
  if (!state) return;
  dialogSeq += 1;
  const dialog = {
    id: dialogSeq,
    type: event.type,
    message: event.message || '',
    defaultPrompt: event.defaultPrompt || '',
    at: Date.now(),
    action: null,
    pending: false,
  };
  state.dialogs.push(dialog);
  if (state.dialogs.length > 50) state.dialogs.shift();

  if (state.policy.queue === true) {
    dialog.pending = true;
    const pending = { dialog, timer: null };
    state.pending = pending;
 // 队列模式下最多挂 60s，超时自动 dismiss，避免页面永久卡死
    pending.timer = setTimeout(async () => {
      if (state.pending !== pending) return;
      state.pending = null;
      dialog.pending = false;
      dialog.action = 'timeout-dismiss';
      try {
        await answerDialog(tabId, false, '');
      } catch (error) {
        log('对话框超时自动关闭失败', error && error.message);
      }
    }, QUEUE_TIMEOUT_MS);
    log('对话框已挂起 id=' + dialog.id + ' type=' + dialog.type + '（等待 dialog handle）');
    notifyOpened(tabId, dialog);
    return;
  }

  const accept = state.policy[event.type] === 'accept';
  dialog.action = accept ? 'accept' : 'dismiss';
  try {
    await answerDialog(tabId, accept, state.policy.promptText);
    log('对话框已自动处理 id=' + dialog.id + ' type=' + dialog.type + ' action=' + dialog.action);
  } catch (error) {
    log('自动处理对话框失败', error && error.message);
  }
}

export async function dialogArm(params = {}) {
  const tabId = requireTabId(params);
  const policy = normalizePolicy(params.policy);
  const dbg = await acquire(tabId, 'dialog');
  await send(tabId, 'Page.enable');
  const existing = runtime.get(tabId);
  runtime.set(tabId, {
    policy,
    dialogs: existing ? existing.dialogs : [],
    pending: existing ? existing.pending : null,
    installed: true,
  });
  if (!dbg.dialogListenerInstalled) {
    onEvent(dbg, 'Page.javascriptDialogOpening', (event) => {
      handleOpening(tabId, event).catch((error) => log('对话框事件处理异常', error && error.message));
    });
    dbg.dialogListenerInstalled = true;
  }
  if (firefoxDialogFallback()) {
    if (isFirefoxBidiConnected()) {
      // Enhanced Mode：alert/confirm/prompt 也走原生 BiDi userPromptOpened，不再装页面 hook。
      await chrome.scripting.executeScript({ target: { tabId, frameIds: [0] }, world: 'MAIN', func: firefoxRestoreDialogHook }).catch(() => {});
    } else {
      await installFirefoxDialogHook(tabId, policy);
    }
  }
  if (isFirefoxBidiConnected()) {
    const tab = await chrome.tabs.get(tabId).catch(() => null);
    const context = tab ? await findBidiContextForTab(tab).catch(() => null) : null;
    if (context) bidiContextTabs.set(context, tabId);
  }
  return { armed: true, policy };
}

export async function dialogDisarm(params = {}) {
  const tabId = requireTabId(params);
  if (firefoxDialogFallback()) {
    await chrome.scripting.executeScript({ target: { tabId, frameIds: [0] }, world: 'MAIN', func: firefoxRestoreDialogHook }).catch(() => {});
  }
  const state = runtime.get(tabId);
  if (state && state.pending) {
    const pending = state.pending;
    if (pending.timer) clearTimeout(pending.timer);
    try {
      await answerDialog(tabId, false, '');
      pending.dialog.pending = false;
      pending.dialog.action = 'dismissed-on-disarm';
    } catch {
 // 页面可能已关闭
    }
  }
  runtime.delete(tabId);
  await release(tabId, 'dialog').catch(() => {});
  return { ok: true };
}

export async function dialogList(params = {}) {
  const tabId = requireTabId(params);
  const state = runtime.get(tabId);
  if (firefoxDialogFallback()) {
    const pageDialogs = await readFirefoxDialogs(tabId);
    const bidiDialogs = state && Array.isArray(state.dialogs) ? state.dialogs.filter((item) => item && String(item.id).startsWith('bidi-')) : [];
    const merged = [...pageDialogs, ...bidiDialogs].sort((a, b) => Number(a.at || 0) - Number(b.at || 0));
    return {
      dialogs: merged.map((dialog) => ({
        id: dialog.id,
        type: dialog.type,
        message: dialog.message,
        defaultPrompt: dialog.defaultPrompt,
        promptText: dialog.promptText,
        action: dialog.action,
        at: dialog.at,
        auto: dialog.auto === true,
        ...(dialog.context ? { context: dialog.context } : {}),
        ...(dialog.error ? { error: dialog.error } : {}),
      })),
      armed: Boolean(state && state.installed),
      mode: isFirefoxBidiConnected() ? 'bidi' : (bidiDialogs.length ? 'page-hook+bidi' : 'page-hook'),
      ...(bidiDialogs.length ? { bidi: { count: bidiDialogs.length } } : {}),
    };
  }
  if (!state) return { dialogs: [], armed: false };
  const dialogs = state.dialogs.map((dialog) => ({
    id: dialog.id,
    type: dialog.type,
    message: dialog.message,
    defaultPrompt: dialog.defaultPrompt,
    action: dialog.pending ? 'pending' : dialog.action,
    at: dialog.at,
  }));
  if (params.clear === true) state.dialogs = [];
  return { dialogs, armed: true };
}

export async function dialogHandle(params = {}) {
  const tabId = requireTabId(params);
  if (firefoxDialogFallback()) {
    const id = String(params.id || '');
    const accept = params.accept === true;
    if (id.startsWith('bidi-')) {
      const state = runtime.get(tabId);
      const entry = state && Array.isArray(state.dialogs) ? state.dialogs.find((item) => item && item.id === id) : null;
      if (!entry) throw bridgeError('E_BAD_ARG', '没有找到该 BiDi 对话框：' + id);
      return { ok: true, id: entry.id, action: entry.action, auto: true, bidi: true };
    }
    const result = await chrome.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      world: 'MAIN',
      func: firefoxResolveDialog,
      args: [id, accept, typeof params.promptText === 'string' ? params.promptText : ''],
    }).then((rows) => (Array.isArray(rows) && rows[0] ? rows[0].result : null)).catch(() => null);
    if (!result || result.ok !== true) throw bridgeError('E_BAD_ARG', '没有找到该对话框（Firefox 页面 hook 已自动处理）：' + id);
    return { ok: true, id: result.id, action: result.action, auto: true };
  }
  const state = runtime.get(tabId);
  if (!state) throw bridgeError('E_BAD_ARG', '该 tab 没有挂载对话框拦截；先 dialog arm');
  const pending = state.pending;
  if (!pending) throw bridgeError('E_BAD_ARG', '当前没有挂起的对话框');
  const wanted = Number(params.id);
  if (Number.isFinite(wanted) && wanted !== pending.dialog.id) {
    throw bridgeError('E_BAD_ARG', '挂起的对话框 id 是 ' + pending.dialog.id + '，不是 ' + params.id);
  }
  if (pending.timer) clearTimeout(pending.timer);
  state.pending = null;
  pending.dialog.pending = false;
  pending.dialog.action = params.accept === true ? 'accept' : 'dismiss';
  await answerDialog(tabId, params.accept === true, params.promptText);
  return { ok: true, id: pending.dialog.id, action: pending.dialog.action };
}

/** 标签页关闭/调试器分离时清理运行时状态。 */
export function forgetDialogTab(tabId) {
  const state = runtime.get(tabId);
  if (state && state.pending && state.pending.timer) clearTimeout(state.pending.timer);
  runtime.delete(tabId);
  openedListeners.delete(tabId);
}

/** dialog.status：与 list 相同的视图，便于对齐 dialog status。 */
export async function dialogStatus(params = {}) {
  return dialogList(params);
}

/** dialog.accept：接受指定对话框（prompt 可带 text）。 */
export async function dialogAccept(params = {}) {
  return dialogHandle({ ...params, accept: params.text !== undefined ? true : true, promptText: params.text });
}

/** dialog.dismiss：拒绝指定对话框。 */
export async function dialogDismiss(params = {}) {
  return dialogHandle({ ...params, accept: false });
}
