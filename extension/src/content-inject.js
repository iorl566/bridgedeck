// src/content-inject.js —— MV3 按需注入：会话/录制时用 chrome.scripting 注入内容脚本。
// 内容脚本自身都有 __bb* 幂等 guard；这里只维护“本 tab 本 document 已注入”的缓存。
const SESSION_FILES = ['content/human-watch.js', 'content/cooperation.js'];
const RECORD_FILE = 'content/record-capture.js';

const injected = new Map(); // tabId -> Set<file>
const recordingTabs = new Set();

function cacheFor(tabId) {
  let set = injected.get(tabId);
  if (!set) { set = new Set(); injected.set(tabId, set); }
  return set;
}

async function injectFile(tabId, file, allFrames) {
  const set = cacheFor(tabId);
  if (set.has(file)) return false;
  try {
    await chrome.scripting.executeScript({
      target: { tabId, allFrames: allFrames === true },
      files: [file],
      injectImmediately: true,
    });
    set.add(file);
    return true;
  } catch {
    // 受限页/已关闭 tab：交由后续动作报错，不在这里放大。
    return false;
  }
}

/** 会话/借用：注入人工输入监听 + 协作 UI。 */
export function ensureSessionContentScripts(tabId) {
  if (!Number.isInteger(tabId)) return Promise.resolve(false);
  return Promise.all(SESSION_FILES.map((file) => injectFile(tabId, file, true))).then((rows) => rows.some(Boolean));
}

/** 录制：注入录制捕获脚本。 */
export function ensureRecordContentScript(tabId) {
  if (!Number.isInteger(tabId)) return Promise.resolve(false);
  recordingTabs.add(tabId);
  return injectFile(tabId, RECORD_FILE, true);
}

/** 录制结束：停止导航后的自动重注入。 */
export function releaseRecordContentScript(tabId) {
  recordingTabs.delete(tabId);
}

/** 导航/刷新会换 document：清缓存，下一次动作前重新注入。 */
export function forgetContentScripts(tabId) {
  injected.delete(tabId);
}

try {
  chrome.webNavigation?.onCommitted?.addListener((details) => {
    if (details.frameId !== 0) return;
    forgetContentScripts(details.tabId);
    if (recordingTabs.has(details.tabId)) void injectFile(details.tabId, RECORD_FILE, true);
  });
  chrome.tabs?.onRemoved?.addListener((tabId) => injected.delete(tabId));
} catch { /* 测试环境无 chrome */ }
