// src/tools/navigation.js —— navigate / reload / back / forward。
import { bridgeError } from '../errors.js';
import { execPage } from '../inject.js';
import { restrictedUrlReason } from '../lib/page-policy.js';
import { getTab, sleep, waitForLoad } from '../tabs.js';
import { clearObservationCache } from './observation.js';
import { log } from '../log.js';
import { showTakeover } from '../takeover.js';
import { clearFrameAliases } from './frames.js';
import { recentFillFocus, shadowRefs } from './state.js';
import { boundedTimeout, DEFAULT_NAV_TIMEOUT_MS, requireTabId } from './shared.js';

// wait_until 四值：load / domcontentloaded / networkidle / commit。
const NAV_WAIT_PHASES = new Set(['load', 'domcontentloaded', 'networkidle', 'commit']);
// commit 只等"提交"（旧页面还在时也算到达），最多 2s；networkidle 的静默窗口 500ms。
const COMMIT_MAX_WAIT_MS = 2000;
const NETWORK_IDLE_QUIET_MS = 500;
const NAV_PROBE_POLL_MS = 100;
const COMMIT_POLL_MS = 50;

function normalizeWaitUntil(value) {
  return NAV_WAIT_PHASES.has(value) ? value : 'load';
}

/** 注入函数：读取页面就绪阶段与资源计数（自包含，会被序列化后丢进页面执行）。 */
function readNavState() {
  let resources = null;
  try {
    if (typeof performance !== 'undefined' && typeof performance.getEntriesByType === 'function') {
      resources = performance.getEntriesByType('resource').length;
    }
  } catch {
    resources = null;
  }
  return { readyState: String((typeof document !== 'undefined' && document.readyState) || ''), resources };
}

/**
 * 探测页面状态。注入失败（受限页、错误页、扩展刚重载）返回 ok:false，
 * 由各阶段退回到 tab.status 近似判断并标 degraded:true。
 */
async function probeNavState(tabId) {
  try {
    const injections = await chrome.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      func: readNavState,
    });
    const first = Array.isArray(injections) ? injections[0] : null;
    const state = first && first.result;
    if (!state || typeof state !== 'object') return { ok: false };
    return {
      ok: true,
      readyState: String(state.readyState || ''),
      resources: Number.isInteger(state.resources) ? state.resources : null,
    };
  } catch {
    return { ok: false };
  }
}

function tabCommitted(tab, beforeUrl) {
  if (!tab) return false;
  if (tab.pendingUrl) return true;
  if (tab.status === 'loading') return true;
  return Boolean(tab.url) && tab.url !== beforeUrl;
}

/** 等导航提交；返回 { committed } 或 { timedOut }，不抛错。 */
async function waitForCommitPhase(tabId, beforeUrl, timeoutMs) {
  const deadline = Date.now() + Math.min(Math.max(0, timeoutMs), COMMIT_MAX_WAIT_MS);
  for (;;) {
    const tab = await getTab(tabId).catch(() => null);
    if (tabCommitted(tab, beforeUrl)) return { committed: true };
    if (Date.now() >= deadline) return { timedOut: true };
    await sleep(COMMIT_POLL_MS);
  }
}

/**
 * domcontentloaded：轮询页面 document.readyState，interactive/complete 即返回；
 * 注入不可用时退回 tab.status === 'complete'，并标 degraded:true。
 * 先确认导航已提交，避免把旧文档的 complete 误当成新页面就绪。
 */
async function waitForDomContentLoaded(tabId, deadline, beforeUrl) {
  await waitForCommitPhase(tabId, beforeUrl, Math.min(COMMIT_MAX_WAIT_MS, deadline - Date.now()));
  let degraded = false;
  for (;;) {
    const probe = await probeNavState(tabId);
    if (probe.ok) {
      if (probe.readyState === 'interactive' || probe.readyState === 'complete') return { degraded };
    } else {
      degraded = true;
      const tab = await getTab(tabId).catch(() => null);
      if (tab && tab.status === 'complete') return { degraded };
    }
    if (Date.now() >= deadline) return { timedOut: true, degraded };
    await sleep(NAV_PROBE_POLL_MS);
  }
}

/**
 * networkidle：先 domcontentloaded，再轮询 performance 资源计数；
 * 资源数连续 500ms 不增长且 readyState=complete 即返回。超时返回当前状态 + timedOut:true。
 */
async function waitForNetworkIdle(tabId, deadline, beforeUrl) {
  const dom = await waitForDomContentLoaded(tabId, deadline, beforeUrl);
  if (dom.timedOut) return dom;
  let degraded = dom.degraded === true;
  let lastResources = null;
  let stableSince = 0;
  for (;;) {
    const probe = await probeNavState(tabId);
    if (!probe.ok) {
      degraded = true;
      const tab = await getTab(tabId).catch(() => null);
      if (tab && tab.status === 'complete') return { degraded };
    } else if (probe.readyState !== 'complete') {
      lastResources = null;
      stableSince = 0;
    } else if (probe.resources === null) {
      // 拿不到资源计时（如 about:blank）：complete 即视为静默，降级返回。
      return { degraded: true };
    } else if (lastResources !== probe.resources) {
      lastResources = probe.resources;
      stableSince = Date.now();
    } else if (Date.now() - stableSince >= NETWORK_IDLE_QUIET_MS) {
      return { degraded };
    }
    if (Date.now() >= deadline) return { timedOut: true, degraded };
    await sleep(NAV_PROBE_POLL_MS);
  }
}

/** 按 wait_until 等待对应阶段；返回 { timedOut?, degraded? }（不抛错）。 */
async function waitForNavPhase(tabId, waitUntil, timeoutMs, beforeUrl) {
  if (waitUntil === 'commit') {
    const commit = await waitForCommitPhase(tabId, beforeUrl, timeoutMs);
    return commit.committed ? {} : { timedOut: true };
  }
  const deadline = Date.now() + timeoutMs;
  if (waitUntil === 'domcontentloaded') return waitForDomContentLoaded(tabId, deadline, beforeUrl);
  if (waitUntil === 'networkidle') return waitForNetworkIdle(tabId, deadline, beforeUrl);
  const loaded = await waitForLoad(tabId, timeoutMs, beforeUrl);
  return loaded ? {} : { timedOut: true };
}

async function resetRefsQuietly(tabId) {
  // 有界等待：debug 采集/弹窗排队时 chrome.scripting 可能长时间不返回，
  // ref 重置只是 best-effort，不能把 navigate 一起挂死（真实踩到：debug.start 后 navigate 60s 超时）。
  try {
    await Promise.race([
      execPage(tabId, 'reset-refs', {}),
      sleep(2500).then(() => {
        throw new Error('reset-refs 超时（2.5s）');
      }),
    ]);
  } catch (error) {
    log(`清理 tab ${tabId} 的 ref 表失败（忽略）`, error && error.message);
  }
}

/** navigate */
export async function navigate(params = {}) {
  const tabId = requireTabId(params);
  if (typeof params.url !== 'string' || !params.url.trim()) {
    throw bridgeError('E_BAD_ARG', 'navigate 需要非空 url');
  }
  const url = params.url.trim();
  const blocked = restrictedUrlReason(url);
  if (blocked) {
    throw bridgeError('E_FORBIDDEN', '目标页面受限（' + blocked + '）：BridgeDeck 不导航到浏览器内部或扩展页面');
  }
  const tab = await getTab(tabId);
  shadowRefs.delete(tabId);
  clearFrameAliases(tabId);
  recentFillFocus.delete(tabId);
  const waitUntil = normalizeWaitUntil(params.waitUntil);
  const beforeUrl = tab.url || '';
  const timeoutMs = boundedTimeout(params.timeoutMs, DEFAULT_NAV_TIMEOUT_MS);
  try {
    if ((tab.url || '') === url) {
      await chrome.tabs.reload(tabId);
    } else {
      await chrome.tabs.update(tabId, { url });
    }
  } catch (error) {
    throw bridgeError('E_NAV_FAIL', `导航到 ${url} 失败: ${(error && error.message) || error}`);
  }
  let phase = await waitForNavPhase(tabId, waitUntil, timeoutMs, beforeUrl);
  if (phase.timedOut) log(`tab ${tabId} 导航 ${timeoutMs}ms 内未达到 ${waitUntil}，返回当前状态`);
  // 偶发 DNS/连接错误会落在浏览器错误页（chrome-error://）。对同一 URL 自动重试一次，
  // 让瞬时网络抖动不直接变成任务失败；仍失败则按错误页如实返回。
  let currentTab = await getTab(tabId).catch(() => null);
  if (currentTab && String(currentTab.url || '').startsWith('chrome-error://')) {
    log(`tab ${tabId} 落在错误页，重试一次导航`);
    await sleep(300);
    try {
      await chrome.tabs.update(tabId, { url });
      phase = await waitForNavPhase(tabId, waitUntil, timeoutMs, '');
    } catch (error) {
      log(`tab ${tabId} 错误页重试失败（忽略）`, error && error.message);
    }
  }
  await resetRefsQuietly(tabId);
  clearObservationCache(tabId);
  const current = await getTab(tabId);
 // 浮层是可见性提示，注入失败/延迟不影响导航结果；不阻塞导航返回。
  showTakeover(tabId, { name: 'BridgeDeck' }).catch(() => {});
  return {
    url: current.url || current.pendingUrl || url,
    title: current.title || '',
    phase: waitUntil,
    timedOut: phase.timedOut === true,
    degraded: phase.degraded === true,
  };
}

/** reload */
export async function reload(params = {}) {
  const tabId = requireTabId(params);
  await getTab(tabId);
  try {
    await chrome.tabs.reload(tabId);
  } catch (error) {
    throw bridgeError('E_NAV_FAIL', `reload 失败: ${(error && error.message) || error}`);
  }
  await waitForLoad(tabId, 15000).catch(() => null);
  await resetRefsQuietly(tabId);
  clearObservationCache(tabId);
  return { ok: true };
}

async function waitForHistorySettled(tabId, beforeUrl, timeoutMs = 15000) {
 // bfcache 恢复不会触发 load 事件；只等 waitForLoad 会白等到超时。
 // 这里以"status=complete 且 URL 已变、没有在途导航"为准，正常加载与 bfcache 都能立即满足。
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const tab = await getTab(tabId).catch(() => null);
    if (!tab) break;
    if (tab.pendingUrl || tab.status === 'loading') {
      await sleep(50);
      continue;
    }
    if (tab.status === 'complete' && tab.url && (tab.url !== beforeUrl || beforeUrl === '')) return true;
    await sleep(50);
  }
  return false;
}

async function goHistory(tabId, direction) {
  const before = await getTab(tabId);
  const beforeUrl = (before && before.url) || '';
  try {
    if (direction === 'back') await chrome.tabs.goBack(tabId);
    else await chrome.tabs.goForward(tabId);
  } catch (error) {
    throw bridgeError('E_NAV_FAIL', `历史${direction === 'back' ? '后退' : '前进'}失败: ${(error && error.message) || error}`);
  }
  await waitForHistorySettled(tabId, beforeUrl, 15000);
  await resetRefsQuietly(tabId);
  clearObservationCache(tabId);
  return { ok: true };
}

export async function goBack(params = {}) {
  return goHistory(requireTabId(params), 'back');
}

export async function goForward(params = {}) {
  return goHistory(requireTabId(params), 'forward');
}
