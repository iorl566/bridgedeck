// src/content/borrow-confirm.ts —— 借用用户标签页的页面侧确认条（可被 chrome.scripting 注入）。
//
// 设计约束：本函数必须是**自包含**的（不 import 任何模块、不依赖模块级状态），
// 因为它是通过 `chrome.scripting.executeScript({ func })` 序列化注入页面的。
//
// 语义：
// - 在 `<html>` 上挂 closed shadow DOM 确认条（id `__bb_borrow_bar`，data-bb-ui="borrow"）；
// - 两个按钮：允许借用 / 拒绝；点击后移除浮层并 resolve 'allow' | 'deny'；
// - 超过 timeoutMs 自动移除并 resolve 'timeout'（不静默成功）；
// - 返回 Promise，`executeScript` 会等 Promise 完成（async func 支持）。
//
// 与产品 JS 的 borrow-ui.js 对齐的是"确认条 + 允许/拒绝 + 超时"这条最小交互；
// 跨窗口 modal 迁移 / toast / 租约不在此函数内（见 runtime/commands.ts 的 tab.borrow）。

export const BORROW_BAR_HOST_ID = '__bb_borrow_bar';

export interface BorrowConfirmOptions {
  tabId: number;
  title: string;
  timeoutMs: number;
  requestId: string;
}

export type BorrowConfirmStatus = 'allow' | 'deny' | 'timeout';

/** 注入页面的确认条函数（必须是纯函数、只用全局与参数）。 */
export async function borrowConfirmInPage(options: BorrowConfirmOptions): Promise<BorrowConfirmStatus> {
  const HOST_ID = '__bb_borrow_bar';
  const timeoutMs = Math.max(1000, Math.min(Number(options.timeoutMs) || 60_000, 600_000));
  const existing = document.getElementById(HOST_ID);
  if (existing && existing.parentNode) existing.parentNode.removeChild(existing);
  const host = document.createElement('div');
  host.id = HOST_ID;
  host.setAttribute('data-bb-ui', 'borrow');
  host.setAttribute('data-bb-overlay', '');
  host.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647';
  let shadow: ShadowRoot | null = null;
  try {
    shadow = host.attachShadow({ mode: 'closed' });
  } catch {
    return 'deny';
  }
  const card = document.createElement('div');
  card.setAttribute('role', 'dialog');
  card.setAttribute('aria-modal', 'true');
  card.setAttribute('aria-label', 'BridgeDeck 请求借用此标签页');
  card.style.cssText = [
    'position:fixed;top:16px;left:50%;transform:translateX(-50%)',
    'box-sizing:border-box;min-width:320px;max-width:min(560px,92vw)',
    'background:#101828;color:#f2f4f7;border-radius:12px;padding:14px 16px',
    'font:13px/1.5 system-ui,"Segoe UI","PingFang SC",sans-serif',
    'box-shadow:0 16px 40px rgba(16,24,40,.35);pointer-events:auto',
  ].join(';');
  const title = document.createElement('p');
  title.style.cssText = 'margin:0 0 6px;font-weight:650;font-size:13.5px';
  title.textContent = options.title || 'BridgeDeck 请求借用此标签页';
  const desc = document.createElement('p');
  desc.style.cssText = 'margin:0 0 12px;font-size:12.5px;color:#d0d5dd';
  desc.textContent = 'Agent 需要操作当前标签页。允许后它会接管，你随时可以收回控制权。';
  const actions = document.createElement('div');
  actions.style.cssText = 'display:flex;justify-content:flex-end;gap:8px';
  const denyBtn = document.createElement('button');
  denyBtn.type = 'button';
  denyBtn.textContent = '拒绝';
  denyBtn.style.cssText = 'height:30px;padding:0 12px;border-radius:8px;border:1px solid #475467;background:transparent;color:#f2f4f7;font-size:12px;cursor:pointer';
  const allowBtn = document.createElement('button');
  allowBtn.type = 'button';
  allowBtn.textContent = '允许借用';
  allowBtn.style.cssText = 'height:30px;padding:0 12px;border-radius:8px;border:1px solid #2f6fed;background:#2f6fed;color:#fff;font-size:12px;font-weight:600;cursor:pointer';
  actions.appendChild(denyBtn);
  actions.appendChild(allowBtn);
  card.appendChild(title);
  card.appendChild(desc);
  card.appendChild(actions);
  shadow.appendChild(card);

  return await new Promise<BorrowConfirmStatus>((resolve) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | null = null;
    const finish = (status: BorrowConfirmStatus): void => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      try {
        denyBtn.removeEventListener('click', onDeny);
        allowBtn.removeEventListener('click', onAllow);
      } catch {
 // 忽略
      }
      try {
        if (host.parentNode) host.parentNode.removeChild(host);
      } catch {
 // 忽略
      }
      resolve(status);
    };
    const onAllow = (): void => finish('allow');
    const onDeny = (): void => finish('deny');
    denyBtn.addEventListener('click', onDeny);
    allowBtn.addEventListener('click', onAllow);
    timer = setTimeout(() => finish('timeout'), timeoutMs);
    try {
      document.documentElement.appendChild(host);
    } catch {
      finish('deny');
    }
  });
}
