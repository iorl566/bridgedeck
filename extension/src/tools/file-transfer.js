// src/tools/file-transfer.js —— upload（input 赋值 / 文件选择器拦截 / 拖放）。
import { bridgeError } from '../errors.js';
import { committedEffect } from '../lib/transaction-ledger.js';
import { execPage } from '../inject.js';
import { getTab, sleep } from '../tabs.js';
import { acquire, onEvent, release, send as cdpSend } from '../debugger.js';
import { currentCommand } from '../command-context.js';
import { isCommandCancelled } from '../command-cancel.js';
import { boundedTimeout, requireTabId } from './shared.js';
import { isFirefoxBidiConnected } from '../firefox-bidi.js';

/** 文件选择器拦截的自过期 TTL：到时仍没拿到 chooser 就主动关闭拦截，绝不留给用户一个被吞掉的原生选择器。 */
export const CHOOSER_INTERCEPT_TTL_MS = 15000;
/** chooser 等待轮询间隔（ms）。 */
const CHOOSER_POLL_MS = 100;
/** upload 的默认时间预算（与 CLI 的 120s 下限一致）：文件 URL 权限预检也受它约束。 */
const DEFAULT_UPLOAD_TIMEOUT_MS = 120000;
/** elementFromPoint 落在目标自身/后代/祖先上才算“落点到达目标”。 */
const DROP_POINT_REACHABLE = new Set(['self', 'descendant', 'ancestor']);

/** 本地文件 URL 权限被关闭时的可操作提示（中文消息 + 英文关键词 Allow access to file URLs，便于按文案检索）。 */
export const FILE_URL_ACCESS_MESSAGE =
  '上传本地文件需要浏览器扩展的「允许访问文件网址」权限（Allow access to file URLs）：请在扩展详情页开启后重试';
export const FILE_URL_ACCESS_RECOVERY =
  '打开 chrome://extensions（或 edge://extensions）→ BridgeDeck → 详情 → 开启「允许访问文件网址」（Allow access to file URLs），然后重试。';

/**
 * 默认读 chrome.extension.isAllowedFileSchemeAccess()；Firefox、无该 API、或调用抛错时放行（fail-open），
 * 与既有实现同口径。
 */
async function defaultIsAllowedFileSchemeAccess() {
  try {
    if (typeof navigator !== 'undefined' && /firefox/i.test(String(navigator.userAgent || ''))) return true;
    const extension = typeof chrome !== 'undefined' && chrome ? chrome.extension : null;
    if (!extension || typeof extension.isAllowedFileSchemeAccess !== 'function') return true;
    return Boolean(await extension.isAllowedFileSchemeAccess());
  } catch {
    return true;
  }
}

// 运行时依赖：默认用真实实现；测试可经 upload(params, { deps }) 注入假 cdpSend/onEvent/sleep/isAllowedFileSchemeAccess 等。
const DEFAULT_RUNTIME = {
  cdpSend,
  execPage,
  getTab,
  acquire,
  release,
  onEvent,
  sleep,
  isAllowedFileSchemeAccess: defaultIsAllowedFileSchemeAccess,
};

function runtimeOf(options) {
  const overrides = options && typeof options.deps === 'object' && options.deps ? options.deps : {};
  return { ...DEFAULT_RUNTIME, ...overrides };
}

/** 文件的内联 base64（我们的 page-lib upload 用它构造 DataTransfer，不依赖 file:// 权限）。 */
function inlineBase64Of(file) {
  if (!file || typeof file !== 'object') return '';
  if (typeof file.base64 === 'string' && file.base64) return file.base64;
  if (typeof file.bytes_base64 === 'string' && file.bytes_base64) return file.bytes_base64;
  return '';
}

function directPathsOf(params) {
  return Array.isArray(params.paths) ? params.paths.filter((item) => typeof item === 'string' && item) : [];
}

/**
 * 本次上传是否可能把本地文件路径交给 CDP（决定要不要做文件 URL 权限预检）：
 * - drop 始终用本地路径；
 * - input 且所有文件都带内联 base64 → 走页面内 DataTransfer，不需要 file:// 权限（与既有跳过口径一致）；
 * - 其余（只有路径 / 部分文件没有 base64）需要预检。
 */
function needsFileUrlAccess(params) {
  if (params.mode === 'drop') return true;
  const files = Array.isArray(params.files) ? params.files : [];
  if (!files.length) return directPathsOf(params).length > 0;
  if (files.every((file) => inlineBase64Of(file))) return false;
  return true;
}

function uploadPreflightTimeoutMs(params) {
  const raw = Number(params.timeoutMs);
  if (!Number.isFinite(raw) || raw <= 0) return DEFAULT_UPLOAD_TIMEOUT_MS;
  return Math.min(Math.max(Math.round(raw), 1), 120000);
}

/** 从 CDP 错误里解析 "Not allowed" 的 code（-32000 / -32602）；不是该错误返回 null。 */
function notAllowedCdpCode(error) {
  const raw = String((error && error.message) || error || '');
  if (raw === 'Not allowed') return -32000;
  try {
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === 'object' && parsed.message === 'Not allowed') {
      const code = Number(parsed.code);
      if (code === -32000 || code === -32602) return code;
    }
  } catch { /* 非 JSON：按普通错误处理 */ }
  return null;
}

/** 是否是文件 URL 权限被禁导致的 CDP 拒绝（DOM.setFileInputFiles: -32000；Input.dispatchDragEvent: -32602）。 */
export function isFileAccessDenied(error) {
  return notAllowedCdpCode(error) !== null;
}

/** 文件 URL 权限错误：effect_state:none + 可恢复提示，绝不落成 E_INTERNAL。 */
function fileAccessError({ reason, phase, mechanism, error }) {
  const code = error === undefined ? null : notAllowedCdpCode(error);
  return bridgeError('E_FORBIDDEN', FILE_URL_ACCESS_MESSAGE, {
    reason,
    effect_state: 'none',
    phase,
    dispatched: false,
    recovery: FILE_URL_ACCESS_RECOVERY,
    ...(mechanism ? { mechanism } : {}),
    ...(code === null ? {} : { cdp_code: code }),
  });
}

/**
 * 等文件 URL 权限检查，受 timeoutMs 与取消约束；超时/取消抛结构化错误（此时 0 次 CDP 调用）。
 * 检查本身抛错按放行处理（fail-open）。
 */
function awaitFileAccessCheck(runtime, params, { timeoutMs, signal, cancelled, reason, mechanism }) {
  const preflightError = (code, message) => bridgeError(code, message, {
    reason,
    effect_state: 'none',
    phase: 'preflight',
    dispatched: false,
    ...(mechanism ? { mechanism } : {}),
  });
  let check;
  try {
    check = Promise.resolve(typeof runtime.isAllowedFileSchemeAccess === 'function' ? runtime.isAllowedFileSchemeAccess() : true);
  } catch {
    return Promise.resolve(true);
  }
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer = null;
    let poll = null;
    const cleanup = () => {
      if (timer) clearTimeout(timer);
      if (poll) clearInterval(poll);
      if (signal && typeof signal.removeEventListener === 'function') signal.removeEventListener('abort', onAbort);
    };
    const finish = (settle, value) => {
      if (settled) return;
      settled = true;
      cleanup();
      settle(value);
    };
    const onAbort = () => finish(reject, preflightError('E_CANCELLED', 'upload 预检文件 URL 权限时被取消：未派发任何操作'));
    if (signal) {
      if (signal.aborted) {
        onAbort();
        return;
      }
      signal.addEventListener('abort', onAbort, { once: true });
    }
    timer = setTimeout(() => {
      finish(reject, preflightError('E_TIMEOUT', 'upload 预检文件 URL 权限超时（' + timeoutMs + 'ms）：未派发任何操作'));
    }, timeoutMs);
    poll = setInterval(() => {
      if (cancelled()) onAbort();
    }, 25);
    check.then((allowed) => finish(resolve, Boolean(allowed)), () => finish(resolve, true));
  });
}

/** 兜底：直接用 CDP 把真实文件路径赋给 file input（selector 精确匹配，否则第一个）。 */
async function setFirstFileInputFiles(send, tabId, paths, selector) {
  const doc = await send(tabId, 'DOM.getDocument', { depth: -1, pierce: false });
  let found = null;
  if (selector) {
    try {
      const queried = await send(tabId, 'DOM.querySelector', { nodeId: doc.root.nodeId, selector: String(selector) });
      if (queried && queried.nodeId) {
        const described = await send(tabId, 'DOM.describeNode', { nodeId: queried.nodeId });
        const node = described && described.node;
        if (node && node.nodeName === 'INPUT') {
          const attrs = node.attributes || [];
          const map = {};
          for (let index = 0; index + 1 < attrs.length; index += 2) map[attrs[index]] = attrs[index + 1];
          if (String(map.type || '').toLowerCase() === 'file') found = node;
        }
      }
    } catch {
      found = null;
    }
  }
  if (!found) {
    (function walk(node) {
      if (found || !node) return;
      if (node.nodeType === 1 && node.nodeName === 'INPUT') {
        const attrs = node.attributes || [];
        const map = {};
        for (let index = 0; index + 1 < attrs.length; index += 2) map[attrs[index]] = attrs[index + 1];
        if (String(map.type || '').toLowerCase() === 'file') {
          found = node;
          return;
        }
      }
      for (const child of node.children || []) walk(child);
    })(doc && doc.root);
  }
  if (!found || !found.backendNodeId) return false;
  await send(tabId, 'DOM.setFileInputFiles', { files: paths, backendNodeId: found.backendNodeId });
  return true;
}

/**
 * drop 之前证明落点真的到达目标元素。
 * 优先用页面库的 hit-test（elementFromPoint + 自身/后代/祖先归属），
 * 老页面库没有 hit-test 时退回 actionability（单矩形遮挡判定）。
 */
async function assertDropPointReachesTarget(runPage, tabId, params) {
  const target = { ref: params.ref, selector: params.selector };
  let pointHit = null;
  try {
    pointHit = await runPage(tabId, 'hit-test', target);
  } catch {
    pointHit = null;
  }
  if (pointHit && typeof pointHit === 'object' && typeof pointHit.state === 'string') {
    if (DROP_POINT_REACHABLE.has(pointHit.state)) return;
    const occluded = pointHit.state === 'blocked';
    throw bridgeError(
      'E_NOT_ACTIONABLE',
      occluded ? 'upload drop target occluded' : 'upload drop target 不可达（state=' + pointHit.state + '）',
      {
        ...(pointHit.occludedBy ? { occludedBy: pointHit.occludedBy } : {}),
        state: pointHit.state,
        reason: occluded ? 'drop_target_occluded' : 'drop_target_unreachable',
        dispatched: false,
        via: 'hit-test',
      },
    );
  }
  const actionable = await runPage(tabId, 'actionability', target).catch(() => null);
  if (actionable && actionable.occludedBy) {
    throw bridgeError('E_NOT_ACTIONABLE', 'upload drop target occluded', {
      occludedBy: actionable.occludedBy,
      reason: 'drop_target_occluded',
      dispatched: false,
      via: 'actionability',
    });
  }
}

/**
 * upload：file input 直接赋值；按钮/标签则拦截系统文件选择器。
 *
 * options（可选，非协议字段）：
 * - signal：AbortSignal，派发中取消用；
 * - commandId：覆盖 currentCommand(tabId) 的取消标记来源；
 * - deps：测试注入 { cdpSend, execPage, getTab, acquire, release, onEvent, sleep }。
 */
export async function upload(params = {}, options = {}) {
  const runtime = runtimeOf(options);
  const send = runtime.cdpSend;
  const runPage = runtime.execPage;
  const wait = runtime.sleep;
  const opts = options && typeof options === 'object' ? options : {};
  const tabId = requireTabId(params);
  await runtime.getTab(tabId);
  const commandId = opts.commandId !== undefined ? opts.commandId : currentCommand(tabId);
  const signal = opts.signal && typeof opts.signal === 'object' ? opts.signal : null;
  const cancelled = () => Boolean(signal && signal.aborted) || Boolean(commandId && isCommandCancelled(commandId));
  const cancelError = (phase, dispatched) =>
    bridgeError('E_CANCELLED', 'upload 已被取消（' + phase + '）：停止后续派发', { phase, dispatched });

  // 派发前取消不产生任何副作用：连文件选择器拦截都不开启。
  if (cancelled()) throw cancelError('pre-dispatch', 'none');

  // 参数校验先于权限预检：drop 没有路径仍是 E_BAD_ARG，不会被权限错误掩盖。
  const dropPaths = directPathsOf(params);
  if (params.mode === 'drop' && !dropPaths.length) throw bridgeError('E_BAD_ARG', 'upload --mode drop 需要文件路径');

  // 文件 URL 权限预检：只有会把本地路径交给 CDP 的上传才检查；
  // 必须在解析目标/派发任何 CDP 之前完成，拒绝/超时/取消时 0 次 CDP 调用。
  if (needsFileUrlAccess(params)) {
    const preflightMode = params.mode === 'drop';
    const reason = preflightMode ? 'file_drop_failed' : 'set_file_input_failed';
    const mechanism = preflightMode ? 'drop' : null;
    const allowed = await awaitFileAccessCheck(runtime, params, {
      timeoutMs: uploadPreflightTimeoutMs(params),
      signal,
      cancelled,
      reason,
      mechanism,
    });
    if (!allowed) throw fileAccessError({ reason, phase: 'preflight', mechanism });
  }

  if (params.mode === 'drop') {
    const paths = dropPaths;
    await runPage(tabId, 'scroll-to', { ref: params.ref, selector: params.selector }).catch(() => {});
    await wait(150);
    const rect = await runPage(tabId, 'element-rect', { ref: params.ref, selector: params.selector });
    const x = Math.round(rect.x + rect.width / 2);
    const y = Math.round(rect.y + rect.height / 2);
    // 遮挡/落点不可达必须在 acquire 与任何 drag 事件之前拒绝。
    await assertDropPointReachesTarget(runPage, tabId, params);
    const dragData = { items: [], files: paths, dragOperationsMask: 1 };
    await runtime.acquire(tabId, 'upload-drop');
    try {
      for (const [type, phase] of [['dragEnter', 'drag_enter'], ['dragOver', 'drag_over'], ['drop', 'drop']]) {
        try {
          await send(tabId, 'Input.dispatchDragEvent', { type, x, y, data: dragData });
        } catch (error) {
          // 拖放路径的 "Not allowed"（-32602，或错码 -32000 / 裸文案）按权限拒绝分类，不落 E_INTERNAL。
          if (isFileAccessDenied(error)) {
            throw fileAccessError({ reason: 'file_drop_failed', phase, mechanism: 'drop', error });
          }
          throw error;
        }
      }
      return { ok: true, ...committedEffect('upload'), via: 'drop', names: paths.map((item) => item.split(/[\\/]/).pop()) };
    } finally {
      await runtime.release(tabId, 'upload-drop').catch(() => {});
    }
  }
  const probe = await runPage(tabId, 'upload-probe', { ref: params.ref, selector: params.selector });
  if (probe && probe.isFileInput) {
    const hasInline = Array.isArray(params.files) && params.files.some((file) => file && (file.base64 || file.bytes_base64));
    const directPaths = directPathsOf(params);
    if (!hasInline && directPaths.length) {
      try {
        await runtime.acquire(tabId, 'upload');
        try {
          if (await setFirstFileInputFiles(send, tabId, directPaths, params.selector)) {
            return { ok: true, ...committedEffect('upload'), names: directPaths.map((item) => item.split(/[\\/]/).pop()), via: 'input-path' };
          }
        } finally {
          await runtime.release(tabId, 'upload').catch(() => {});
        }
      } catch (error) {
        // 没有内联 base64 兜底时，权限拒绝必须如实上报；其它错误沿旧路径退回页面内赋值。
        if (isFileAccessDenied(error)) {
          throw fileAccessError({ reason: 'set_file_input_failed', phase: 'set_files', error });
        }
 // 继续用页面内 base64 赋值
      }
    }
    return runPage(tabId, 'upload', params);
  }

  // Firefox 标准模式没有 chrome.debugger 文件选择器拦截/Input 域：对按钮/标签目标，
  // 直接用内联文件内容赋值页面里的 input[type=file]（与外部实现标准模式的 input.files 口径一致）。
  if (typeof chrome !== 'undefined' && (typeof chrome.debugger === 'undefined' || isFirefoxBidiConnected())
    && Array.isArray(params.files) && params.files.length) {
    const fallback = await runPage(tabId, 'upload-first', { files: params.files }).catch(() => null);
    if (fallback && Array.isArray(fallback.names) && fallback.names.length) {
      return { ok: true, ...committedEffect('upload'), names: fallback.names, via: 'hidden-input', fallback: 'firefox-standard' };
    }
  }

  const paths = Array.isArray(params.paths) ? params.paths.filter((item) => typeof item === 'string' && item) : [];
  if (!paths.length) {
    throw bridgeError('E_BAD_ARG', '该目标不是 input[type=file]，需要文件路径（CLI 与浏览器需在同一台机器）');
  }
  // TTL 取“调用方超时预算”与硬上限 15s 的较小者：拦截不会无限期挂着，也不会超过命令预算。
  const chooserTtlMs = Math.min(CHOOSER_INTERCEPT_TTL_MS, boundedTimeout(params.timeoutMs, CHOOSER_INTERCEPT_TTL_MS));
  const dbg = await runtime.acquire(tabId, 'upload');
  let unsubscribe = null;
  let armed = false;
  let ttlTimer = null;
  // 幂等关闭拦截：cancel:true 让浏览器侧待处理的拦截会话作废，避免原生选择器被吞掉。
  const disarm = async () => {
    if (!armed) return;
    armed = false;
    if (ttlTimer) {
      clearTimeout(ttlTimer);
      ttlTimer = null;
    }
    await send(tabId, 'Page.setInterceptFileChooserDialog', { enabled: false, cancel: true }).catch(() => {});
  };
  try {
    await send(tabId, 'Page.enable').catch(() => {});
    await send(tabId, 'DOM.enable').catch(() => {});
    if (cancelled()) throw cancelError('arm', 'none');
    await send(tabId, 'Page.setInterceptFileChooserDialog', { enabled: true });
    armed = true;
    const deadlineAt = Date.now() + chooserTtlMs;
    // 自过期看门狗：即使流程卡在别的 await 上，也会把拦截关掉。
    ttlTimer = setTimeout(() => {
      void disarm();
    }, chooserTtlMs);
    ttlTimer.unref?.();
    let chooser = null;
    unsubscribe = runtime.onEvent(dbg, 'Page.fileChooserOpened', (event) => {
      chooser = event;
    });
 // 先把目标滚进视口，否则 CDP 点击坐标落在视口外
    await runPage(tabId, 'scroll-to', { ref: params.ref, selector: params.selector }).catch(() => {});
    await wait(200);
    // 点击派发前的取消检查点：拦截已开启，取消必须走 finally 关闭。
    if (cancelled()) throw cancelError('dispatch', 'none');
    const rect = await runPage(tabId, 'element-rect', { ref: params.ref, selector: params.selector });
    const x = Math.round(rect.x + rect.width / 2);
    const y = Math.round(rect.y + rect.height / 2);
    await send(tabId, 'Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
    let pressed = false;
    try {
      await send(tabId, 'Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
      pressed = true;
      await send(tabId, 'Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 });
      pressed = false;
    } finally {
      if (pressed) await send(tabId, 'Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 }).catch(() => {});
    }
    while (!chooser) {
      if (cancelled()) throw cancelError('wait', 'click');
      const left = deadlineAt - Date.now();
      if (left <= 0) break;
      await wait(Math.min(CHOOSER_POLL_MS, left));
    }
    if (!chooser || !chooser.backendNodeId) {
 // 选择器没拦住：先关拦截（TTL 到点/轮询到点都不能挂着），再用 CDP 把真实路径赋给页面里的 file input。
      await disarm();
      if (cancelled()) throw cancelError('wait', 'click');
      if (paths.length) {
        try {
          if (await setFirstFileInputFiles(send, tabId, paths, params.selector)) {
            return { ok: true, ...committedEffect('upload'), names: paths.map((item) => item.split(/[\\/]/).pop()), via: 'hidden-input' };
          }
        } catch (error) {
          // 权限拒绝：有内联 base64 时继续走 base64 兜底；没有兜底则直接给可操作错误。
          if (isFileAccessDenied(error) && !(Array.isArray(params.files) && params.files.length)) {
            throw fileAccessError({ reason: 'set_file_input_failed', phase: 'set_files', error });
          }
 // 继续尝试 base64 兜底
        }
      }
 // 有些站点用程序化 click 打开选择器，CDP 拦截不到；退回给页面里的隐藏 file input 赋值
      if (Array.isArray(params.files) && params.files.length) {
        const fallback = await runPage(tabId, 'upload-first', { files: params.files });
        return { ok: true, ...committedEffect('upload'), names: (fallback && fallback.names) || [], via: 'hidden-input' };
      }
      throw bridgeError('E_NO_FILE_CHOOSER', '点击后没有出现文件选择器，且没有可赋值的 input[type=file]', {
        phase: 'chooser-wait',
        reason: 'chooser_not_observed_within_ttl',
        dispatched: 'click',
        chooserSeen: Boolean(chooser),
        armed: false,
        ttlMs: chooserTtlMs,
      });
    }
    // 拿到 chooser 后、赋值前的取消检查点：取消即关闭拦截，不写文件。
    if (cancelled()) throw cancelError('set-files', 'click');
    try {
      await send(tabId, 'DOM.setFileInputFiles', { files: paths, backendNodeId: chooser.backendNodeId });
    } catch (error) {
      // 权限关闭时这里抛 -32000 Not allowed：分类成 effect_state:none 的可恢复错误，不落 E_INTERNAL。
      if (isFileAccessDenied(error)) {
        throw fileAccessError({ reason: 'set_file_input_failed', phase: 'set_files', error });
      }
      throw error;
    }
    return { ok: true, ...committedEffect('upload'), names: paths.map((item) => item.split(/[\\/]/).pop()), via: 'chooser' };
  } finally {
    if (unsubscribe) unsubscribe();
    await disarm();
    await runtime.release(tabId, 'upload').catch(() => {});
  }
}
