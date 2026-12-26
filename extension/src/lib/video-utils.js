// src/lib/video-utils.js —— 视频模块的小工具（从 video.js 拆出，控制单文件复杂度）。
export function uuid() {
  return crypto.randomUUID ? crypto.randomUUID() : String(Date.now()) + '-' + Math.random().toString(16).slice(2);
}

export function nowMs() {
  return Date.now();
}


export function requireTabId(params) {
  const tabId = Number(params && params.tabId);
  if (!Number.isInteger(tabId)) throw new Error('需要 tabId');
  return tabId;
}

export function bitrateOf(quality) {
  return quality === 'high' ? 8000000 : 4000000;
}


export function base64ToBlob(base64, mime) {
  const binary = atob(String(base64 || ''));
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
  return new Blob([bytes], { type: mime || 'video/webm' });
}


export async function readTrace() {
  try {
    const stored = await chrome.storage.local.get('bb.video.trace');
    return Array.isArray(stored && stored['bb.video.trace']) ? stored['bb.video.trace'].slice(-10) : [];
  } catch {
    return [];
  }
}
