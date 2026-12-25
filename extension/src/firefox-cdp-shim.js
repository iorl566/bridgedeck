// src/firefox-cdp-shim.js —— 用 Firefox 扩展 API 模拟本项目用到的少量 CDP 域。
//
// Firefox 没有 chrome.debugger / CDP；标准模式下用 webRequest 采集网络请求与响应正文，
// Page 域用 webNavigation 的 frame 树，其余命令按需实现或明确返回不支持（由上层回退）。
// 这样 network/debug 采集等既有 CDP 代码无需改动即可在 Firefox 上工作。
import { bridgeError } from './errors.js';

const MAX_BODY_BYTES = 1024 * 1024;
const MAX_POST_BYTES = 512 * 1024;

export function isFirefoxCdpShimAvailable() {
  return typeof chrome !== 'undefined' && typeof chrome.debugger === 'undefined' && !!chrome.webRequest;
}

function filterResponseDataApi() {
  try {
    if (typeof browser !== 'undefined' && browser.webRequest && typeof browser.webRequest.filterResponseData === 'function') return browser.webRequest.filterResponseData.bind(browser.webRequest);
  } catch {
    // ignore
  }
  try {
    if (chrome.webRequest && filterResponseDataApi() !== null) return chrome.webRequest.filterResponseData.bind(chrome.webRequest);
  } catch {
    // ignore
  }
  return null;
}

function headerObject(list) {
  const headers = {};
  for (const item of Array.isArray(list) ? list : []) {
    if (!item || !item.name) continue;
    const key = String(item.name);
    if (headers[key] === undefined) headers[key] = String(item.value == null ? '' : item.value);
    else if (Array.isArray(headers[key])) headers[key].push(String(item.value));
    else headers[key] = [headers[key], String(item.value)];
  }
  return headers;
}

function headerSize(list) {
  let total = 0;
  for (const item of Array.isArray(list) ? list : []) {
    total += String(item.name || '').length + String(item.value || '').length + 4;
  }
  return total;
}

function resourceType(details) {
  const raw = String(details.type || 'other');
  if (raw === 'main_frame' || raw === 'sub_frame') return 'Document';
  if (raw === 'xmlhttprequest') return 'XHR';
  if (raw === 'websocket') return 'WebSocket';
  if (raw === 'imageset') return 'Image';
  if (raw === 'object') return 'Other';
  if (raw === 'csp_report') return 'CSPViolationReport';
  return raw.charAt(0).toUpperCase() + raw.slice(1);
}

function decodeBytes(bytes, encoding) {
  try {
    if (encoding === 'base64') {
      let binary = '';
      for (let i = 0; i < bytes.length; i += 1) binary += String.fromCharCode(bytes[i]);
      return btoa(binary);
    }
    return new TextDecoder('utf-8', { fatal: false }).decode(bytes);
  } catch {
    return '';
  }
}

function readRequestBody(body) {
  if (!body) return null;
  if (typeof body.raw === 'string') return body.raw;
  if (Array.isArray(body.raw) && body.raw.length) {
    const bytes = new Uint8Array(body.raw.length);
    for (let i = 0; i < body.raw.length; i += 1) bytes[i] = body.raw[i].bytes || 0;
    return decodeBytes(bytes);
  }
  if (Array.isArray(body.formData)) {
    return body.formData
      .map((pair) => (Array.isArray(pair) ? pair.map((v) => encodeURIComponent(String(v))).join('=') : String(pair)))
      .join('&');
  }
  return null;
}

export function createFirefoxCdpShim(tabId, emit) {
  let networkEnabled = false;
  let bodiesWanted = false;
  let screencastPolling = null;
  let seq = 0;
  const entries = new Map(); // requestId -> entry
  const responseBodies = new Map(); // requestId -> { text, base64 }
  const listeners = [];

  function addListener(name, listener, filter, extraInfoSpec) {
    const api = chrome.webRequest && chrome.webRequest[name];
    if (!api || typeof api.addListener !== 'function') return;
    try {
      api.addListener(listener, filter || { urls: ['<all_urls>'], tabId }, extraInfoSpec || []);
      listeners.push({ name, listener });
    } catch {
      // 某些环境不接受 blocking 等参数：忽略，该能力降级。
    }
  }

  function emitEvent(method, params) {
    try {
      emit(method, params);
    } catch {
      // 事件消费方异常不影响采集
    }
  }

  function onBeforeRequest(details) {
    if (!networkEnabled || details.tabId !== tabId) return undefined;
    seq += 1;
    const requestId = String(details.requestId);
    const postData = readRequestBody(details.requestBody);
    const entry = {
      requestId,
      method: details.method,
      url: details.url,
      type: resourceType(details),
      startedAt: Date.now(),
      documentURL: details.documentUrl || details.originUrl || '',
      frameId: details.frameId == null ? null : String(details.frameId),
      loaderId: details.documentId || null,
      postData: postData ? String(postData).slice(0, MAX_POST_BYTES) : null,
    };
    entries.set(requestId, entry);
    entry.bodyPromise = new Promise((resolve) => { entry.resolveBody = resolve; });
    emitEvent('Network.requestWillBeSent', {
      requestId,
      loaderId: entry.loaderId,
      documentURL: entry.documentURL,
      request: {
        url: entry.url,
        method: entry.method,
        headers: {},
        headersSize: 0,
        ...(entry.postData ? { postData: entry.postData } : {}),
      },
      timestamp: Date.now() / 1000,
      wallTime: Math.round(entry.startedAt / 1000),
      initiator: { type: 'other' },
      type: entry.type,
      frameId: entry.frameId,
    });
    if (!(bodiesWanted && filterResponseDataApi() !== null && entry.type !== 'WebSocket')) {
      entry.resolveBody?.();
    }
    if (bodiesWanted && filterResponseDataApi() !== null && entry.type !== 'WebSocket') {
      try {
        const filter = filterResponseDataApi()(details.requestId);
        let total = 0;
        const chunks = [];
        filter.ondata = (event) => {
          try {
            // ondata 的 ArrayBuffer 可能在 write 后被回收；复制一份再保存。
            const bytes = new Uint8Array(event.data).slice();
            total += bytes.byteLength;
            if (total <= MAX_BODY_BYTES) chunks.push(bytes);
            filter.write(event.data);
          } catch {
            // 忽略
          }
        };
        filter.onstop = () => {
          try {
            let size = 0;
            for (const chunk of chunks) size += chunk.byteLength;
            const merged = new Uint8Array(Math.min(size, MAX_BODY_BYTES));
            let offset = 0;
            for (const chunk of chunks) {
              if (offset >= merged.byteLength) break;
              const slice = chunk.subarray(0, Math.min(chunk.byteLength, merged.byteLength - offset));
              merged.set(slice, offset);
              offset += slice.byteLength;
            }
            const contentType = String(entry.responseHeaders ? entry.responseHeaders['content-type'] || entry.responseHeaders['Content-Type'] || '' : '');
            const binary = /^(image|audio|video|font)\b/i.test(contentType);
            responseBodies.set(requestId, {
              body: decodeBytes(merged, binary ? 'base64' : 'text'),
              base64Encoded: binary,
              truncated: size > MAX_BODY_BYTES,
            });
            entry.resolveBody?.();
          } catch {
            // 忽略
          }
          try {
            filter.close();
          } catch {
            // 忽略
          }
        };
        filter.onerror = (e) => {
          entry.resolveBody?.();
          try {
            filter.close();
          } catch {
            // 忽略
          }
        };
      } catch {
        // filterResponseData 不可用：仅保留元数据
      }
    }
    return undefined;
  }

  function onSendHeaders(details) {
    if (!networkEnabled || details.tabId !== tabId) return;
    const entry = entries.get(String(details.requestId));
    if (!entry) return;
    entry.requestHeaders = headerObject(details.requestHeaders);
    entry.requestBytes = headerSize(details.requestHeaders);
  }

  function onHeadersReceived(details) {
    if (!networkEnabled || details.tabId !== tabId) return;
    const entry = entries.get(String(details.requestId));
    if (!entry) return;
    const headers = headerObject(details.responseHeaders);
    entry.status = details.statusCode;
    entry.statusText = details.statusLine || '';
    entry.responseHeaders = headers;
    entry.mime = headers['content-type'] || headers['Content-Type'] || '';
    entry.fromCache = details.fromCache === true;
    entry.protocol = details.protocol || null;
    entry.responseAt = Date.now();
    emitEvent('Network.responseReceived', {
      requestId: entry.requestId,
      loaderId: entry.loaderId,
      timestamp: Date.now() / 1000,
      type: entry.type,
      frameId: entry.frameId,
      response: {
        url: entry.url,
        status: entry.status,
        statusText: entry.statusText,
        headers,
        mimeType: entry.mime,
        connectionReused: false,
        connectionId: 0,
        encodedDataLength: 0,
        protocol: entry.protocol || undefined,
        fromDiskCache: entry.fromCache,
        securityDetails: undefined,
        timing: undefined,
      },
    });
    if (bodiesWanted && typeof chrome.webRequest.filterResponseData !== 'function') {
      // 无 filterResponseData 时无正文
    }
  }

  function onCompleted(details) {
    if (!networkEnabled || details.tabId !== tabId) return;
    const entry = entries.get(String(details.requestId));
    if (!entry) return;
    const bytes = Number(details.responseSize) || 0;
    entry.finished = true;
    entry.finishedAt = Date.now();
    if (bytes > 0) {
      emitEvent('Network.dataReceived', {
        requestId: entry.requestId,
        timestamp: Date.now() / 1000,
        dataLength: bytes,
        encodedDataLength: bytes,
      });
      entry.responseBytes = bytes;
      entry.encodedDataLength = bytes;
    }
    emitEvent('Network.loadingFinished', {
      requestId: entry.requestId,
      timestamp: Date.now() / 1000,
      encodedDataLength: bytes,
    });
  }

  function onErrorOccurred(details) {
    if (!networkEnabled || details.tabId !== tabId) return;
    const entry = entries.get(String(details.requestId));
    if (!entry) return;
    entry.error = details.error || 'error';
    emitEvent('Network.loadingFailed', {
      requestId: entry.requestId,
      timestamp: Date.now() / 1000,
      type: entry.type,
      errorText: entry.error,
      canceled: false,
    });
  }

  function enableNetwork(params) {
    if (networkEnabled) return {};
    networkEnabled = true;
    bodiesWanted = params && params.bodies === true;
    addListener('onBeforeRequest', onBeforeRequest, { urls: ['<all_urls>'], tabId }, ['blocking', 'requestBody']);
    addListener('onSendHeaders', onSendHeaders, { urls: ['<all_urls>'], tabId }, ['requestHeaders']);
    addListener('onHeadersReceived', onHeadersReceived, { urls: ['<all_urls>'], tabId }, ['responseHeaders']);
    addListener('onCompleted', onCompleted, { urls: ['<all_urls>'], tabId }, []);
    addListener('onErrorOccurred', onErrorOccurred, { urls: ['<all_urls>'], tabId }, []);
    return {};
  }

  function disableNetwork() {
    networkEnabled = false;
    bodiesWanted = false;
    while (listeners.length) {
      const item = listeners.pop();
      try {
        chrome.webRequest[item.name].removeListener(item.listener);
      } catch {
        // 忽略
      }
    }
    entries.clear();
    responseBodies.clear();
  }

  async function frameTree() {
    let frames = [];
    try {
      if (chrome.webNavigation && typeof chrome.webNavigation.getAllFrames === 'function') {
        frames = (await chrome.webNavigation.getAllFrames({ tabId })) || [];
      }
    } catch {
      frames = [];
    }
    const rootInfo = frames.find((item) => item.frameId === 0) || { frameId: 0, url: '', parentFrameId: -1 };
    const root = { frame: { id: '0', parentId: undefined, url: rootInfo.url || '', loaderId: String(rootInfo.documentId || '') }, childFrames: [] };
    const byId = new Map([['0', root]]);
    for (const item of frames) {
      if (item.frameId === 0) continue;
      const node = { frame: { id: String(item.frameId), parentId: String(item.parentFrameId), url: item.url || '' }, childFrames: [] };
      byId.set(String(item.frameId), node);
      const parent = byId.get(String(item.parentFrameId));
      if (parent) parent.childFrames.push(node);
      else root.childFrames.push(node);
    }
    return { frameTree: root };
  }

  function captureTabApi() {
    try {
      if (typeof browser !== 'undefined' && browser.tabs && typeof browser.tabs.captureTab === 'function') return browser.tabs.captureTab.bind(browser.tabs);
    } catch {
      // ignore
    }
    try {
      if (chrome.tabs && typeof chrome.tabs.captureTab === 'function') return chrome.tabs.captureTab.bind(chrome.tabs);
    } catch {
      // ignore
    }
    return null;
  }

  function stopScreencastPolling() {
    if (screencastPolling && screencastPolling.timer) clearInterval(screencastPolling.timer);
    screencastPolling = null;
  }

  function startScreencastPolling(params) {
    stopScreencastPolling();
    const capture = captureTabApi();
    if (!capture) throw bridgeError('E_NOT_SUPPORTED', 'Firefox 标准模式不支持截帧录制（缺少 tabs.captureTab）');
    const format = params && params.format === 'png' ? 'png' : 'jpeg';
    const quality = Math.max(1, Math.min(100, Number(params && params.quality) || 70));
    const intervalMs = Math.max(80, Math.min(1000, Number(params && params.everyNthFrame) > 0 ? 100 : 100));
    const state = { timer: null, busy: false, seq: 0 };
    screencastPolling = state;
    state.timer = setInterval(async () => {
      if (state.busy || !screencastPolling) return;
      state.busy = true;
      try {
        const dataUrl = await capture(tabId, { format, quality });
        if (!screencastPolling || screencastPolling !== state) return;
        const prefix = 'data:image/' + (format === 'png' ? 'png' : 'jpeg') + ';base64,';
        const data = String(dataUrl || '').startsWith(prefix) ? String(dataUrl).slice(prefix.length) : String(dataUrl || '').split(',').pop();
        if (data) {
          if (state.seq === 0) console.log('[ff-cap] first frame', data.length);
          state.seq += 1;
          emitEvent('Page.screencastFrame', {
            data,
            metadata: { timestamp: Date.now() / 1000, deviceWidth: 1280, deviceHeight: 800 },
            sessionId: state.seq,
          });
        }
      } catch (error) {
        if (state.seq === 0 && !state.loggedErr) { state.loggedErr = true; console.log('[ff-cap] err', error && error.message); }
      } finally {
        state.busy = false;
      }
    }, intervalMs);
    return { sessionId: 1 };
  }

  async function captureScreenshot(params) {
    const capture = captureTabApi();
    if (!capture) throw bridgeError('E_NOT_SUPPORTED', 'Firefox 标准模式不支持 captureScreenshot（缺少 tabs.captureTab）');
    const format = params && params.format === 'jpeg' ? 'jpeg' : 'png';
    const quality = Math.max(1, Math.min(100, Number(params && params.quality) || 90));
    // Firefox Enhanced/标准截图：clip 直接映射到 tabs.captureTab 的 rect/scale（支持整页/后台标签）。
    const options = { format, quality };
    const clip = params && params.clip;
    if (clip && typeof clip === 'object') {
      options.rect = {
        x: Math.max(0, Number(clip.x) || 0),
        y: Math.max(0, Number(clip.y) || 0),
        width: Math.max(1, Number(clip.width) || 1),
        height: Math.max(1, Number(clip.height) || 1),
      };
      if (Number(clip.scale) > 0) options.scale = Number(clip.scale);
    }
    const dataUrl = await capture(tabId, options);
    const prefix = 'data:image/' + format + ';base64,';
    const text = String(dataUrl || '');
    return { data: text.startsWith(prefix) ? text.slice(prefix.length) : text.split(',').pop() };
  }

  return {
    async send(method, params) {
      const p = params || {};
      switch (method) {
        case 'Network.enable':
          return enableNetwork(p);
        case 'Network.disable':
          disableNetwork();
          return {};
        case 'Network.getResponseBody': {
          const rid = String(p.requestId);
          let stored = responseBodies.get(rid);
          if (!stored) {
            const entry = entries.get(rid);
            if (entry && entry.bodyPromise) {
              await Promise.race([entry.bodyPromise, new Promise((resolve) => setTimeout(resolve, 1500))]);
              stored = responseBodies.get(rid);
            }
          }
          if (!stored) return { body: '', base64Encoded: false };
          return { body: stored.body, base64Encoded: stored.base64Encoded === true };
        }
        case 'Network.getRequestPostData': {
          const entry = entries.get(String(p.requestId));
          if (!entry || !entry.postData) throw bridgeError('E_NOT_FOUND', '没有请求正文');
          return { postData: entry.postData };
        }
        case 'Page.enable':
        case 'Page.disable':
        case 'Runtime.enable':
        case 'Runtime.disable':
        case 'Log.enable':
        case 'Log.disable':
          return {};
        case 'Page.getFrameTree':
          return frameTree();
        case 'Page.startScreencast':
          return startScreencastPolling(p);
        case 'Page.stopScreencast':
          stopScreencastPolling();
          return {};
        case 'Page.screencastFrameAck':
          return {};
        case 'Page.captureScreenshot':
          return captureScreenshot(p);
        case 'Emulation.setFocusEmulationEnabled':
          return {};
        default:
          throw bridgeError('E_NOT_SUPPORTED', 'Firefox 标准模式不支持调试域命令：' + method, { method });
      }
    },
    async close() {
      stopScreencastPolling();
      disableNetwork();
    },
  };
}
