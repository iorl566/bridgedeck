// content/bootstrap.js —— 极小加载器：document_start 只发一条消息，由后台按需注入 page-lib。
(() => {
  if (globalThis.__bbPageBootstrap) return;
  globalThis.__bbPageBootstrap = true;
  try {
    chrome.runtime.sendMessage({ type: 'bb.page.ensure' }, () => { void chrome.runtime.lastError; });
  } catch { /* worker 不可达时由后续 execPage 兜底 */ }
  // BFCache 恢复（含浏览器前进/后退）时页面 DOM 是冻结快照，浮层可能已过期：
  // 只上报一次事件交给后台对账，不轮询、不碰 DOM。首次加载 persisted=false，直接忽略。
  try {
    window.addEventListener('pageshow', (event) => {
      if (!event || event.persisted !== true) return;
      try {
        chrome.runtime.sendMessage({ type: 'bb.overlay.pageshow' }, () => { void chrome.runtime.lastError; });
      } catch { /* worker 不可达：本次对账跳过，不影响页面 */ }
    });
  } catch { /* 环境异常忽略 */ }
})();
