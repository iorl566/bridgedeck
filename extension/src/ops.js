// src/ops.js —— 操作录制：把用户在页面上的点击/输入/导航记成 JSON，供 Agent 参考
import { execPage } from './inject.js';
import { log } from './log.js';
import { ensureRecordContentScript, releaseRecordContentScript } from './content-inject.js';
import { showRecordOverlay, hideRecordOverlay } from './record-overlay.js';
import { clearCooperationPassthroughs } from './cooperation.js';
import { captureStepShot, MAX_SHOTS } from './lib/record-step-shot.js';
import { recorderFunc } from './lib/record-injected-recorder.js';
import { networkList, networkStart, networkStop } from './network.js';

const RECORDINGS_KEY = 'bb.ops.recordings';
const MAX_EVENTS = 500;
const MAX_RECORDINGS = 20;
// record.await：轮询间隔 100–200ms（足够及时，又不会把事件循环打满）。
const AWAIT_POLL_MS = 150;
// 与 record.await 的 timeout_ms 缺省口径一致：30s；上限 5 分钟避免长挂。
const AWAIT_DEFAULT_TIMEOUT_MS = 30000;
const AWAIT_MAX_TIMEOUT_MS = 300000;
// 录制结束后确认落盘的宽限：正常 storage.set 很快；持久化失败时不要白白耗完整个等待预算。
const AWAIT_PERSIST_GRACE_MS = 2000;
const active = new Map(); // tabId -> { id, tabId, url, title, startedAt, events }

/** 新录制 id：start 时生成并贯穿到 stop 落盘，record.await 才能按 id 精确等待。 */
function newRecordingId() {
  return crypto.randomUUID ? crypto.randomUUID() : String(Date.now()) + '-' + Math.random().toString(16).slice(2);
}

/** 注入函数：在页面里挂记录器（必须自包含）。 */
/** 注入函数：停止记录器。 */
function stopperFunc() {
  if (window.__bb_ops && typeof window.__bb_ops.stop === 'function') return window.__bb_ops.stop();
  return { events: 0 };
}

async function execFunc(tabId, func, args) {
  const results = await chrome.scripting.executeScript({
    target: { tabId, frameIds: [0] },
    world: 'ISOLATED',
    func,
    args: args || [],
  });
  const first = Array.isArray(results) ? results[0] : null;
  return first ? first.result : null;
}

async function execFuncAllFrames(tabId, func, args) {
  const results = await chrome.scripting.executeScript({
    target: { tabId, allFrames: true },
    world: 'ISOLATED',
    func,
    args: args || [],
  });
  return Array.isArray(results) ? results : [];
}

async function sendToAllFrames(tabId, message) {
  let frames = [{ frameId: 0 }];
  try {
    if (chrome.webNavigation && typeof chrome.webNavigation.getAllFrames === 'function') {
      const all = await chrome.webNavigation.getAllFrames({ tabId });
      if (Array.isArray(all) && all.length) frames = all;
    }
  } catch { /* 保持主文档兜底 */ }
  let replied = false;
  await Promise.all(frames.map(async (frame) => {
    try {
      const reply = await chrome.tabs.sendMessage(tabId, { ...message, documentId: frame.documentId || null }, { frameId: Number(frame.frameId) || 0 });
      if (reply && reply.ok === true) replied = true;
    } catch { /* 某帧未注入不阻塞其他帧 */ }
  }));
  return replied;
}

async function activateContentRecorder(tabId, startedAt, includeAgent) {
  const replied = await sendToAllFrames(tabId, { type: 'bb.record.activate', startedAt, includeAgent: includeAgent === true });
 // 跨源 iframe 的 tabs.sendMessage 可能拿不到接收者；按 frame 逐个注入，携带 documentId。
  let frames = [];
  try {
    if (chrome.webNavigation && typeof chrome.webNavigation.getAllFrames === 'function') {
      frames = (await chrome.webNavigation.getAllFrames({ tabId })) || [];
    }
  } catch { frames = []; }
  if (!frames.length) frames = [{ frameId: 0 }];
  await Promise.all(frames.map(async (frame) => {
    try {
      await chrome.scripting.executeScript({
        target: { tabId, frameIds: [Number(frame.frameId) || 0] },
        world: 'ISOLATED',
        func: (at, agent, documentId) => { try { globalThis.__bb_record_capture?.start({ startedAt: at, includeAgent: agent, documentId }); } catch { /* ignore */ } },
        args: [startedAt, includeAgent === true, frame.documentId || null],
      });
    } catch { /* 某帧不可注入 */ }
  }));
  return replied;
}

async function deactivateContentRecorder(tabId) {
  await sendToAllFrames(tabId, { type: 'bb.record.deactivate' });
  return { ok: true };
}

function pushEvent(tabId, event) {
  const session = active.get(tabId);
  if (!session) return;
  if (!session.includeAgent && event && event.actor === 'agent' && ['click', 'hover', 'input', 'key', 'drag'].includes(event.kind)) return;
  if (event && event.kind === 'media') {
    if (!event.media || !event.media.selector) return;
    const target = [...session.events].reverse().find((item) =>
      item.seq <= event.seq &&
      item.kind !== 'state' &&
      item.kind !== 'media');
    if (target) {
      const merged = [...(Array.isArray(target.media) ? target.media : []), event.media];
      target.media = merged.slice(-20);
    }
    return;
  }
  if (event && event.kind === 'text') {
    if (!Array.isArray(event.changes) || !event.changes.length) return;
    const target = [...session.events].reverse().find((item) =>
      item.seq <= event.seq &&
      item.kind !== 'state' &&
      item.kind !== 'text');
    if (target) {
      const merged = [...(Array.isArray(target.textChanges) ? target.textChanges : []), ...event.changes];
      target.textChanges = merged.slice(-20);
    }
    return;
  }
  if (event && event.kind === 'state') {
    const frameId = Number(event.frameId) || 0;
    const target = [...session.events].reverse().find((item) =>
      item.seq <= event.seq &&
      item.kind !== 'state' &&
      (Number(item.frameId) || 0) === frameId);
    if (target) {
      target.observation = String(event.observation || '').slice(0, 20000);
      target.refs = Number(event.refs) || 0;
      target.stateAt = event.ts || Date.now();
      target.stateUrl = event.url || target.url || '';
    }
    return;
  }
  if (event && event.kind === 'click' && event.parentToken) {
    const hover = [...session.events].reverse().find((item) => item.kind === 'hover' && item.token === event.parentToken);
    if (hover) {
      event.parent = hover.selector || event.parentSelector || '';
      event.parentFrameId = hover.frameId;
    }
    delete event.parentToken;
  }
  if (session.events.length >= MAX_EVENTS) return;
  session.events.push(event);
  if (session.screenshots && session.shotCount < MAX_SHOTS) {
    const task = captureStepShot(session, event);
    session.pendingShots.add(task);
    task.finally(() => session.pendingShots.delete(task));
  }
}

export async function startRecording(params = {}) {
  const tabId = Number(params.tabId);
  if (!Number.isInteger(tabId)) throw new Error('需要 tabId');
  let tab = null;
  try {
    tab = await chrome.tabs.get(tabId);
  } catch {
    throw new Error('标签页不存在或已关闭');
  }
  const currentUrl = String(tab.url || '');
  if (/^(chrome|edge|about|devtools|view-source|chrome-extension):/i.test(currentUrl)) {
    throw new Error('受限页面不能录制');
  }
 // 录制起始 URL：调用方显式传入的优先（例如 CLI/MCP 在页面还没导航完时给出的目标地址），
 // 缺失时回落到标签页当前 URL（currentUrl，既有行为）。受限页判断仍以真实标签页 URL 为准。
  const requestedUrl = typeof params.url === 'string' ? params.url.trim() : '';
  const url = requestedUrl || currentUrl;
  active.set(tabId, {
    id: newRecordingId(),
    tabId,
    windowId: tab.windowId,
    url,
    title: tab.title || '',
    startedAt: Date.now(),
    events: [],
    purpose: typeof params.purpose === 'string' ? params.purpose.slice(0, 500) : '',
    redactValues: params.redactValues === true,
    maxPageTokens: Number.isInteger(params.maxPageTokens) ? params.maxPageTokens : undefined,
    traceVersion: params.traceVersion === 3 ? 3 : 2,
    supportsTabSwitchSteps: params.supportsTabSwitchSteps === true,
    screenshots: params.screenshots === true,
    includeAgent: params.includeAgent === true,
    captureNetwork: params.captureNetwork === true,
    networkStarted: false,
    networkError: '',
    shotCount: 0,
    pendingShots: new Set(),
    capture: 'injected',
  });
  await ensureRecordContentScript(tabId).catch(() => {});
  try {
    const usingContent = await activateContentRecorder(tabId, active.get(tabId).startedAt, active.get(tabId).includeAgent);
    if (usingContent) {
      active.get(tabId).capture = 'content';
    } else {
      try {
        await execFuncAllFrames(tabId, recorderFunc);
      } catch {
        await execFunc(tabId, recorderFunc);
      }
    }
  } catch (error) {
    active.delete(tabId);
    throw new Error('注入记录器失败：' + ((error && error.message) || error));
  }
  if (active.get(tabId).captureNetwork) {
    try {
      await networkStart({ tabId, bodies: false });
      active.get(tabId).networkStarted = true;
    } catch (error) {
      active.get(tabId).networkError = String((error && error.message) || error).slice(0, 300);
      log('录制网络采集启动失败 tab=' + tabId + '：' + active.get(tabId).networkError);
    }
  }
  void clearCooperationPassthroughs(tabId);
  void showRecordOverlay(tabId, active.get(tabId).startedAt);
  log('操作录制开始 tab=' + tabId + ' id=' + active.get(tabId).id + (active.get(tabId).captureNetwork ? ' captureNetwork=true' : ''));
  // id 是 record.await（--recording）与 record.status 的稳定标识；startedAt 保持既有回包形状。
  return { ok: true, tabId, startedAt: Date.now(), id: active.get(tabId).id };
}

export async function stopRecording(params = {}) {
  const tabId = Number(params.tabId);
  const session = active.get(tabId);
  if (!session) return { ok: false, error: '该标签页没有进行中的录制' };
  if (session.pendingShots && session.pendingShots.size) {
    await Promise.allSettled([...session.pendingShots]);
  }
  try {
    if (session.capture === 'content') {
      const stopped = await deactivateContentRecorder(tabId);
      if (!stopped) {
        try {
          await execFuncAllFrames(tabId, stopperFunc);
        } catch {
          await execFunc(tabId, stopperFunc);
        }
      } else {
 // 内容脚本的 deactivate 会先 flush 队列；留一拍让消息落库。
        await new Promise((resolve) => setTimeout(resolve, 150));
      }
    } else {
      try {
        await execFuncAllFrames(tabId, stopperFunc);
      } catch {
        await execFunc(tabId, stopperFunc);
      }
    }
  } catch {
 // 页面可能已关闭
  }
  releaseRecordContentScript(tabId);
  void clearCooperationPassthroughs(tabId);
  let finalObservation = null;
  try {
    const observation = await execPage(tabId, 'observe', { probeHover: false });
    finalObservation = {
      text: String(observation.observation || ''),
      url: observation.url || session.url,
      title: observation.title || session.title,
      refs: Number(observation.refs) || 0,
      at: Date.now(),
    };
  } catch {
 // 录制页面可能已导航/关闭，允许没有最终观察
  }
  if (finalObservation && session.events.length) {
    const last = [...session.events].reverse().find((event) => event && event.kind !== 'state');
    if (last && !last.observation) {
      last.observation = String(finalObservation.text || '').slice(0, 20000);
      last.refs = Number(finalObservation.refs) || 0;
      last.stateAt = finalObservation.at || Date.now();
      last.stateUrl = finalObservation.url || last.url || '';
    }
  }
  let requests = null;
  let requestsDropped = 0;
  if (session.captureNetwork) {
    requests = [];
    try {
      if (session.networkStarted) {
        const listed = networkList({ tabId, limit: 1000 });
        const entries = Array.isArray(listed && listed.entries) ? listed.entries : [];
        const httpEntries = entries.filter((entry) => entry
          && typeof entry.method === 'string'
          && typeof entry.url === 'string'
          && /^https?:\/\//i.test(entry.url));
        requests = httpEntries.slice(-1000).map((entry) => ({
          method: entry.method.slice(0, 32),
          url: entry.url,
          status: Number.isInteger(entry.status) ? entry.status : null,
          startedAt: Number(entry.startedAt) || 0,
        }));
        requestsDropped = Math.max(0, Number(listed && listed.total ? listed.total : entries.length) - requests.length);
      }
    } catch (error) {
      log('录制网络采集读取失败 tab=' + tabId + '：' + ((error && error.message) || error));
    }
    await networkStop({ tabId }).catch(() => {});
  }
  active.delete(tabId);
  void hideRecordOverlay(tabId);
  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  const list = Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
  const recording = {
    // 沿用 start 时生成的 id：同一条录制在 record.start/status/await/stop 里是同一个标识。
    id: session.id || (crypto.randomUUID ? crypto.randomUUID() : String(Date.now())),
    tabId,
    url: session.url,
    title: session.title,
    startedAt: session.startedAt,
    endedAt: Date.now(),
    events: session.events,
    finalObservation,
    purpose: session.purpose || '',
    redactValues: session.redactValues === true,
    maxPageTokens: session.maxPageTokens,
    traceVersion: session.traceVersion || 2,
    supportsTabSwitchSteps: session.supportsTabSwitchSteps === true,
    ...(requests !== null ? { requests, ...(requestsDropped ? { requestsDropped } : {}) } : {}),
    ...(session.captureNetwork && session.networkError ? { networkError: session.networkError } : {}),
  };
  list.unshift(recording);
 // 持久化失败（如配额不足）时重试一次并裁剪，确保已捕获的步骤不丢。
  let saved = false;
  let saveError = '';
  for (let attempt = 0; attempt < 2 && !saved; attempt += 1) {
    try {
      await chrome.storage.local.set({ [RECORDINGS_KEY]: list.slice(0, MAX_RECORDINGS) });
      saved = true;
    } catch (error) {
      saveError = String((error && error.message) || error);
      if (attempt === 0) {
        for (const item of list) {
          if (item && Array.isArray(item.events)) item.events = item.events.slice(-200);
          if (item && item.finalObservation && item.finalObservation.text) item.finalObservation.text = String(item.finalObservation.text).slice(0, 2000);
        }
        for (const item of list.slice(1)) {
          if (item && Array.isArray(item.events)) for (const event of item.events) if (event) delete event.screenshot;
        }
        list.splice(1);
      }
    }
  }
  log('操作录制结束 tab=' + tabId + ' events=' + recording.events.length + (saved ? '' : '（持久化失败：' + saveError + '）'));
  return {
    ok: true,
    recording: { id: recording.id, events: recording.events.length },
    ...(saved ? {} : { persisted: false, warning: saveError }),
  };
}

/** 录制过程中切换标签页：在当前录制里记一条 tab-switch 并尝试抓新页状态。 */
export async function recordTabSwitch(tabId) {
  for (const session of active.values()) {
    if (session.tabId === tabId) continue;
    let tab = null;
    try { tab = await chrome.tabs.get(tabId); } catch { continue; }
    const seq = session.events.length + 1;
    const crossWindow = Number.isInteger(session.windowId) && Number.isInteger(tab.windowId) && tab.windowId !== session.windowId;
    const event = {
      kind: crossWindow ? 'window-switch' : 'tab-switch',
      seq,
      ts: Date.now(),
      url: tab.url || '',
      title: tab.title || '',
      fromTabId: session.tabId,
      toTabId: tabId,
      fromWindowId: session.windowId,
      toWindowId: tab.windowId,
    };
    session.events.push(event);
    try {
      const observation = await execPage(tabId, 'observe', { probeHover: false });
      event.observation = String(observation.observation || '').slice(0, 20000);
      event.refs = Number(observation.refs) || 0;
      event.stateAt = Date.now();
      event.stateUrl = observation.url || event.url;
    } catch {
 // 新标签页可能是受限页面，保留 tab-switch 元数据即可
    }
  }
}

export async function listRecordings() {  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  const list = Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
  return { ok: true, recordings: list };
}

export async function deleteRecording(params = {}) {
  const id = String(params.id || '');
  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  const list = Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
  const next = list.filter((item) => item.id !== id);
  await chrome.storage.local.set({ [RECORDINGS_KEY]: next });
  return { ok: true, removed: list.length - next.length };
}

export function activeRecordings() {
  return { ok: true, active: [...active.values()].map((session) => ({ id: session.id, tabId: session.tabId, url: session.url, startedAt: session.startedAt, events: session.events.length })) };
}

// ===========================================================================
// record.await —— 等待录制结束/落盘完成
//
// 语义（全部不抛错，超时是正常结果而不是失败）：
// - 指定 recording（录制 id）：等该录制结束且历史库里能查到；若它既不在活跃集合、历史库
//   里也没有，立即返回 found:false（不假装等到了）。
// - 省略 recording：等当前 tab 的活跃录制结束；没有活跃录制立即返回 { active:false, waitedMs:0 }。
// - 超时：{ ok:true, timedOut:true, active:true, waitedMs }（active 表示还没等到）。
// - 轮询间隔 AWAIT_POLL_MS，总预算受 params.timeoutMs 约束（缺省 30s，上限 5 分钟）。
// ===========================================================================

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** 把一次等待预算归一成 [1, AWAIT_MAX_TIMEOUT_MS] 的整数毫秒。 */
function awaitTimeoutOf(value) {
  const number = Number(value);
  if (!Number.isFinite(number) || number <= 0) return AWAIT_DEFAULT_TIMEOUT_MS;
  return Math.min(Math.max(Math.round(number), 1), AWAIT_MAX_TIMEOUT_MS);
}

/** 录制摘要：结果里只带稳定、可判定事实，不把整份 events 复制出来。 */
function recordingSummary(recording) {
  if (!recording || typeof recording !== 'object') return null;
  return {
    id: String(recording.id || ''),
    tabId: Number.isInteger(recording.tabId) ? recording.tabId : null,
    startedAt: Number(recording.startedAt) || null,
    endedAt: Number(recording.endedAt) || null,
    events: Array.isArray(recording.events) ? recording.events.length : Number(recording.events) || 0,
  };
}

async function storedRecordingList() {
  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  return Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
}

function isActiveRecordingId(recordingId) {
  for (const session of active.values()) {
    if (session.id === recordingId) return true;
  }
  return false;
}

/**
 * 在剩余预算内等历史库里出现指定录制（落盘完成）；超出预算返回 null。
 * 预算 <= 0 时仍然读一次（stop 刚返回的常见路径已经落盘）。
 */
async function waitForStoredRecording(recordingId, remainingMs) {
  const deadline = Date.now() + Math.max(0, remainingMs);
  for (;;) {
    const list = await storedRecordingList();
    const hit = list.find((item) => item && item.id === recordingId);
    if (hit) return hit;
    if (Date.now() >= deadline) return null;
    await sleep(Math.min(AWAIT_POLL_MS, Math.max(1, deadline - Date.now())));
  }
}

/** 等“同一 tab、同一 startedAt”的录制出现在历史库（省略 recording 时的落盘确认）。 */
async function waitForStoredRecordingMatch({ tabId, startedAt }, remainingMs) {
  const deadline = Date.now() + Math.max(0, remainingMs);
  for (;;) {
    const list = await storedRecordingList();
    const hit = list.find((item) => item && Number(item.tabId) === Number(tabId) && Number(item.startedAt) === Number(startedAt));
    if (hit) return hit;
    if (Date.now() >= deadline) return null;
    await sleep(Math.min(AWAIT_POLL_MS, Math.max(1, deadline - Date.now())));
  }
}

/**
 * record.await 的扩展实现：等录制结束（并尽可能确认落盘）。
 * @param {{tabId?:number, timeoutMs?:number, recording?:string}} params
 */
export async function awaitRecording(params = {}) {
  const startedAt = Date.now();
  const elapsed = () => Date.now() - startedAt;
  const timeoutMs = awaitTimeoutOf(params.timeoutMs);
  const remaining = () => Math.max(0, timeoutMs - elapsed());
  const requestedId = typeof params.recording === 'string' ? params.recording.trim() : '';
  const tabId = Number(params.tabId);

  if (requestedId) {
    // 指定录制：先等它从活跃集合消失，再等它落盘。
    if (!isActiveRecordingId(requestedId)) {
      const stored = await waitForStoredRecording(requestedId, Math.min(remaining(), AWAIT_POLL_MS));
      if (stored) {
        return { ok: true, active: false, found: true, waitedMs: elapsed(), recording: recordingSummary(stored) };
      }
      // 既不在录、也不在历史库：没有可等的对象，立即返回并如实标 found:false。
      return { ok: true, active: false, found: false, waitedMs: elapsed(), recording: { id: requestedId } };
    }
    while (isActiveRecordingId(requestedId)) {
      if (remaining() <= 0) {
        return { ok: true, timedOut: true, active: true, waitedMs: elapsed(), recording: { id: requestedId } };
      }
      await sleep(Math.min(AWAIT_POLL_MS, remaining()));
    }
    const stored = await waitForStoredRecording(requestedId, Math.min(remaining(), AWAIT_PERSIST_GRACE_MS));
    if (stored) return { ok: true, active: false, found: true, waitedMs: elapsed(), recording: recordingSummary(stored) };
    // 录制已结束但落盘未在预算内完成：不谎报"落盘完成"。
    return { ok: true, active: false, found: false, waitedMs: elapsed(), recording: { id: requestedId } };
  }

  // 省略 recording：等当前 tab 的活跃录制结束（没有就立即返回）。
  const session = Number.isInteger(tabId) ? active.get(tabId) : null;
  if (!session) return { ok: true, active: false, waitedMs: 0 };
  const identity = { tabId: session.tabId, startedAt: session.startedAt };
  while (active.has(tabId)) {
    if (remaining() <= 0) {
      return { ok: true, timedOut: true, active: true, tabId, waitedMs: elapsed() };
    }
    await sleep(Math.min(AWAIT_POLL_MS, remaining()));
  }
  const stored = await waitForStoredRecordingMatch(identity, Math.min(remaining(), AWAIT_PERSIST_GRACE_MS));
  return {
    ok: true,
    active: false,
    tabId,
    waitedMs: elapsed(),
    ...(stored
      ? { persisted: true, recording: recordingSummary(stored) }
      : { persisted: false }),
  };
}

export function collectEvent(tabId, event) {
  pushEvent(tabId, event);
}

/** 页面导航后自动补挂记录器（同一个 tab 仍在录制时）。 */
export async function reattach(tabId) {
  const session = active.get(tabId);
  if (!session) return;
  try {
    if (await activateContentRecorder(tabId, session.startedAt, session.includeAgent)) {
      session.capture = 'content';
      log('操作录制：tab=' + tabId + ' 导航后恢复内容脚本采集');
      return;
    }
    try {
      await execFuncAllFrames(tabId, recorderFunc);
    } catch {
      await execFunc(tabId, recorderFunc);
    }
    session.capture = 'injected';
    log('操作录制：tab=' + tabId + ' 导航后重新挂载');
  } catch {
 // 页面可能还没准备好，下一次导航再试
  }
}
