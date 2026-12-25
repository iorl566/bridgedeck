// src/firefox-console.js —— Enhanced Mode 的浏览器级 console 日志（BiDi log.entryAdded）。
// 仅在本地 BiDi 代理连接时收到事件；console --include-browser 时与页面级日志合并。
import { onBidiEvent } from './firefox-bidi.js';

const MAX_ENTRIES = 500;
const entries = [];

onBidiEvent('log.entryAdded', (params) => {
  const entry = (params && params.entry) || params || {};
  const text = String(entry.text == null ? '' : entry.text);
  if (!text) return;
  const timestamp = entry.timestamp ? Date.parse(entry.timestamp) : Date.now();
  entries.push({
    level: String(entry.level || 'info'),
    text,
    ts: Number.isFinite(timestamp) ? timestamp : Date.now(),
    source: 'browser',
    ...(entry.type ? { type: String(entry.type) } : {}),
    ...(entry.method ? { method: String(entry.method) } : {}),
  });
  if (entries.length > MAX_ENTRIES) entries.splice(0, entries.length - MAX_ENTRIES);
});

export function readBrowserConsole(since) {
  const floor = Number.isFinite(Number(since)) ? Number(since) : null;
  return entries.filter((item) => floor == null || item.ts > floor);
}

export function clearBrowserConsole() {
  entries.length = 0;
}
