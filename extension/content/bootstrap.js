// content/bootstrap.js —— 极小加载器：document_start 只发一条消息，由后台按需注入 page-lib。
(() => {
  if (globalThis.__bbPageBootstrap) return;
  globalThis.__bbPageBootstrap = true;
  try {
    chrome.runtime.sendMessage({ type: 'bb.page.ensure' }, () => { void chrome.runtime.lastError; });
  } catch { /* worker 不可达时由后续 execPage 兜底 */ }
})();
