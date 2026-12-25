// src/tools/interaction.js —— 动作编排层：re-export 已拆分的 pointer/fill 模块，保留 select/focus/滚动等薄命令。
import { bridgeError } from '../errors.js';
import { execPage } from '../inject.js';
import { pageAction } from './page-action.js';
import { requireTabId } from './shared.js';

import { guardActionRowAnchor, scrollAndRecheckRowAnchor } from './pointer-primitives.js';
import { bidiSend, findBidiContextForTab, isFirefoxBidiConnected } from '../firefox-bidi.js';

export { fill, press } from './fill-actions.js';
export { click, clickBackend, hover, drag } from './pointer-actions.js';
export { forgetPointerPosition } from './pointer-primitives.js';

export async function actionable(params = {}) {
  const tabId = requireTabId(params);
  const target = params.ref ? { ref: params.ref } : (params.selector ? { selector: params.selector } : null);
  if (!target) throw bridgeError('E_BAD_ARG', 'actionable 需要 ref 或 selector');
  return execPage(tabId, 'actionable', target);
}

const rawSelect = pageAction('select');
/**
 * select 薄命令。带 rowAnchor（observe 的 node.anchor）时与 click/fill 同口径：
 * 1) 入口先守卫一次（滚动前）；2) 用 scroll-to 滚到可视后复核行身份；3) 才让页面库改选项。
 * 行被回收 → E_TARGET_MISMATCH（data.guard='virtual-row'、data.stage='post-scroll'），
 * 页面库的 actionSelect 不会执行，选项不会被改到新行。没有 rowAnchor 时保持原样直通
 * page-lib（零额外页面调用，不改变现有 select 语义）。
 */
export async function select(params = {}) {
  const rowAnchor = params && (params.rowAnchor || params.row_anchor);
  if (!rowAnchor || typeof rowAnchor !== 'object') return rawSelect(params);
  const tabId = Number.isInteger(Number(params.tabId)) ? Number(params.tabId) : null;
  const rowGuard = await guardActionRowAnchor(tabId, params);
  const rowRecheck = await scrollAndRecheckRowAnchor(tabId, params);
  const result = await rawSelect(params);
  return {
    ...result,
    ...(rowGuard ? { row_guard: rowGuard } : {}),
    ...(rowRecheck ? { row_guard_after_scroll: rowRecheck } : {}),
  };
}

export const focus = pageAction('focus');
export const scrollTo = pageAction('scroll-to');
const rawWheel = pageAction('wheel');
/** Firefox Enhanced Mode：--trusted 滚轮经 BiDi input.performActions（真实 wheel 事件）。 */
export async function wheel(params = {}) {
  if (params.trusted !== true || !isFirefoxBidiConnected()) return rawWheel(params);
  const tabId = requireTabId(params);
  const tab = await chrome.tabs.get(tabId).catch(() => null);
  const context = tab ? await findBidiContextForTab(tab).catch(() => null) : null;
  if (!context) return rawWheel(params);
  let x = 100;
  let y = 100;
  try {
    if (params.ref || params.selector) {
      const point = await execPage(tabId, 'point', params.ref ? { ref: params.ref } : { selector: params.selector });
      if (point && Number.isFinite(point.x) && Number.isFinite(point.y)) {
        x = Math.round(point.x);
        y = Math.round(point.y);
      }
    } else {
      const metrics = await execPage(tabId, 'page-metrics', {});
      x = Math.round((Number(metrics && metrics.innerWidth) || 1280) / 2);
      y = Math.round((Number(metrics && metrics.innerHeight) || 800) / 2);
    }
  } catch {
    // 使用默认坐标
  }
  const deltaX = Number(params.deltaX) || 0;
  const deltaY = Number(params.deltaY) || 0;
  const before = await execPage(tabId, 'page-metrics', {}).catch(() => null);
  const beforeY = before && Number.isFinite(Number(before.scrollY)) ? Number(before.scrollY) : 0;
  const scrollOnce = async (px, py) => {
    await bidiSend('input.performActions', {
      context,
      actions: [{
        type: 'wheel',
        id: 'wheel',
        actions: [{ type: 'scroll', x: px, y: py, deltaX, deltaY, duration: 0 }],
      }],
    });
    await new Promise((resolve) => setTimeout(resolve, 400));
    return execPage(tabId, 'page-metrics', {}).catch(() => null);
  };
  let after = await scrollOnce(x, y);
  let attempts = 1;
  if (!after || Number(after.scrollY) === beforeY) {
    // 某些页面中心点落在不可滚动区域：换到左上方再试一次。
    after = await scrollOnce(100, 100);
    attempts = 2;
  }
  return {
    ok: true,
    trusted: true,
    via: 'bidi',
    deltaX,
    deltaY,
    attempts,
    scrollX: after && Number.isFinite(Number(after.scrollX)) ? Number(after.scrollX) : null,
    scrollY: after && Number.isFinite(Number(after.scrollY)) ? Number(after.scrollY) : null,
    synthetic: false,
  };
}
export const blur = pageAction('blur');
