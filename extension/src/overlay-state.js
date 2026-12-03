// src/overlay-state.js —— 浮层注册表与截图捕获抑制状态。
//
// 具体状态机在 overlay-controller.js；本模块保留原有导出，供各浮层模块和
// overlay-suppress 共用。
import { createOverlayController } from './overlay-controller.js';

const controller = createOverlayController();

// 活跃探测注册表（BFCache 对账用）：tabId -> Map<kind, probeFn>。
// probe 返回 false 表示该浮层背后的事情已经结束、DOM 该收起；返回 true 表示仍在进行。
const probes = new Map();

export function openOverlay(tabId, kind, options = {}) {
  return controller.open(tabId, kind, options);
}

/** 登记某类浮层的活跃探测；probeFn() === false 时 reconcileOverlays 会收起它。 */
export function setOverlayProbe(tabId, kind, probeFn) {
  const id = Number(tabId);
  if (!Number.isInteger(id) || typeof probeFn !== 'function') return false;
  if (!probes.has(id)) probes.set(id, new Map());
  probes.get(id).set(String(kind), probeFn);
  return true;
}

/** 浮层收尾时注销探测，避免迟到的对账误判。 */
export function clearOverlayProbe(tabId, kind) {
  const id = Number(tabId);
  const entry = probes.get(id);
  if (!entry) return false;
  const removed = entry.delete(String(kind));
  if (entry.size === 0) probes.delete(id);
  return removed;
}

/**
 * BFCache 恢复（pageshow persisted）时对账：只处理“有 probe 且 probe 明确返回 false”的浮层，
 * 无 probe / probe 抛错 / probe 返回 true 的浮层一律不动（活跃的不能误删）。
 */
export function reconcileOverlays(tabId) {
  const id = Number(tabId);
  if (!Number.isInteger(id)) return { closed: [] };
  const tabProbes = probes.get(id);
  const closed = [];
  for (const overlay of controller.snapshot(id).overlays) {
    const probe = tabProbes ? tabProbes.get(String(overlay.kind)) : null;
    if (typeof probe !== 'function') continue;
    let alive = true;
    try {
      alive = probe();
    } catch {
      alive = true; // 探测失败按活跃处理：宁可不收，也不误删正在用的浮层
    }
    if (alive !== false) continue;
    closeOverlay(id, overlay.kind);
    closed.push(String(overlay.kind));
  }
  return { closed };
}

export function closeOverlay(tabId, kind, token) {
  return controller.close(tabId, kind, token);
}

export function getOverlayState(tabId) {
  return controller.snapshot(tabId);
}

export function beginCapture(tabId) {
  controller.beginCapture(tabId);
}

export function endCapture(tabId) {
  controller.endCapture(tabId);
}

export function hasOpenOverlays(tabId) {
  return controller.snapshot(tabId).overlays.length > 0;
}

export function isCapturing(tabId) {
  return controller.isCapturing(tabId);
}
