// src/firefox-bidi.js —— Firefox Enhanced Mode 的 BiDi 客户端（经本地代理：tools/firefox-enhance.mjs）。
//
// Firefox RemoteAgent 拒绝扩展页面的 Origin，因此扩展不直连 RemoteAgent，而是连接本机代理
// ws://127.0.0.1:<BIDI_PORT>/bidi；代理持有 BiDi 会话并转发命令/事件。标准模式下没有代理，
// 连接失败静默重试，不影响标准模式。
import { log } from './log.js';

// 默认代理端口（构建脚本可用 --bidi-port 写入测试端口）。
const BIDI_PORT = 9346;
const CONNECT_TIMEOUT_MS = 1500;
const RECONNECT_MS = 4000;

let socket = null;
let connected = false;
let connecting = null;
let nextId = 1;
const pending = new Map();
const eventHandlers = new Map();
let reconnectTimer = null;

function emitEvent(method, params) {
  const handlers = eventHandlers.get(method);
  if (!handlers) return;
  for (const handler of [...handlers]) {
    try {
      handler(params || {});
    } catch (error) {
      log('Firefox BiDi 事件处理异常 ' + method + '：' + ((error && error.message) || error));
    }
  }
}

export function onBidiEvent(method, handler) {
  let set = eventHandlers.get(method);
  if (!set) {
    set = new Set();
    eventHandlers.set(method, set);
  }
  set.add(handler);
  return () => {
    const current = eventHandlers.get(method);
    if (current) current.delete(handler);
  };
}

export function isFirefoxBidiConnected() {
  return Boolean(socket && socket.readyState === 1 && connected);
}

/** 本地 helper 代理端口（原生视频等 host 侧 HTTP 端点也在同一端口）。 */
export async function firefoxBidiPort() {
  return resolvePort();
}

async function resolvePort() {
  try {
    const stored = await chrome.storage.local.get('bb.bidiPort');
    const port = Number(stored && stored['bb.bidiPort']);
    if (Number.isInteger(port) && port > 0) return port;
  } catch {
    // 忽略
  }
  return BIDI_PORT;
}

function waitOpen(socketInstance) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('BiDi 连接超时')), CONNECT_TIMEOUT_MS);
    socketInstance.addEventListener('open', () => { clearTimeout(timer); resolve(); }, { once: true });
    socketInstance.addEventListener('error', () => { clearTimeout(timer); reject(new Error('BiDi 连接失败')); }, { once: true });
  });
}

function sendRaw(method, params) {
  return new Promise((resolve, reject) => {
    if (!socket || socket.readyState !== 1) { reject(new Error('BiDi 未连接')); return; }
    const id = nextId;
    nextId += 1;
    const timer = setTimeout(() => {
      if (pending.has(id)) { pending.delete(id); reject(new Error('BiDi 命令超时：' + method)); }
    }, 15000);
    pending.set(id, { resolve, reject, timer });
    try {
      socket.send(JSON.stringify({ id, method, params: params || {} }));
    } catch (error) {
      clearTimeout(timer);
      pending.delete(id);
      reject(error);
    }
  });
}

async function connectOnce() {
  const port = await resolvePort();
  const next = new WebSocket('ws://127.0.0.1:' + port + '/bidi');
  next.addEventListener('message', (event) => {
    let message;
    try { message = JSON.parse(String(event.data)); } catch { return; }
    if (message.id && pending.has(message.id)) {
      const entry = pending.get(message.id);
      pending.delete(message.id);
      clearTimeout(entry.timer);
      if (message.type === 'error') entry.reject(new Error((message.error && message.error.message) || 'BiDi error'));
      else entry.resolve(message.result);
      return;
    }
    if (message.method) emitEvent(message.method, message.params);
  });
  next.addEventListener('close', () => {
    if (socket !== next) return;
    socket = null;
    connected = false;
    for (const entry of pending.values()) { clearTimeout(entry.timer); entry.reject(new Error('BiDi 连接已关闭')); }
    pending.clear();
    scheduleReconnect();
  });
  await waitOpen(next);
  socket = next;
  try {
    await sendRaw('session.new', { capabilities: { alwaysMatch: {} } });
    connected = true;
    log('Firefox Enhanced Mode 已连接（本地 BiDi 代理 port=' + port + '）');
    return true;
  } catch (error) {
    socket = null;
    try { next.close(); } catch { /* ignore */ }
    scheduleReconnect();
    return false;
  }
}

function scheduleReconnect() {
  if (reconnectTimer) return;
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    void ensureFirefoxBidi().catch(() => {});
  }, RECONNECT_MS);
  reconnectTimer.unref?.();
}

export async function ensureFirefoxBidi() {
  if (isFirefoxBidiConnected()) return true;
  if (connecting) return connecting;
  connecting = (async () => {
    try {
      return await connectOnce();
    } catch {
      scheduleReconnect();
      return false;
    } finally {
      connecting = null;
    }
  })();
  return connecting;
}

export async function bidiSend(method, params) {
  if (!isFirefoxBidiConnected()) {
    const ok = await ensureFirefoxBidi();
    if (!ok) throw new Error('Firefox Enhanced Mode（本地 BiDi 代理）未连接');
  }
  return sendRaw(method, params);
}

export async function findBidiContextForTab(tab) {
  await ensureFirefoxBidi();
  const tree = await bidiSend('browsingContext.getTree', { maxDepth: 0 });
  const contexts = Array.isArray(tree && tree.contexts) ? tree.contexts : [];
  const tabUrl = String((tab && tab.url) || '');
  const tabTitle = String((tab && tab.title) || '');
  const normalized = (value) => {
    try {
      const url = new URL(value);
      url.hash = '';
      return url.toString().replace(/\/$/, '');
    } catch {
      return String(value || '');
    }
  };
  let matches = contexts.filter((ctx) => normalized(ctx.url || '') === normalized(tabUrl));
  if (matches.length > 1 && tabTitle) {
    const byTitle = [];
    for (const ctx of matches) {
      try {
        const evaluated = await bidiSend('script.evaluate', {
          expression: 'document.title',
          target: { context: ctx.context },
          awaitPromise: false,
          resultOwnership: 'none',
        });
        if (evaluated && evaluated.result && evaluated.result.value === tabTitle) byTitle.push(ctx);
      } catch {
        // 忽略
      }
    }
    if (byTitle.length === 1) matches = byTitle;
  }
  if (matches.length !== 1) return null;
  return matches[0].context;
}
