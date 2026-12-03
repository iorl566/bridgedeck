// src/tools/file-transfer.js —— upload（input 赋值 / 文件选择器拦截 / 拖放）。
import { bridgeError } from '../errors.js';
import { committedEffect } from '../lib/transaction-ledger.js';
import { execPage } from '../inject.js';
import { getTab, sleep } from '../tabs.js';
import { acquire, onEvent, release, send as cdpSend } from '../debugger.js';
import { currentCommand } from '../command-context.js';
import { isCommandCancelled } from '../command-cancel.js';
import { boundedTimeout, requireTabId } from './shared.js';

/** 文件选择器拦截的自过期 TTL：到时仍没拿到 chooser 就主动关闭拦截，绝不留给用户一个被吞掉的原生选择器。 */
export const CHOOSER_INTERCEPT_TTL_MS = 15000;
/** chooser 等待轮询间隔（ms）。 */
const CHOOSER_POLL_MS = 100;
/** elementFromPoint 落在目标自身/后代/祖先上才算“落点到达目标”。 */
const DROP_POINT_REACHABLE = new Set(['self', 'descendant', 'ancestor']);

// 运行时依赖：默认用真实实现；测试可经 upload(params, { deps }) 注入假 cdpSend/onEvent/sleep 等。
const DEFAULT_RUNTIME = { cdpSend, execPage, getTab, acquire, release, onEvent, sleep };

function runtimeOf(options) {
  const overrides = options && typeof options.deps === 'object' && options.deps ? options.deps : {};
  return { ...DEFAULT_RUNTIME, ...overrides };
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

  if (params.mode === 'drop') {
    const paths = Array.isArray(params.paths) ? params.paths.filter((item) => typeof item === 'string' && item) : [];
    if (!paths.length) throw bridgeError('E_BAD_ARG', 'upload --mode drop 需要文件路径');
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
      await send(tabId, 'Input.dispatchDragEvent', { type: 'dragEnter', x, y, data: dragData });
      await send(tabId, 'Input.dispatchDragEvent', { type: 'dragOver', x, y, data: dragData });
      await send(tabId, 'Input.dispatchDragEvent', { type: 'drop', x, y, data: dragData });
      return { ok: true, ...committedEffect('upload'), via: 'drop', names: paths.map((item) => item.split(/[\\/]/).pop()) };
    } finally {
      await runtime.release(tabId, 'upload-drop').catch(() => {});
    }
  }
  const probe = await runPage(tabId, 'upload-probe', { ref: params.ref, selector: params.selector });
  if (probe && probe.isFileInput) {
    const hasInline = Array.isArray(params.files) && params.files.some((file) => file && file.base64);
    const directPaths = Array.isArray(params.paths) ? params.paths.filter((item) => typeof item === 'string' && item) : [];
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
      } catch {
 // 继续用页面内 base64 赋值
      }
    }
    return runPage(tabId, 'upload', params);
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
        } catch {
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
    await send(tabId, 'DOM.setFileInputFiles', { files: paths, backendNodeId: chooser.backendNodeId });
    return { ok: true, ...committedEffect('upload'), names: paths.map((item) => item.split(/[\\/]/).pop()), via: 'chooser' };
  } finally {
    if (unsubscribe) unsubscribe();
    await disarm();
    await runtime.release(tabId, 'upload').catch(() => {});
  }
}
