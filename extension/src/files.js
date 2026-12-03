// src/files.js —— 下载：点元素或导航后，等待该 tab 发起的下载完成（chrome.downloads）
import { bridgeError, mapChromeError } from './errors.js';
import { committedEffect } from './lib/transaction-ledger.js';
import { commandAbortSignalFor, execPage, noteCommandDispatchedFor } from './inject.js';
import { isCommandCancelled } from './command-cancel.js';
import { currentCommand } from './command-context.js';
import { cancelledEffectState } from './browser-driver/command-deadline.js';
import { getTab, sleep } from './tabs.js';
import { acquire, release, send as cdpSend } from './debugger.js';
import { log } from './log.js';
import { restrictedUrlReason } from './lib/page-policy.js';

const DEFAULT_TIMEOUT_MS = 30000;
const MAX_TIMEOUT_MS = 120000;
const POLL_MS = 200;
// 排队期间兜底检查命令取消标记的间隔（bridge 的 AbortSignal 为主路径）。
const QUEUE_CANCEL_POLL_MS = 100;

function boundedTimeout(value) {
  const number = Number(value);
  if (!Number.isFinite(number) || number <= 0) return DEFAULT_TIMEOUT_MS;
  return Math.min(Math.max(Math.round(number), 1000), MAX_TIMEOUT_MS);
}

function normalizeItem(item) {
  return {
    downloadId: item.id,
    filename: item.filename || '',
    bytes: Number(item.fileSize) > 0 ? Number(item.fileSize) : Number(item.totalBytes) || 0,
    state: item.state,
    url: item.url || '',
    mime: item.mime || '',
    ...committedEffect('download'),
  };
}

/**
 * download：先用 ref/selector 点击或导航到 url，再等该 tab 发起的下载结束。
 * 下载目录由浏览器决定；CLI 需要落盘时自己复制。
 */
// 浏览器全局下载槽：同一时刻只允许一个 tab 捕获，其他命令在自身剩余预算内排队。
let downloadSlotTab = null;
const downloadSlotWaiters = [];
function busyError(waitedMs) {
 // E_SESSION_BUSY 已登记在 lib/error-codes.mjs（CLI/daemon 都认），但 extension/src/errors.js
 // 的 bridgeError 白名单还没收它，走 bridgeError 会被降级成 E_INTERNAL；这里直接带协议码。
  const error = new Error('另一个会话正在下载，等待 ' + waitedMs + 'ms 后仍未获得下载槽');
  error.code = 'E_SESSION_BUSY';
  error.data = { waited_ms: waitedMs };
  return error;
}
// 取消不是“忙”：排队/等待被取消时如实返回 E_CANCELLED，并按是否已派发分类副作用。
function cancelledDownloadError(phase, waitedMs, dispatched) {
  return bridgeError('E_CANCELLED', 'download 已被取消（' + phase + '，已等待 ' + waitedMs + 'ms）', {
    ...cancelledEffectState(dispatched),
    phase,
    waited_ms: waitedMs,
  });
}
function releaseDownloadSlot(tabId) {
  if (downloadSlotTab !== tabId) return;
  downloadSlotTab = null;
  const next = downloadSlotWaiters.shift();
  if (!next) return;
  next.stop();
  downloadSlotTab = next.tabId;
  next.resolve(Date.now() - next.at);
}
/**
 * 排队等待下载槽：budgetMs 是命令的剩余预算；取消（AbortSignal）优先于超时，
 * 超时仍按 E_SESSION_BUSY 返回已等待时间。
 */
function acquireDownloadSlot(tabId, budgetMs, options = {}) {
  const signal = options.signal || null;
  const commandId = options.commandId || null;
  const cancelled = () => Boolean(signal && signal.aborted) || Boolean(commandId && isCommandCancelled(commandId));
  if (cancelled()) return Promise.reject(cancelledDownloadError('queue', 0, false));
  if (downloadSlotTab === null) { downloadSlotTab = tabId; return Promise.resolve(0); }
  if (downloadSlotTab === tabId) return Promise.reject(busyError(0));
  const at = Date.now();
  return new Promise((resolve, reject) => {
    const waiter = { tabId, at, resolve, reject, timer: null, poll: null, signal, onAbort: null, stop: null };
    waiter.stop = () => {
      clearTimeout(waiter.timer);
      if (waiter.poll) clearInterval(waiter.poll);
      if (waiter.onAbort && waiter.signal) waiter.signal.removeEventListener('abort', waiter.onAbort);
      const index = downloadSlotWaiters.indexOf(waiter);
      if (index >= 0) downloadSlotWaiters.splice(index, 1);
    };
    waiter.timer = setTimeout(() => {
      const waitedMs = Date.now() - at;
      waiter.stop();
      reject(cancelled() ? cancelledDownloadError('queue', waitedMs, false) : busyError(waitedMs));
    }, Math.max(0, budgetMs));
    if (signal) {
      waiter.onAbort = () => {
        waiter.stop();
        reject(cancelledDownloadError('queue', Date.now() - at, false));
      };
      if (signal.aborted) waiter.onAbort();
      else signal.addEventListener('abort', waiter.onAbort, { once: true });
    } else if (commandId) {
      waiter.poll = setInterval(() => {
        if (!isCommandCancelled(commandId)) return;
        waiter.stop();
        reject(cancelledDownloadError('queue', Date.now() - at, false));
      }, QUEUE_CANCEL_POLL_MS);
    }
    downloadSlotWaiters.push(waiter);
  });
}

export async function download(params = {}) {
  const tabId = params.tabId;
  if (!Number.isInteger(tabId)) throw bridgeError('E_BAD_ARG', 'download 需要 tabId');
  await getTab(tabId);
  const hasTarget = Boolean(params.ref || params.selector);
  const hasUrl = typeof params.url === 'string' && params.url.trim().length > 0;
  if (!hasTarget && !hasUrl) throw bridgeError('E_BAD_ARG', 'download 需要 ref/selector 或 url');
  if (hasTarget && hasUrl) throw bridgeError('E_BAD_ARG', 'download 的 ref/selector 与 url 只能给一个');

  const startedAt = Date.now();
  const timeoutMs = boundedTimeout(params.timeoutMs);
  const commandId = params.commandId != null ? String(params.commandId) : currentCommand(tabId);
  const signal = commandAbortSignalFor(commandId);
  const cancelled = () => Boolean(signal && signal.aborted) || Boolean(commandId && isCommandCancelled(commandId));
 // 先记录已有下载，避免把"之前就在的下载"误当成这次的结果；
 // 有些浏览器把 initiator tab 记成 -1，因此 tabId 只作优先，不作为硬条件。
  let baseline = new Set();
  try {
    const existing = await chrome.downloads.search({ limit: 50 });
    baseline = new Set((existing || []).map((item) => item.id));
  } catch {
    baseline = new Set();
  }
  const started = [];
  const onCreated = (item) => {
    if (!item || baseline.has(item.id)) return;
    started.push(item.id);
    log('观测到下载 id=' + item.id + ' tab=' + item.tabId + ' url=' + (item.url || ''));
  };
  // 排队只吃命令剩余预算，避免"排队一个 timeout + 采集再一个 timeout"。
  await acquireDownloadSlot(tabId, Math.max(0, timeoutMs - (Date.now() - startedAt)), { signal, commandId });
  chrome.downloads.onCreated.addListener(onCreated);
  try {
    if (cancelled()) throw cancelledDownloadError('before-trigger', Date.now() - startedAt, false);
    if (hasTarget) {
 // 下载必须由"可信"用户手势触发，否则 Chrome 会静默拦截自动下载。
 // 优先用 CDP Input 在该元素上真实点一下，失败再退回脚本 click。
      let clickedViaCdp = false;
      try {
        await acquire(tabId, 'download');
        const rect = await execPage(tabId, 'element-rect', { ref: params.ref, selector: params.selector });
        const x = Math.round(rect.x + rect.width / 2);
        const y = Math.round(rect.y + rect.height / 2);
        // 任何一次输入派发后都无法证明页面干净：先记“已派发”，取消/deadline 按 unknown 收尾。
        noteCommandDispatchedFor(commandId);
        await cdpSend(tabId, 'Input.dispatchMouseEvent', { type: 'mouseMoved', x, y });
        let pressed = false;
        try {
          await cdpSend(tabId, 'Input.dispatchMouseEvent', { type: 'mousePressed', x, y, button: 'left', buttons: 1, clickCount: 1 });
          pressed = true;
          await cdpSend(tabId, 'Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 });
          pressed = false;
          clickedViaCdp = true;
        } finally {
          if (pressed) await cdpSend(tabId, 'Input.dispatchMouseEvent', { type: 'mouseReleased', x, y, button: 'left', buttons: 0, clickCount: 1 }).catch(() => {});
        }
      } catch (error) {
        log('CDP 点击失败，退回脚本点击：' + ((error && error.message) || error));
      } finally {
        await release(tabId, 'download').catch(() => {});
      }
      if (!clickedViaCdp) {
 // 下载目标可能是隐藏链接触发器：内部兜底不做 actionability 等待，保持原语义。
        noteCommandDispatchedFor(commandId);
        await execPage(tabId, 'click', { ref: params.ref, selector: params.selector, waitTimeoutMs: 0 });
      }
    } else {
      const target = String(params.url).trim();
      const blocked = restrictedUrlReason(target);
      if (blocked) throw bridgeError('E_FORBIDDEN', '下载目标受限（' + blocked + '）：BridgeDeck 不打开浏览器内部或扩展页面');
      noteCommandDispatchedFor(commandId);
      try {
        await chrome.tabs.update(tabId, { url: target });
      } catch (error) {
        throw mapChromeError(error, '导航到下载地址失败');
      }
    }

    const deadline = startedAt + timeoutMs;
    while (Date.now() < deadline) {
      if (cancelled()) throw cancelledDownloadError('wait', Date.now() - startedAt, hasTarget);
      await sleep(POLL_MS);
      if (!started.length) continue;
      const id = started[started.length - 1];
      let items = [];
      try {
        items = await chrome.downloads.search({ id });
      } catch (error) {
        throw mapChromeError(error, '查询下载状态失败');
      }
      const item = items && items[0];
      if (!item) continue;
      if (item.state === 'complete') return normalizeItem(item);
      if (item.state === 'interrupted') {
        const reason = item.error || 'interrupted';
        throw bridgeError('E_DOWNLOAD_FAILED', '下载中断：' + reason);
      }
    }
    throw bridgeError('E_NO_DOWNLOAD', '等待 ' + timeoutMs + 'ms 没有观测到完成下载', {
      effect_state: hasTarget ? 'unknown' : 'none',
      dispatched: hasTarget,
    });
  } finally {
    chrome.downloads.onCreated.removeListener(onCreated);
    releaseDownloadSlot(tabId);
  }
}
