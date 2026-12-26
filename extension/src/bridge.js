// src/bridge.js —— service worker 生命周期、命令处理、alarm 兜底重连、弹窗消息、页面守卫
import { BridgeSocket } from './ws-client.js';
import { runSerialized, isAgentInputWindow, forgetTabCaches, migrateTabCaches } from './dispatch.js';
import { toWireError } from './errors.js';
import { redactUrl } from './redact.js';
import { recordAudit, listAudit, clearAudit } from './audit.js';
import { showRecordOverlay, hideRecordOverlay } from './record-overlay.js';
import { listCredentials, revokeAllCredentials, revokeCredential } from './transport/local-credentials.js';
import { showTakeover, hideTakeover, setTakeoverState, getTakeoverState, clearTakeoverState, applyDaemonTakeoverState, syncControlHintsVisible } from './takeover.js';
import { replaceControlledTab } from './controlled-tabs.js';
import { capture, hideManualOverlay, manualFrame, manualSave, manualStart, popupState, saveDataUrl, saveDataUrlImage, showManualOverlay } from './quick.js';
import { readSettings, subscribeSettings, writeSettings } from './settings.js';
import { setCooperationBlocked } from './cooperation.js';
import { showTargetMarker } from './target-marker-client.js';
import { consumeSelfCreated, markControlledTab, markSelfCreated, readAgentWindows, isSelfCreatedWindow, refreshTakeoverForTab, migrateTabState } from './tabs.js';
import { rehomeBorrowUi } from './borrow-ui.js';
import { resolveHumanDecision } from './human-decisions.js';
import { clearActionNotification, clearActionNotificationById, getActionNotification, notifyActionRequest, systemNotification } from './action-notifications.js';
import { dialogAccept, dialogDismiss, dialogStatus, onDialogOpened, pendingDialog } from './dialogs.js';
import { awaitOperation, cancelOperation, registerOperation, settleOperation } from './operations.js';
import { noteNavigation } from './control.js';
import { controlGeneration } from './control-generation.js';
import { reconcileOverlays } from './overlay-state.js';
import { installRecordPorts } from './record-ports.js';
import { replayDebugCommand } from './replay.js';
import { handleRecordEvent } from './record-events.js';
import { reinjectRules } from './rules.js';
import { ruleAdd, ruleClear, ruleExport, ruleImport, ruleList } from './rules.js';

import { activeRecordings, collectEvent, deleteRecording, listRecordings, reattach, recordTabSwitch, startRecording, stopRecording } from './ops.js';
import { debugCurrent, debugDelete, debugHistory, debugHistoryDetail, debugPerformance, debugRequest, debugStart, debugStop } from './debug.js';
import { ingestPageWebSocketEvent } from './network.js';
import { discardVideo, fetchVideo, handleRecDone, listVideos, startVideo, stopVideo, videoState } from './video.js';
import { log, warn } from './log.js';
import { cancelCommand, isCommandCancelled, registerCommand, unregisterCommand } from './command-cancel.js';
import { createDeadline } from './command-deadline.js';
import { beginCommand, endCommand } from './command-context.js';
import { installFrameGraphInvalidation } from './frame-graph.js';
import { hasHooks, ensureHooks } from './page-hooks.js';
import { ensureFirefoxBidi, isFirefoxBidiConnected } from './firefox-bidi.js';
import { setHumanState } from './human-state.js';
import { registerDaemonEventSender } from './lib/daemon-events.js';
import { bindCommandAbort, unbindCommandAbort } from './inject.js';
import { cancelledEffectState } from './browser-driver/command-deadline.js';

// Firefox 标准模式：输入走合成 DOM 事件，需显式告知 input_fidelity；--trusted 需要 Enhanced Mode。
const FIREFOX_INPUT_METHODS = new Set(['click', 'hover', 'press', 'key', 'type', 'drag', 'wheel', 'fill', 'select']);
function isFirefoxStandardMode() {
  return typeof navigator !== 'undefined' && /Firefox\//.test(navigator.userAgent || '')
    && typeof chrome !== 'undefined' && typeof chrome.debugger === 'undefined';
}
function decorateFirefoxStandardResult(method, params, result) {
  if (!isFirefoxStandardMode() || !FIREFOX_INPUT_METHODS.has(method)) return result;
  const explicitTrusted = params && params.trusted === true && (method !== 'click' || params.trustedExplicit === true);
  // Enhanced Mode：本地 BiDi 代理在线时，click/hover 的可信输入由 BiDi 派发（isTrusted=true）。
  const bidiTrusted = isFirefoxBidiConnected() && (method === 'click' || method === 'hover' || method === 'fill' || method === 'press' || method === 'drag' || method === 'wheel');
  if (explicitTrusted && !bidiTrusted) {
    const error = new Error('Firefox 标准模式不支持可信输入（需要 Enhanced Mode）');
    error.code = 'E_USER_ABORTED';
    error.data = { reason: 'trusted_input_requires_enhanced', method };
    throw error;
  }
  if (result && typeof result === 'object' && !Array.isArray(result)) {
    return { ...result, input_fidelity: result.via === 'bidi' ? 'trusted' : 'synthetic' };
  }
  return result;
}

installRecordPorts();

const RECONNECT_ALARM = 'bb-reconnect';
const ALARM_PERIOD_MINUTES = 0.5; // 30s；Chrome 120+ 允许的最小周期
const COMMAND_TIMEOUT_MS = 60000;

// 可取消的在途命令。bridge 为每条命令持有 AbortController；
// deadline 或 command.cancel 时 abort，把取消穿到 Runtime.evaluate / 下载排队。
const ABORTABLE_COMMANDS = new Set(['evaluate', 'download']);
const guardedCommands = new Map(); // commandId -> { commandId, tabId, method, controller, dispatched, settled, respond, settle }
const tabGuardedCommand = new Map(); // tabId -> commandId（同一 tab 取最近一次可取消命令）

function beginGuardedCommand(meta) {
  const commandId = meta && meta.commandId ? String(meta.commandId) : '';
  if (!commandId || !Number.isInteger(meta.tabId) || !ABORTABLE_COMMANDS.has(meta.method)) return null;
  const entry = {
    commandId,
    tabId: meta.tabId,
    method: meta.method,
    controller: new AbortController(),
    dispatched: false,
    settled: false,
    respond: meta.respond,
    settle: meta.settle,
  };
  guardedCommands.set(commandId, entry);
  tabGuardedCommand.set(meta.tabId, commandId);
  bindCommandAbort(commandId, meta.tabId, entry.controller.signal, () => { entry.dispatched = true; });
  return entry;
}

function endGuardedCommand(commandId) {
  const key = commandId == null ? '' : String(commandId);
  const entry = guardedCommands.get(key);
  if (!entry) return;
  guardedCommands.delete(key);
  if (tabGuardedCommand.get(entry.tabId) === key) tabGuardedCommand.delete(entry.tabId);
  unbindCommandAbort(key);
}

/** deadline：只 abort 底层等待，回包仍按 E_TIMEOUT（不把超时谎报成取消）。 */
function abortGuardedCommand(commandId) {
  const key = commandId == null ? '' : String(commandId);
  const entry = guardedCommands.get(key);
  if (!entry) return null;
  if (!entry.controller.signal.aborted) entry.controller.abort();
  return entry;
}

/** command.cancel：先 abort，再按“是否已派发”分类立刻回 E_CANCELLED（复用既有错误码）。 */
function cancelGuardedCommand(commandId) {
  const entry = abortGuardedCommand(commandId);
  if (!entry || entry.settled) return false;
  entry.settled = true;
  if (entry.settle) entry.settle({ state: 'cancelled' });
  if (entry.respond) {
    entry.respond({
      ok: false,
      error: {
        code: 'E_CANCELLED',
        message: entry.method + ' 已被取消',
        data: cancelledEffectState(entry.dispatched),
      },
    });
  }
  return true;
}

let client = null;
let currentSettings = null;

// 会触发页面脚本/对话框的动作（用于登记 operation 并竞速 dialog_pending）
// 会产生输入/可能触发原生弹窗的动作。只读命令（observe/read/screenshot/network/emulate…）不在此列，
// 挂起对话框期间仍然可用。
const PAGE_ACTION_METHODS = new Set([
  'navigate', 'reload', 'navigate-back', 'navigate-forward',
  'click', 'click-point', 'shadow.click', 'hover', 'fill', 'press', 'select', 'focus', 'blur', 'scroll-to',
  'drag', 'wheel', 'evaluate', 'upload', 'download',
  'plan', 'step',
]);

async function handleCommand(message) {
  const commandId = message && message.id != null ? String(message.id) : '';
  registerCommand(commandId);
  const modeTab = message && message.params && Number.isInteger(message.params.tabId) ? message.params.tabId : null;
  const mode = message && message.method ? String(message.method) : '';
  const modeWatched = modeTab != null && (typeof PAGE_ACTION_METHODS !== 'undefined' && (PAGE_ACTION_METHODS.has(mode) || ['observe','observe-frames','snapshot','get-html','read','extract','extract.discover','extract.table','cooperate.sync'].includes(mode)));
  if (modeWatched) handleCommandMode(modeTab, mode, 'begin');
 // 只有主世界钩子（fetch/XHR 补丁）生效时才需要写命令 id 属性；
 // 否则这行只是在页面 <html> 上留一个可被读到的自动化标记。
  const tagCommand = modeTab != null && typeof PAGE_ACTION_METHODS !== 'undefined' && PAGE_ACTION_METHODS.has(mode) && !pendingDialog(modeTab) && hasHooks(modeTab);
  if (tagCommand) {
    beginCommand(modeTab, commandId);
    await setPageCommandId(modeTab, commandId);
  }
  try {
    return await handleCommandInner(message);
  } finally {
    unregisterCommand(commandId);
    endGuardedCommand(commandId);
    if (tagCommand) {
      await setPageCommandId(modeTab, '');
      endCommand(modeTab, commandId);
    }
    if (modeWatched) handleCommandMode(modeTab, mode, 'end');
  }
}

async function setPageCommandId(tabId, commandId) {
  try {
    await chrome.scripting.executeScript({
      target: { tabId },
      func: (value) => {
        try {
          if (value) document.documentElement.setAttribute('data-bb-command-id', value);
          else document.documentElement.removeAttribute('data-bb-command-id');
        } catch { /* 忽略 */ }
      },
      args: [String(commandId || '')],
    });
  } catch {
 // 受限页面/已关闭标签页时忽略
  }
}

const modeCounts = new Map();
function handleCommandMode(tabId, method, phase) {
  const isSync = ['observe','observe-frames','snapshot','get-html','read','extract','extract.discover','extract.table','cooperate.sync'].includes(method);
  const current = modeCounts.get(tabId) || 0;
  if (phase === 'begin') {
    modeCounts.set(tabId, current + 1);
    if (current === 0) updateTakeoverMode(tabId, isSync ? 'syncing' : 'acting');
  } else {
    const next = Math.max(0, current - 1);
    if (next === 0) modeCounts.delete(tabId); else modeCounts.set(tabId, next);
    if (next === 0) updateTakeoverMode(tabId, 'ready');
  }
}

function updateTakeoverMode(tabId, mode) {
  const state = getTakeoverState(tabId);
  if (!state || !state.sessionId) return;
  if (state.mode === mode) return;
  setTakeoverState(tabId, { mode });
  showTakeover(tabId, { mode }).catch(() => {});
}

async function handleCommandInner(message) {
  const id = message.id != null ? message.id : '';
  const method = message.method;
  const params = message.params && typeof message.params === 'object' ? message.params : {};
  if (id) params.commandId = String(id);
  const tabId = Number.isInteger(params.tabId) ? params.tabId : null;
  if (tabId != null && id) beginCommand(tabId, String(id));
  const timeoutMs =
    Number.isFinite(message.timeoutMs) && message.timeoutMs > 0
      ? message.timeoutMs
      : Number.isFinite(params.timeoutMs) && params.timeoutMs > 0
        ? params.timeoutMs
        : COMMAND_TIMEOUT_MS;

  log('收到命令 ' + method + ' id=' + id + ' tabId=' + (tabId != null ? tabId : '-'));
  if (currentSettings && currentSettings.auditEnabled === true) {
    void recordAudit({ ts: Date.now(), commandId: String(id), method, tabId, sessionId: params.sessionId || null, url: redactUrl(params.url || params.selector || '') || null });
  }

 // 有挂起的原生对话框时，新的"输入类"动作不派发（dispatched=false）；只读命令放行
  if (tabId != null && PAGE_ACTION_METHODS.has(method)) {
    const pending = pendingDialog(tabId);
    if (pending) {
      const sent = client ? client.sendJson({
        type: 'res',
        id,
        ok: false,
        error: {
          code: 'E_DIALOG_PENDING',
          message: '该标签页有未处理的对话框（' + pending.type + '）：' + pending.message,
          data: { dialog: pending, dispatched: false },
        },
      }) : false;
      log('命令被挂起对话框挡住 ' + method + ' id=' + id + (sent ? '' : '（发送失败）'));
      return;
    }
  }

  let operation = null;
  if (tabId != null && PAGE_ACTION_METHODS.has(method)) {
    operation = registerOperation({
      id: (crypto.randomUUID ? crypto.randomUUID() : String(Date.now())),
      method,
      tabId,
      startedAt: Date.now(),
      settled: false,
      state: 'running',
      payload: null,
      waiters: [],
      cancelled: false,
    });
  }

  let settled = false;
  let unsubscribe = null;
  let guard = null;
  const deadline = createDeadline(timeoutMs, method);
  const respond = (payload) => {
    if (settled) return;
    settled = true;
    if (guard) guard.settled = true;
    deadline.cancel();
    const sent = client ? client.sendJson({ type: 'res', id, ...payload }) : false;
    log('命令回包 ' + method + ' id=' + id + ' ok=' + payload.ok + (sent ? '' : '（发送失败）'));
  };

  if (method === 'cancel') {
    const cancelled = cancelCommand(params.rpc_id);
 // 被取消的是可取消的在途命令：abort 底层等待，并按是否已派发立刻回 E_CANCELLED。
    const aborted = cancelGuardedCommand(params.rpc_id);
    respond({ ok: true, result: { ok: true, cancelled: cancelled || aborted } });
    return;
  }

  let operationSettled = false;
  const settleCommandOperation = (payload) => {
    if (!operation || operationSettled) return;
    operationSettled = true;
    settleOperation(operation, payload);
  };
  guard = beginGuardedCommand({ commandId: String(id ?? ''), tabId, method, respond, settle: settleCommandOperation });

 // 对话框竞速：先订阅再执行动作，动作被弹窗挡住时立刻回 dialog_pending
  let resolveDialog = null;
  const dialogPromise = new Promise((resolve) => { resolveDialog = resolve; });
  if (operation) {
    unsubscribe = onDialogOpened(tabId, (dialog) => resolveDialog({ dialog }));
  }

  const runPromise = runSerialized(method, params)
    .then((result) => {
      const decorated = decorateFirefoxStandardResult(method, params, result);
      settleCommandOperation({ state: 'completed', result: decorated });
      return { ok: true, result: decorated };
    })
    .catch((error) => {
      const wire = toWireError(error);
      settleCommandOperation({ state: 'failed', error: wire });
      return { ok: false, error: wire };
    });

  let winner = null;
  try {
    winner = await Promise.race([runPromise, dialogPromise, deadline.promise]);
  } catch (error) {
    winner = { ok: false, error: toWireError(error) };
  }

  if (deadline.expired) {
    const aborted = abortGuardedCommand(String(id));
    cancelCommand(String(id));
    settleCommandOperation({ state: 'failed', error: { code: 'E_TIMEOUT', message: method + ' 超时' } });
    respond({
      ok: false,
      error: {
        code: 'E_TIMEOUT',
        message: '扩展执行 ' + method + ' 超过 ' + deadline.limit + 'ms',
 // 已 aborted 的在途命令带出副作用分类（未派发 none / 已派发 unknown）。
        ...(aborted ? { data: cancelledEffectState(aborted.dispatched) } : {}),
      },
    });
    if (unsubscribe) unsubscribe();
    return;
  }
  deadline.cancel();

  if (winner && winner.dialog) {
    respond({
      ok: false,
      error: {
        code: 'E_DIALOG_PENDING',
        message: '页面弹出了原生对话框：' + winner.dialog.message,
        data: {
          dialog: winner.dialog,
          operationId: operation.id,
          dispatched: true,
          method,
        },
      },
    });
  } else {
    respond(winner);
  }
  if (unsubscribe) unsubscribe();
}

async function handleDaemonEvent(message) {
  const event = message && message.event;
  const params = (message && message.params) || {};
  if (event === 'takeover.state' && Number.isInteger(params.tabId)) {
 // takeover.state 的应用逻辑在 takeover.js（含“交还窗口内丢弃尾随 auto pause”）。
    const { state } = applyDaemonTakeoverState(params.tabId, params);
    await showTakeover(params.tabId, state).catch(() => {});
    return;
  }
  if (event === 'takeover.hide' && Number.isInteger(params.tabId)) {
    clearTakeoverState(params.tabId);
    await hideTakeover(params.tabId).catch(() => {});
  }
}

function getClient() {
  if (!client) client = new BridgeSocket({ onCommand: handleCommand, onEvent: handleDaemonEvent });
  return client;
}

// 其它模块（帮助完成 / cooperate handback / 接管恢复）通过这个出口向 daemon 发事件，
// 避免它们直接依赖 bridge（会形成循环），也避免 MV3 里同上下文 sendMessage 不回传的问题。
registerDaemonEventSender((event, params) => {
  getClient().sendJson({ type: 'event', event, params: params && typeof params === 'object' ? params : {} });
});

/** 弹窗/设置页发来的消息（MV3 里必须同步返回 true 才能异步 sendResponse）。 */
async function activeTabId() {
  try {
    const tabs = await chrome.tabs.query({ active: true });
    const httpTab = tabs.find((item) => item.id && /^https?:/i.test(item.url || ''));
    if (httpTab) return httpTab.id;
    return tabs.length ? tabs[0].id : null;
  } catch {
    return null;
  }
}

const MESSAGE_HANDLERS = {
  'bb.takeover.stop': (message, sender) => {
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { ok: false, error: '没有标签页上下文' };
    void setCooperationBlocked(tabId, false, controlGeneration(tabId));
    getClient().sendJson({ type: 'event', event: 'takeover.stop', params: { tabId } });
    return { ok: true };
  },
  'bb.takeover.pause': async (message, sender) => {
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { ok: false, error: '没有标签页上下文' };
    const paused = message.paused === true;
    getClient().sendJson({ type: 'event', event: 'takeover.pause', params: { tabId, paused } });
    setTakeoverState(tabId, { paused });
    const settings = await readSettings().catch(() => null);
    if (settings && settings.cooperationGuard === true) {
      void setCooperationBlocked(tabId, !paused, controlGeneration(tabId));
    }
    return { ok: true, paused };
  },
  'bb.takeover.minimized': async (message, sender) => {
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { ok: false, error: '没有标签页上下文' };
    const minimized = message.minimized === true;
    setTakeoverState(tabId, { minimized });
 // 立即按新状态重渲染；导航时浮层重建也会读到这份状态。
    try { await showTakeover(tabId, getTakeoverState(tabId)); } catch { /* 页面可能已关闭 */ }
    return { ok: true, minimized };
  },
  'bb.state': () => popupState(getClient()),
  'bb.audit.list': (message) => listAudit(message || {}),
  'bb.audit.clear': () => clearAudit(),
  'bb.capture': (message) => capture(
    message.mode === 'auto' ? 'auto' : 'visible',
    { preview: message.preview === true, tabId: message.tabId },
  ),
  'bb.manual.stitch': async () => {
    const result = await manualSave();
    if (!result || result.ok === false) return result || { ok: false, error: '拼接失败' };
    return { ok: true, dataUrl: result.dataUrl, frames: result.frames, width: result.width, height: result.height };
  },
  'bb.file.save': async (message) => {
    if (!message || typeof message.dataUrl !== 'string') return { ok: false, error: '缺少 dataUrl' };
    return saveDataUrlImage(message.dataUrl, message.prefix || 'shot');
  },
  'bb.manual.start': (message) => manualStart({ tabId: message.tabId }),
  'bb.manual.finish': async () => {
    const tabId = await activeTabId();
    const result = await manualSave();
    if (!result || result.ok === false) return result || { ok: false, error: '拼接失败' };
    try { await chrome.storage.session.set({ 'bb.longshot.last': { dataUrl: result.dataUrl, width: result.width, height: result.height, ts: Date.now() } }); } catch { /* 忽略 */ }
    if (tabId != null) await hideManualOverlay(tabId).catch(() => {});
    try { await chrome.tabs.create({ url: chrome.runtime.getURL('ui/longshot.html') }); } catch { /* 忽略 */ }
    return { ok: true, frames: result.frames, width: result.width, height: result.height };
  },
  'bb.manual.cancel': async () => {
    const tabId = await activeTabId();
    if (tabId != null) await hideManualOverlay(tabId).catch(() => {});
    return { ok: true };
  },
  'bb.manual.frame': (message) => manualFrame({ tabId: message.tabId }),
  'bb.manual.save': async () => {
    const result = await manualSave();
    if (!result || result.ok === false) return result || { ok: false, error: '拼接失败' };
    const filename = await saveDataUrl(result.dataUrl, 'stitch');
    return { ok: true, filename, frames: result.frames, width: result.width, height: result.height };
  },
  'bb.video.start': async (message) => {
    const tabId = await activeTabId();
    if (!tabId) return { ok: false, error: '没有可录制的标签页' };
    return startVideo({ tabId, durationMs: message && message.durationMs });
  },
  'bb.video.stop': (message) => stopVideo(message && message.recordingId),
  'bb.video.list': () => listVideos(),
  'bb.video.state': () => videoState(),
  'bb.debug.start': async (message) => {
    const tabId = await activeTabId();
    if (!tabId) return { ok: false, error: '没有可采集的标签页' };
    return debugStart({ tabId, bodies: message && message.bodies === true });
  },
  'bb.debug.stop': async () => {
    const tabId = await activeTabId();
    if (!tabId) return { ok: false, error: '没有可停止的标签页' };
    return debugStop({ tabId });
  },
  'bb.debug.current': () => debugCurrent({}),
  'bb.record.start': async () => {
    const tabId = await activeTabId();
    if (!tabId) return { ok: false, error: '没有可录制的标签页' };
    return startRecording({ tabId });
  },
  'bb.record.stop': async () => {
    const tabId = await activeTabId();
    if (!tabId) return { ok: false, error: '没有可停止的标签页' };
    return stopRecording({ tabId });
  },
  'bb.record.list': () => listRecordings(),
  'bb.record.status': (message, sender) => {
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { active: false };
    const hit = (activeRecordings().active || []).find((item) => item.tabId === tabId);
    return hit ? { active: true, startedAt: hit.startedAt } : { active: false };
  },
  'bb.longshot.capture': async () => {
    const result = await capture('auto', { preview: false });
    try { await chrome.storage.session.set({ 'bb.longshot.last': { dataUrl: result.dataUrl, width: result.width, height: result.height, ts: Date.now() } }); } catch { /* 忽略 */ }
    return result;
  },
  'bb.reconnect': () => {
    const socket = getClient();
    socket.stop();
    socket.start();
    return { ok: true };
  },
  'bb.connection': async (message) => {
    const enabled = message.enabled !== false;
    currentSettings = await writeSettings({ connectionEnabled: enabled });
    const socket = getClient();
    if (enabled) socket.start();
    else socket.stop();
    return { ok: true, connected: enabled };
  },
  'bb.settings.set': async (message) => {
    const patch = message.patch && typeof message.patch === 'object' ? message.patch : {};
    const previousControlHint = currentSettings ? currentSettings.controlHint : undefined;
    currentSettings = await writeSettings(patch);
    if (Object.prototype.hasOwnProperty.call(patch, 'controlHint') || previousControlHint !== currentSettings.controlHint) {
      void syncControlHintsVisible(currentSettings.controlHint !== false).catch(() => {});
    }
    const socket = getClient();
    socket.sendJson({
      type: 'event',
      event: 'settings',
      params: {
        label: currentSettings.instanceLabel,
        borrowConfirm: currentSettings.borrowConfirm,
        allowHelp: currentSettings.allowHelp,
        pageGuard: currentSettings.pageGuard,
        controlHint: currentSettings.controlHint,
        cooperationGuard: currentSettings.cooperationGuard,
        auditEnabled: currentSettings.auditEnabled,
        connectionEnabled: currentSettings.connectionEnabled,
        longShotMode: currentSettings.longShotMode,
      },
    });
    return { ok: true, settings: currentSettings };
  },
  'bb.cooperation.point': (message, sender) => {
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { ok: false };
    const x = Number(message && message.x);
    const y = Number(message && message.y);
    if (!Number.isFinite(x) || !Number.isFinite(y)) return { ok: false };
    void showTargetMarker(tabId, x, y).catch(() => {});
    return { ok: true };
  },
  'bb.ws.event': (message, sender) => ingestPageWebSocketEvent(message, sender),
  'bb.human.input': (message, sender) => reportHumanEvent('human.input', message, sender),
  'bb.human.blur': (message, sender) => reportHumanEvent('human.blur', message, sender),
  // BFCache 恢复对账：页面整体从冻结快照回来时，按 probe 收起“请求已结束”的浮层，
  // 仍活跃的浮层不动；对账失败只当页面异常，回包里绝不重新展示任何浮层。
  'bb.overlay.pageshow': async (message, sender) => {
    const at = Date.now();
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { closed: [], at };
    let closed = [];
    try {
      const result = reconcileOverlays(tabId);
      closed = result && Array.isArray(result.closed) ? result.closed.map(String) : [];
    } catch {
      closed = [];
    }
    if (closed.length) {
      try {
        await chrome.scripting.executeScript({
          target: { tabId, frameIds: [0] },
          func: (kinds) => {
            const HOST_IDS = {
              help: ['__bb_help_host', '__bb_help_highlight'],
              record: ['__bb_record_host'],
              borrow: ['__bb_borrow_modal', '__bb_borrow_toast_host'],
              takeover: ['__bb_takeover_host'],
            };
            const ids = new Set();
            for (const kind of kinds) {
              for (const id of HOST_IDS[kind] || []) ids.add(id);
            }
            for (const id of ids) {
              const node = document.getElementById(id) || (id === '__bb_takeover_host' ? document.querySelector('[data-bb-ui="takeover"]') : null);
              if (node) node.remove();
            }
            if (kinds.includes('help')) document.querySelectorAll('[data-bb-help-extra]').forEach((el) => el.remove());
          },
          args: [closed],
        });
      } catch {
 // 页面可能已关闭/受限：清 DOM 失败不影响页面本身
      }
    }
    return { closed, at };
  },
  'bb.devices.list': () => ({ ok: true, devices: listCredentials() }),
  'bb.devices.revoke': (message) => ({ ok: true, removed: message && message.all === true ? revokeAllCredentials() : revokeCredential(message && message.daemonId, message && message.deviceId) }),
  'bb.ops.start': (message) => startRecording({ tabId: message.tabId }),
  'bb.longshot.last': async () => {
    const stored = await chrome.storage.session.get('bb.longshot.last');
    return { ok: true, last: (stored && stored['bb.longshot.last']) || null };
  },
  'bb.ops.stop': (message) => stopRecording({ tabId: message.tabId }),
  'bb.ops.list': () => listRecordings(),
  'bb.ops.delete': (message) => deleteRecording({ id: message.id }),
  'bb.ops.active': () => activeRecordings(),
  'bb.debug.start': (message) => debugStart({ tabId: message.tabId, bodies: message.bodies === true, name: message.name }),
  'bb.debug.stop': (message) => debugStop({ tabId: message.tabId }),
  'bb.debug.current': (message) => debugCurrent({ tabId: message.tabId }),
  'bb.debug.request': (message) => debugRequest({ tabId: message.tabId, id: message.id }),
  'bb.debug.performance': (message) => debugPerformance({ tabId: message.tabId }),
  'bb.debug.history': () => debugHistory(),
  'bb.debug.history.detail': (message) => debugHistoryDetail({ id: message.id }),
  'bb.debug.delete': (message) => debugDelete({ id: message.id }),
  'bb.debug.rule_list': (message) => ruleList({ tabId: message.tabId }),
  'bb.debug.rule_add': (message) => ruleAdd({ tabId: message.tabId, rule: message.rule }),
  'bb.debug.rule_clear': (message) => ruleClear({ tabId: message.tabId }),
  'bb.debug.rule_export': (message) => ruleExport({ tabId: message.tabId }),
  'bb.debug.rule_import': (message) => ruleImport({ tabId: message.tabId, rules: message.rules }),
  'bb.debug.replay': async (message) => {
    const result = await replayDebugCommand({ tabId: message.tabId, id: message.id, overrides: message.overrides });
    return { ok: true, ...result };
  },
  'bb.rec.start': (message) => startVideo({
    tabId: message.tabId,
    durationMs: message.durationMs,
    quality: message.quality,
  }),
  'bb.rec.stop': (message) => stopVideo(message.recordingId),
  'bb.video.fetch': (message) => fetchVideo({ recording: message.recording }),
  'bb.video.list': () => listVideos(),
  'bb.video.discard': (message) => discardVideo({ recording: message.recording }),
  'bb.rec.state': () => videoState(),
  'bb.operation.await': (message) => awaitOperation(message.id, message.timeoutMs),
  'bb.operation.cancel': (message) => cancelOperation(message.id),
  'bb.dialog.status': (message) => dialogStatus({ tabId: message.tabId }),
  'bb.dialog.accept': (message) => dialogAccept({ tabId: message.tabId, id: message.id, text: message.text }),
  'bb.dialog.dismiss': (message) => dialogDismiss({ tabId: message.tabId, id: message.id }),
  'bb.daemon.call': async (message) => {
    const socket = getClient();
    if (!socket.isOpen()) return { ok: false, error: 'daemon 未连接' };
    try {
      const result = await socket.call(message.method, message.params, message.timeoutMs);
      return { ok: true, result };
    } catch (error) {
      return { ok: false, error: String((error && error.message) || error) };
    }
  },
  'bb.human.activity': (message, sender) => {
    const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
    if (tabId == null) return { ok: false };
    setHumanState(tabId, {
      ...(message && message.state && typeof message.state === 'object' ? message.state : {}),
      frameId: sender && Number.isInteger(sender.frameId) ? sender.frameId : 0,
      at,
    });
    return { ok: true };
  },
  'bb.borrow.request': (message) => notifyActionRequest('borrow', message),
  'bb.borrow.clear': (message) => {
    clearActionNotification('borrow', message && message.requestId);
    return { ok: true };
  },
  'bb.help.request': (message) => notifyActionRequest('help', message),
  'bb.notifications': async (message) => {
    const stored = await chrome.storage.local.get('bb.notifications').catch(() => ({}));
    if (message && message.clear === true) {
      await chrome.storage.local.set({ 'bb.notifications': [] });
      return { ok: true, notifications: [] };
    }
    const list = Array.isArray(stored && stored['bb.notifications']) ? stored['bb.notifications'] : [];
    return { ok: true, notifications: list };
  },
};

async function clearHumanOverlay(tabId, kind) {
  if (!Number.isInteger(tabId)) return;
  try {
    await chrome.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      func: (which) => {
        const ids = which === 'help'
          ? ['__bb_help_host', '__bb_help_highlight']
          : ['__bb_borrow_modal'];
        for (const id of ids) {
          const node = document.getElementById(id);
          if (node) node.remove();
        }
      },
      args: [kind],
    });
  } catch {
 // 页面可能已关闭/受限
  }
}

function installNotificationActions() {
  if (!chrome.notifications) return;
  chrome.notifications.onButtonClicked.addListener((notificationId, buttonIndex) => {
    const entry = getActionNotification(notificationId);
    if (!entry) return;
    clearActionNotificationById(notificationId);
    if (entry.kind === 'help') {
      resolveHumanDecision({ requestId: entry.requestId, action: buttonIndex === 1 ? 'done' : 'skip' });
    } else {
 // 按钮顺序与系统通知一致：Allow 是第 0 个，Deny 是第 1 个。
      resolveHumanDecision({ requestId: entry.requestId, allow: buttonIndex === 0 });
    }
    clearHumanOverlay(entry.tabId, entry.kind).catch(() => {});
  });
  chrome.notifications.onClicked.addListener((notificationId) => {
    const entry = getActionNotification(notificationId);
    if (entry) {
      clearActionNotificationById(notificationId);
      chrome.tabs.update(entry.tabId, { active: true }).catch(() => {});
      chrome.tabs.get(entry.tabId).then((tab) => chrome.windows.update(tab.windowId, { focused: true })).catch(() => {});
      return;
    }
    if (typeof chrome.action.openPopup === 'function') chrome.action.openPopup().catch(() => {});
  });
}
/** 追加一条扩展内通知（弹窗铃铛里看），同时发系统通知。 */
export async function pushNotification(level, text) {
  try {
    const stored = await chrome.storage.local.get('bb.notifications');
    const list = Array.isArray(stored && stored['bb.notifications']) ? stored['bb.notifications'] : [];
    const item = { id: crypto.randomUUID(), at: Date.now(), level: level || 'info', text: String(text || '') };
    list.unshift(item);
    await chrome.storage.local.set({ 'bb.notifications': list.slice(0, 50) });
    systemNotification('bb-info-' + item.id, { message: item.text, priority: level === 'error' ? 2 : 1 });
  } catch {
 // 通知只是锦上添花，失败忽略
  }
}

function installMessageBridge() {
  chrome.runtime.onMessage.addListener((message, sender, sendResponse) => {
    const type = message && message.type;
    if (message && message.target === 'offscreen') return false;
    if (type === 'bb.page.ensure') {
      const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
      const frameId = sender && Number.isInteger(sender.frameId) ? sender.frameId : 0;
      if (tabId == null) { sendResponse({ ok: false }); return false; }
      chrome.scripting.executeScript({ target: { tabId, frameIds: [frameId] }, world: 'ISOLATED', files: ['injected/page-lib.js'] })
        .then(() => sendResponse({ ok: true }))
        .catch(() => sendResponse({ ok: false }));
      return true;
    }
    if (type === 'bb.rec.done') {
      handleRecDone(message);
      const mb = message.bytes ? (message.bytes / (1024 * 1024)).toFixed(1) + ' MB' : '视频';
      pushNotification('info', '录制已保存：' + mb);
      sendResponse({ ok: true });
      return false;
    }
    if (type === 'bb.rec.error') {
      pushNotification('error', '录制失败：' + (message.error || '未知错误'));
      sendResponse({ ok: true });
      return false;
    }
    if (type === 'bb.ops.event') {
      handleRecordEvent(message, sender);
      sendResponse({ ok: true });
      return false;
    }
    if (type === 'bb.borrow.decision') {
      clearActionNotification('borrow', message && message.requestId);
      const handled = resolveHumanDecision(message);
      pushNotification(message.allow ? 'info' : 'warn', message.allow ? '已允许接管标签页' : '已拒绝接管标签页');
      sendResponse({ ok: handled });
      return false;
    }
    if (type === 'bb.record.finish') {
      const tabId = sender && sender.tab && Number.isInteger(sender.tab.id) ? sender.tab.id : null;
      if (tabId != null) {
        hideRecordOverlay(tabId).catch(() => {});
        stopRecording({ tabId }).catch(() => {});
        pushNotification('info', '操作录制已结束');
      }
      sendResponse({ ok: true });
      return false;
    }
    if (type === 'bb.help.resolved') {
      const handled = resolveHumanDecision(message);
      pushNotification('info', message.action === 'done' ? '人工协助已完成' : '人工协助被跳过');
      sendResponse({ ok: handled });
      return false;
    }
    const handler = type ? MESSAGE_HANDLERS[type] : null;
    if (!handler) return false;
    Promise.resolve()
      .then(() => handler(message, sender))
      .then((result) => sendResponse(result && typeof result === 'object' ? result : { ok: true, result }))
      .catch((error) => sendResponse({ ok: false, error: String((error && error.message) || error) }));
    return true;
  });
}

/** 页面守卫：外部/手动新建的标签页落进 agent 窗口时，移回用户窗口。 */
function installPageGuard() {
  chrome.tabs.onCreated.addListener((tab) => {
    Promise.resolve()
      .then(async () => {
        if (!tab || !Number.isInteger(tab.id)) return;
        if (consumeSelfCreated(tab.id)) return;
 // 自己刚建的 Agent 窗口（tab 标记还没落上）不能被当成外部标签页移走。
        if (isSelfCreatedWindow(tab.windowId)) return;
        const settings = await readSettings();
        if (!settings.pageGuard) return;
        const agentWindows = await readAgentWindows();
        if (!agentWindows.includes(tab.windowId)) return;
        const agentSet = new Set(agentWindows);
        const openerId = tab.openerTabId;
        if (Number.isInteger(openerId)) {
          try {
            const opener = await chrome.tabs.get(openerId);
            if (opener && agentSet.has(opener.windowId)) {
              markSelfCreated(tab.id);
              await markControlledTab(tab.id);
              return;
            }
          } catch {
 // opener 已关闭：按外部标签页处理
          }
        }
        const windows = await chrome.windows.getAll({ populate: false });
        const userWindows = windows.filter((item) => !agentSet.has(item.id) && item.type === 'normal');
 // 二次确认（await 之后）：刚建好的 Agent 窗口此时已被登记；且单标签窗口是
 // 新建 Agent Window 的正常形态，不能当成"落进 agent 窗口的外部标签页"移走。
        if (isSelfCreatedWindow(tab.windowId)) return;
        const liveAgentWindows = new Set(await readAgentWindows());
        if (!liveAgentWindows.has(tab.windowId)) return;
        const tabsInWindow = await chrome.tabs.query({ windowId: tab.windowId });
        if (tabsInWindow.length <= 1) return;
        const target =
          userWindows.find((item) => item.focused) ||
          userWindows.find((item) => item.state !== 'minimized') ||
          userWindows[0];
        if (target) {
          await chrome.tabs.move(tab.id, { windowId: target.id, index: -1 });
          log('页面守卫：tab ' + tab.id + ' 移回用户窗口 ' + target.id);
        } else {
          const created = await chrome.windows.create({ tabId: tab.id, focused: false });
          log('页面守卫：没有用户窗口，为 tab ' + tab.id + ' 新建窗口 ' + (created && created.id));
        }
      })
      .catch((error) => warn('页面守卫处理失败', error && error.message));
  });
}

/** 设置变化时把实例名与自动化开关同步给 daemon。 */
let connectionReconnectTimer = null;

function reportHumanEvent(event, message, sender) {
  const fromSender = sender && sender.tab ? sender.tab.id : undefined;
  const tabId = Number.isInteger(fromSender) ? fromSender : (message && Number.isInteger(message.tabId) ? message.tabId : null);
  if (!Number.isInteger(tabId)) return { ok: false };
 // Agent 命令执行期间（含 trusted 输入/文件选择器点击）的自产事件不算人工接管。
  if (event === 'human.input' && isAgentInputWindow(tabId, message && message.at)) return { ok: true, ignored: 'agent-input' };
  try {
    getClient().sendJson({ type: 'event', event, params: { tabId, at: Date.now() } });
  } catch { /* daemon 离线时忽略 */ }
  return { ok: true };
}
function installSettingsSync() {
  subscribeSettings((settings) => {
    const previous = currentSettings || {};
    const connectionChanged = previous.daemonUrl !== settings.daemonUrl || previous.daemonToken !== settings.daemonToken;
    currentSettings = settings;
    if (previous.controlHint !== settings.controlHint) {
      void syncControlHintsVisible(settings.controlHint !== false).catch(() => {});
    }
    const socket = getClient();
    socket.sendJson({
      type: 'event',
      event: 'settings',
      params: {
        label: settings.instanceLabel,
        borrowConfirm: settings.borrowConfirm,
        allowHelp: settings.allowHelp,
        pageGuard: settings.pageGuard,
        longShotMode: settings.longShotMode,
        connectionEnabled: settings.connectionEnabled,
        controlHint: settings.controlHint,
        cooperationGuard: settings.cooperationGuard,
        daemonUrl: settings.daemonUrl,
      },
    });
    if (connectionChanged) {
      log('连接设置变化，稍后重新连接 daemon');
 // 去抖：连续改设置只重连一次，且等当前 RPC 回包发出后再重连
      if (connectionReconnectTimer) clearTimeout(connectionReconnectTimer);
      connectionReconnectTimer = setTimeout(() => {
        connectionReconnectTimer = null;
        try {
          socket.reconnect();
        } catch (error) {
          warn('重连失败', error && error.message);
        }
      }, 800);
    }
  });
}

/**
 * 所有 chrome.* 事件监听必须在 service worker 顶层同步注册（MV3 唤醒时事件只等首轮脚本执行），
 * 因此这里刻意不 await 任何异步操作，storage 读取放到后面。
 */
function registerListeners() {
  installNotificationActions();
  if (chrome.idle && typeof chrome.idle.onStateChanged?.addListener === 'function') {
    try { chrome.idle.setDetectionInterval(60); } catch { /* 环境不支持时忽略 */ }
    chrome.idle.onStateChanged.addListener((state) => {
      if (state !== 'active') return;
      if (currentSettings && currentSettings.connectionEnabled === false) return;
      const socket = getClient();
      if (socket.isOpen()) return;
      log('系统空闲恢复，尝试重连 daemon');
      socket.ensureConnected();
    });
  }
  chrome.alarms.onAlarm.addListener((alarm) => {
    if (alarm.name !== RECONNECT_ALARM) return;
    if (currentSettings && currentSettings.connectionEnabled === false) return;
    const socket = getClient();
    if (socket.isOpen()) return;
    log('alarm 兜底触发：WebSocket 不在线，立即重连');
    socket.ensureConnected();
  });

  chrome.runtime.onInstalled.addListener((details) => {
    log('扩展已安装/更新 reason=' + details.reason + ' version=' + chrome.runtime.getManifest().version);
    if (currentSettings && currentSettings.connectionEnabled === false) return;
    getClient().ensureConnected();
  });

  chrome.runtime.onStartup.addListener(() => {
    log('浏览器启动，扩展唤醒');
    if (currentSettings && currentSettings.connectionEnabled === false) return;
    getClient().ensureConnected();
  });

 // 录制中页面导航后补挂记录器
  chrome.tabs.onUpdated.addListener((tabId, info) => {
    if (info.status === 'loading' || info.url) noteNavigation(tabId);
    if (info.status === 'complete') {
      reattach(tabId).catch(() => {});
      reinjectRules(tabId);
      refreshTakeoverForTab(tabId).catch(() => {});
    }
  });

 // 录制中切换标签页：记 tab-switch 步骤（原标签页的记录器继续保留）
  chrome.tabs.onActivated.addListener((info) => {
    if (!info) return;
    if (Number.isInteger(info.tabId)) recordTabSwitch(info.tabId).catch(() => {});
 // 借用确认面跟随当前活动标签：模态 ↔ Toast。
    if (Number.isInteger(info.windowId)) void rehomeBorrowUi(info.windowId);
  });

 // tab 关闭事件上报 daemon（PROTOCOL.md §3.4）
  chrome.tabs.onRemoved.addListener((tabId, removeInfo) => {
    const windowId = removeInfo && Number.isInteger(removeInfo.windowId) ? removeInfo.windowId : null;
    const isWindowClosing = Boolean(removeInfo && removeInfo.isWindowClosing === true);
    log('tab 关闭 tabId=' + tabId + ' windowId=' + (windowId === null ? '?' : windowId) + (isWindowClosing ? ' isWindowClosing' : ''));
    // 清理该 tab 的所有死缓存（control 状态 / 受控集合 / 输入租约 / 观察/帧/引用/接管/对话框等）。
    forgetTabCaches(tabId);
    getClient().sendJson({ type: 'event', event: 'tab-removed', params: { tabId, ...(windowId === null ? {} : { windowId }), isWindowClosing } });
  });

  // Chrome 标签页替换（prerender / Memory Saver 的 tabs.onReplaced）：扩展先迁移本地状态，
  // 再通知 daemon 迁移 session.tabId / IntentLedger 冻结 / runLog / 租约 / 队列键。
  chrome.tabs.onReplaced?.addListener((addedTabId, removedTabId) => {
    Promise.resolve()
      .then(async () => {
        if (!Number.isInteger(addedTabId) || !Number.isInteger(removedTabId)
          || addedTabId <= 0 || removedTabId <= 0 || addedTabId === removedTabId) {
          log('忽略非法 tab 替换事件 added=' + addedTabId + ' removed=' + removedTabId);
          return;
        }
        migrateTabCaches(addedTabId, removedTabId);
        // 受控集合 / tab 策略 / 别名 / 移动追踪：先写新 id，再清旧 id。
        await Promise.allSettled([
          replaceControlledTab(removedTabId, addedTabId),
          migrateTabState(removedTabId, addedTabId),
        ]);
        // 事件不带 session_id：daemon 按连接实例 owner + removedTabId 解析受影响的会话（含共享会话）。
        let info = null;
        try { info = await chrome.tabs.get(addedTabId); } catch { info = null; }
        const nextWindowId = info && Number.isInteger(info.windowId) ? info.windowId : undefined;
        getClient().sendJson({
          type: 'event',
          event: 'tab-replaced',
          params: {
            removedTabId,
            addedTabId,
            ...(nextWindowId === undefined ? {} : { windowId: nextWindowId }),
            ...(info && typeof info.url === 'string' ? { url: info.url } : {}),
            ...(info && typeof info.title === 'string' ? { title: info.title } : {}),
          },
        });
        log('tab 替换：' + removedTabId + ' → ' + addedTabId + '（已迁移扩展缓存并通知 daemon）');
      })
      .catch((error) => warn('tab 替换处理失败', error && error.message));
  });

  // Firefox 标准模式：在受控标签页提交后尽早安装 MAIN world hook（console 等），
  // 与外部实现一致：能覆盖 body 之后的日志，<head> 同步日志仍可能错过。
  try {
    if (chrome.webNavigation && chrome.webNavigation.onCommitted) {
      chrome.webNavigation.onCommitted.addListener((details) => {
        if (!details || details.frameId !== 0) return;
        if (typeof navigator === 'undefined' || !/Firefox\//.test(navigator.userAgent || '')) return;
        void (async () => {
          try {
            const tab = await chrome.tabs.get(details.tabId);
            const windows = await readAgentWindows();
            if (windows.includes(tab.windowId)) await ensureHooks(details.tabId);
          } catch {
            // 忽略受限页面/已关闭标签页
          }
        })();
      });
    }
  } catch {
    // 测试环境可能没有 webNavigation
  }

  installMessageBridge();
  installPageGuard();
  installFrameGraphInvalidation();
  installSettingsSync();
}

function bootstrap() {
  const manifest = chrome.runtime.getManifest();
  log('BridgeDeck扩展启动 version=' + manifest.version);
  const socket = getClient();
  registerListeners();
  if (typeof navigator !== 'undefined' && /Firefox\//.test(navigator.userAgent || '')) {
    // Enhanced Mode：若本地 BiDi 代理运行，扩展接管代理会话；标准模式连接失败静默重试。
    void ensureFirefoxBidi().catch(() => {});
  }
  chrome.alarms.create(RECONNECT_ALARM, { periodInMinutes: ALARM_PERIOD_MINUTES }).catch((error) => {
    warn('创建重连 alarm 失败', error && error.message);
  });

 // 首轮同步执行结束；之后异步恢复上次的 instanceId（作为 hello 提示），再建立连接。
 // instanceId 存在 local（而不是 session）：reload / 浏览器重启后仍是同一个实例，
 // daemon 能沿用该 instanceId 并恢复既有会话，不会把会话变成"所属实例已断开"。
  readSettings()
    .then((settings) => {
      currentSettings = settings;
      if (settings.connectionEnabled !== false) {
        chrome.storage.local
          .get('bb.instanceId')
          .then((stored) => {
            if (stored && stored['bb.instanceId']) socket.instanceId = stored['bb.instanceId'];
          })
          .catch((error) => {
            warn('读取 instanceId 失败', error && error.message);
          })
          .finally(() => socket.start());
      } else {
        log('连接开关已关闭：不自动连接 daemon');
      }
    })
    .catch((error) => {
      warn('读取设置失败，按默认连接', error && error.message);
      socket.start();
    });
}

bootstrap();
