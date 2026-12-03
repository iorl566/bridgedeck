// lib/vom-visibility.js —— paint-order + 可见性/遮挡/pointer-events 的统一 gate。
//
// 旧代码里“这个节点算不算可见/可交互”散落在多处：vom-weights 自己判 offscreen/hidden，
// blocking-layers 自己判 visible/pointer-events，observation 自己按 visible/aria-hidden 过滤，
// payload 又把各字段原样透出。判定口径一旦分叉，诊断和排序就会互相矛盾。
//
// 这里集中成一处：
// - evaluateVisibility(node, {occluder}) → 唯一判定（paintable / visible / interactive + reasons）；
// - resolveOcclusion(nodes, {layers}) → 用 paint-order + 层模型 + 几何求出遮挡者；
// - isBehindPageNormalFlow(node) → 文档壳与负 z-index 装饰背景不是遮挡前景；
// - renderedOpacity(node) → 自身 × 祖先组 opacity 的渲染事实；
// - applyVisibilityGate(nodes, {mode}) → 按 gate 模式过滤并给出每个节点被丢弃的原因；
// - visibilityFlags(node) → 兼容 vom-weights 的既有打分口径（分值不变）。
//
// 纯函数；不读 DOM，不碰 CDP。页面侧只负责提供事实（paintVisible/clipped/pointerEvents/anchor）。

export const VOM_VISIBILITY_VERSION = 1;

/** 不可见原因（顺序即主原因优先级）。 */
export const VISIBILITY_REASONS = Object.freeze([
  'detached',
  'paint-hidden',
  'aria-hidden',
  'offscreen',
  'clipped',
  'pointer-events-none',
  'occluded',
  'blocking-layer',
  'recycled-row',
]);

/** gate 模式：每种模式丢弃哪些原因。 */
export const GATE_MODES = Object.freeze({
 // 只关心“画不出来”（display/visibility/opacity/aria-hidden/detached）。
  paintable: Object.freeze(['detached', 'paint-hidden', 'aria-hidden']),
 // 画得出来且当前视口内、没有被裁剪。
  visible: Object.freeze(['detached', 'paint-hidden', 'aria-hidden', 'offscreen', 'clipped']),
 // 可以安全派发指针动作：再加 pointer-events/遮挡/顶层阻挡/虚拟行回收。
  interactable: Object.freeze([
    'detached', 'paint-hidden', 'aria-hidden', 'offscreen', 'clipped',
    'pointer-events-none', 'occluded', 'blocking-layer', 'recycled-row',
  ]),
});

const LAYER_RANK = Object.freeze({ base: 0, 'fixed-sticky': 1, floating: 2, blocking: 3, 'top-layer': 4 });

/** 文档壳：html/body/main（及 rootwebarea/main landmark）永远不是遮挡前景。 */
const ROOT_SHELL_TAGS = new Set(['html', 'body', 'main']);
const ROOT_SHELL_ROLES = new Set(['main', 'rootwebarea', 'webarea']);

function lowerText(value) {
  return String(value == null ? '' : value).trim().toLowerCase();
}

function numberOrNull(value) {
  if (value == null || value === '') return null;
  const number = Number(value);
  return Number.isFinite(number) ? number : null;
}

/** 是否文档壳（html/body/main 或 main/rootwebarea landmark）。 */
export function isRootDocumentShell(node) {
  if (!node || typeof node !== 'object') return false;
  const tag = lowerText(node.tag || node.tagName);
  const role = lowerText(node.role);
  return ROOT_SHELL_TAGS.has(tag) || ROOT_SHELL_ROLES.has(role);
}

/** 页面骨架（文档壳 + main landmark）不算阻挡层，也不该折起基础页。 */
export function isNonBlockingPageStructure(node) {
  return isRootDocumentShell(node) || lowerText(node && node.tag) === 'main';
}

/** 定位且显式 z-index 的元素才建立/参与堆叠上下文排序。 */
function positionedZIndexOf(facts) {
  if (!facts || typeof facts !== 'object') return null;
  const position = lowerText(facts.position || (facts.styles && facts.styles.position));
  if (!position || position === 'static') return null;
  return numberOrNull(facts.zIndex != null ? facts.zIndex : (facts.styles && facts.styles['z-index']));
}

function ancestorFactsOf(node) {
  if (!node || typeof node !== 'object') return [];
  if (Array.isArray(node.stackingAncestors)) return node.stackingAncestors;
  if (Array.isArray(node.ancestorFacts)) return node.ancestorFacts;
  if (Array.isArray(node.domAncestors)) return node.domAncestors;
  if (Array.isArray(node.ancestors)) return node.ancestors;
  return [];
}

/**
 * 是否画在页面正常流之后（负 z-index 装饰背景 / 文档壳），不能当作遮挡前景。
 * 与 0.6 基线 packages/vom/src/layers.ts 的 isBehindPageNormalFlow 同口径：
 * - html/body/main 文档壳永远算“在正常流之后”（不是遮挡前景）；
 * - z-index < 0 的定位元素、以及处在负 z-index 堆叠上下文里的后代算在正常流之后；
 * - 但 z-index:-1 背景包在正 z-index 模态壳里时画在模态壳层级上，仍可遮挡：
 *   页面侧层事实带 rootZIndex（栈上最靠根的定位 z-index）时以它为准。
 * @param {object} node 节点/层事实：tag|role|position|zIndex|paintOrder|rootZIndex|ancestors
 * @returns {boolean}
 */
export function isBehindPageNormalFlow(node) {
  if (!node || typeof node !== 'object') return false;
  if (isRootDocumentShell(node)) return true;
  if (node.modal === true) return false;
  const rootZIndex = numberOrNull(node.rootZIndex);
  if (rootZIndex != null) return rootZIndex < 0;
  const ownZ = positionedZIndexOf(node);
  const ownRawZ = numberOrNull(node.zIndex != null ? node.zIndex : (node.styles && node.styles['z-index']));
  const layerFact = node.layerKind != null || node.kind != null;
  // 层模型条目丢了 position（只有 z-index 数值）：负 z 条目没有正模态壳证据时按装饰背景处理。
  if (ownZ == null && layerFact && ownRawZ != null && ownRawZ < 0) return true;
  let outermostZ = ownZ;
  let negativePaintOrder = Number(node.paintOrder) < 0;
  // page-lib 的堆叠链（chain 自身→根）与扩展侧的祖先事实都接受。
  const chain = Array.isArray(node.chain) ? node.chain : ancestorFactsOf(node);
  for (const ancestor of chain) {
    if (!ancestor || typeof ancestor !== 'object') continue;
    const ancestorRootZ = numberOrNull(ancestor.rootZIndex);
    if (ancestorRootZ != null) return ancestorRootZ < 0;
    const z = positionedZIndexOf(ancestor);
    if (z != null) outermostZ = z;
    const ancestorRawZ = numberOrNull(ancestor.zIndex != null ? ancestor.zIndex : (ancestor.styles && ancestor.styles['z-index']));
    if (z == null && ancestorRawZ != null && ancestorRawZ < 0 && (ancestor.layerKind != null || ancestor.kind != null)) return true;
    if (Number(ancestor.paintOrder) < 0) negativePaintOrder = true;
  }
  if (outermostZ != null) return outermostZ < 0;
  return negativePaintOrder;
}

/**
 * 渲染不透明度：自身 opacity × 祖先组 opacity。
 * 页面侧只提供自身默认值时不引入祖先（视为 1），保持既有判定零漂移。
 * @param {object} node 节点事实：renderedOpacity | opacity/styleOpacity/styles.opacity + ancestors/opacityChain
 * @returns {number} 0..1
 */
export function renderedOpacity(node) {
  if (!node || typeof node !== 'object') return 1;
  const direct = numberOrNull(node.renderedOpacity);
  if (direct != null) return Math.round(Math.min(1, Math.max(0, direct)) * 1000) / 1000;
  let product = 1;
  const push = (value) => {
    const number = numberOrNull(value);
    if (number != null) product *= Math.min(1, Math.max(0, number));
  };
  push(node.opacity != null ? node.opacity : node.styleOpacity);
  if (node.styles && node.styles.opacity != null && node.opacity == null && node.styleOpacity == null) push(node.styles.opacity);
  const chain = Array.isArray(node.opacityChain) ? node.opacityChain : ancestorFactsOf(node);
  for (const ancestor of chain) {
    if (!ancestor || typeof ancestor !== 'object') continue;
    push(ancestor.opacity != null ? ancestor.opacity : (ancestor.styles && ancestor.styles.opacity));
  }
  return Math.round(product * 1000) / 1000;
}

function rectOf(node) {
  if (!node || typeof node !== 'object') return null;
  const source = node.bounds || node.rect || null;
  if (!source || typeof source !== 'object') return null;
  const x = Number(source.x);
  const y = Number(source.y);
  const width = Number(source.width != null ? source.width : source.w);
  const height = Number(source.height != null ? source.height : source.h);
  if (![x, y, width, height].every((value) => Number.isFinite(value))) return null;
  return { x, y, width, height };
}

export function rectArea(rect) {
  if (!rect) return 0;
  return Math.max(0, rect.width) * Math.max(0, rect.height);
}

function intersects(a, b) {
  if (!a || !b) return false;
  return a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;
}

function insideRect(x, y, rect) {
  return x >= rect.x && x <= rect.x + rect.width && y >= rect.y && y <= rect.y + rect.height;
}

/** 9 个内缩采样点全部被覆盖才算遮挡，避免角/边部分重叠误杀。 */
function fullyCovered(rect, candidate) {
  for (const fx of [0.1, 0.5, 0.9]) {
    for (const fy of [0.1, 0.5, 0.9]) {
      if (!insideRect(rect.x + rect.width * fx, rect.y + rect.height * fy, candidate)) return false;
    }
  }
  return true;
}

/** 控件 9 个内缩交互采样点。 */
function samplePoints(rect) {
  const points = [];
  for (const fx of [0.1, 0.5, 0.9]) {
    for (const fy of [0.1, 0.5, 0.9]) {
      points.push({ x: rect.x + rect.width * fx, y: rect.y + rect.height * fy });
    }
  }
  return points;
}

/**
 * 多区域联合覆盖：单个前景矩形都不足以盖住全部 9 点时，若“多个合格前景矩形合起来”
 * 覆盖了全部 9 点，仍算遮挡（0.6 基线的 multi-region joint coverage）。
 * 单个矩形能全覆盖时由调用方先走原路径，语义不变。
 * @returns {{occluderId:string, coverage:number, joint:true, regions:number}|null}
 */
function jointOccluder(rect, candidates, selfId, ancestry) {
  const points = samplePoints(rect);
  const counts = new Map();
  for (const point of points) {
    let hit = null;
    for (const candidate of candidates) {
      if (candidate.id === selfId || ancestry.has(candidate.id)) continue;
      if (insideRect(point.x, point.y, candidate.rect)) { hit = candidate.id; break; }
    }
    if (!hit) return null;
    counts.set(hit, (counts.get(hit) || 0) + 1);
  }
  let topId = null;
  let topCount = 0;
  for (const [candidateId, count] of counts) {
    if (count > topCount) { topId = candidateId; topCount = count; }
  }
  if (!topId) return null;
  return { occluderId: topId, coverage: 1, joint: true, regions: counts.size };
}

function overlapArea(a, b) {
  if (!intersects(a, b)) return 0;
  const width = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
  const height = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
  return Math.max(0, width) * Math.max(0, height);
}

/** 视口外判定：与 vom-weights 既有口径完全一致（只按矩形）。 */
export function isOffscreenNode(node) {
  const rect = rectOf(node) || {};
 // 兼容 page-lib 的 rect {x,y,w,h}
  const x = Number(rect.x != null ? rect.x : node && node.rect && node.rect.x) || 0;
  const y = Number(rect.y != null ? rect.y : node && node.rect && node.rect.y) || 0;
  const width = Number(rect.width != null ? rect.width : rect.w) || 0;
  const height = Number(rect.height != null ? rect.height : rect.h) || 0;
  return x < -1000 || y < -1000 || width <= 0 || height <= 0;
}

/** pointer-events: none 的统一判定（节点事实或 DOMSnapshot 事实都适用）。 */
export function isPointerTransparent(nodeOrFact) {
  if (!nodeOrFact || typeof nodeOrFact !== 'object') return false;
  if (String(nodeOrFact.pointerEvents || '').toLowerCase() === 'none') return true;
  if (nodeOrFact.hitTest === 'pointer-events-none') return true;
  const styles = nodeOrFact.styles && typeof nodeOrFact.styles === 'object' ? nodeOrFact.styles : null;
  return Boolean(styles && String(styles['pointer-events'] || '').toLowerCase() === 'none');
}

/** DOMSnapshot/AX 事实的可见性（blocking-layers 原口径：必须显式 visible:true）。 */
export function isFactVisible(fact) {
  return Boolean(fact && fact.visible === true);
}

/** 页面侧 paint 事实：paintVisible=false 或 display/visibility/opacity 时给出原因。 */
export function paintHiddenReason(node) {
  if (!node || typeof node !== 'object') return null;
  if (node.paintVisible === false && node.hiddenReason) return String(node.hiddenReason);
  const display = String(node.display || (node.styles && node.styles.display) || '').toLowerCase();
  if (display === 'none') return 'display-none';
  const visibility = String(node.styleVisibility || node.visibility || (node.styles && node.styles.visibility) || '').toLowerCase();
  if (visibility === 'hidden' || visibility === 'collapse') return 'visibility-hidden';
  const opacity = String(node.styleOpacity != null ? node.styleOpacity : (node.opacity == null ? '' : node.opacity)).trim();
  if (opacity && Number(opacity) === 0) return 'opacity-zero';
  // 祖先 opacity 相乘后为 0：子树整体不渲染（rendered 事实）。
  if (renderedOpacity(node) <= 0) return 'opacity-zero';
  if (node.paintVisible === false) return node.hiddenReason ? String(node.hiddenReason) : 'paint-hidden';
  return null;
}

/**
 * 兼容 vom-weights 的既有口径（分值必须零漂移）：
 * - offscreen：矩形越界/零面积；
 * - hiddenBlocked：clickable===false 且 hitTest==='blocked'；
 * - hiddenAria：visible===false 或 ariaHidden===true；
 * - occluded：hitTest==='blocked'。
 */
export function visibilityFlags(node) {
  const hitTest = String((node && node.hitTest) || '');
  return {
    offscreen: isOffscreenNode(node),
    hiddenBlocked: Boolean(node && node.clickable === false && hitTest === 'blocked'),
    hiddenAria: Boolean(node && (node.visible === false || node.ariaHidden === true)),
    occluded: hitTest === 'blocked',
    pointerTransparent: isPointerTransparent(node),
    paintHidden: Boolean(paintHiddenReason(node)),
  };
}

function layerInfoOf(node) {
  const kind = String((node && (node.layerKind || node.kind)) || '');
  return {
    kind: kind || null,
    rank: LAYER_RANK[kind] != null ? LAYER_RANK[kind] : kind ? 2 : 0,
    zIndex: Number.isFinite(Number(node && node.zIndex)) ? Number(node.zIndex) : null,
    blocking: Boolean(node && node.blocking === true),
    paintOrder: Number.isFinite(Number(node && node.paintOrder)) ? Number(node.paintOrder) : null,
  };
}

/** paint-order 比较：层种类 → z-index → 页面 paintOrder；返回负数表示 a 先画。 */
export function comparePaintOrder(a, b) {
  const left = layerInfoOf(a);
  const right = layerInfoOf(b);
  if (left.rank !== right.rank) return left.rank - right.rank;
  const leftZ = left.zIndex == null ? 0 : left.zIndex;
  const rightZ = right.zIndex == null ? 0 : right.zIndex;
  if (leftZ !== rightZ) return leftZ - rightZ;
  const leftP = left.paintOrder == null ? 0 : left.paintOrder;
  const rightP = right.paintOrder == null ? 0 : right.paintOrder;
  if (leftP !== rightP) return leftP - rightP;
  return 0;
}

/**
 * 统一可见性判定。
 * @param {object} node 节点事实（页面侧 + 扩展侧均可）
 * @param {{occluder?:{occluderId?:string, coverage?:number}|null}} [options]
 * @returns {{version:number, paintable:boolean, visible:boolean, interactive:boolean,
 * pointerEvents:string|null, reasons:string[], reason:string|null,
 * offscreen:boolean, clipped:boolean, occluded:boolean, blocked:boolean,
 * paint:{layerKind:string|null, zIndex:number|null, blocking:boolean, paintOrder:number|null}}}
 */
export function evaluateVisibility(node, options = {}) {
  const input = node && typeof node === 'object' ? node : {};
  const reasons = [];
  const push = (reason) => {
    if (!reasons.includes(reason)) reasons.push(reason);
  };
  if (input.detached === true) push('detached');
  const hiddenReason = paintHiddenReason(input);
  if (hiddenReason || input.visible === false) push('paint-hidden');
  if (input.ariaHidden === true) push('aria-hidden');
  const offscreen = input.offscreen === true || input.inViewport === false || input.hitTest === 'offscreen' || isOffscreenNode(input);
  if (offscreen) push('offscreen');
  const clipped = input.clipped === true || input.clip === true || (input.clippedBy != null && input.clippedBy !== '');
  if (clipped) push('clipped');
  const pointerEvents = input.pointerEvents == null
    ? (input.styles && input.styles['pointer-events'] != null ? String(input.styles['pointer-events']) : null)
    : String(input.pointerEvents);
  if (isPointerTransparent(input)) push('pointer-events-none');
  const hitTest = String(input.hitTest || '');
  const blocked = hitTest === 'blocked';
  if (blocked) push('occluded');
  const occluder = options.occluder || null;
  if (occluder && occluder.occluderId != null && !blocked) push('occluded');
  if (input.underBlockingLayer != null && input.underBlockingLayer !== false) push('blocking-layer');
  const anchor = input.anchor && typeof input.anchor === 'object' ? input.anchor : null;
  if (anchor && anchor.recycled === true) push('recycled-row');
  const hardHidden = reasons.some((reason) => GATE_MODES.paintable.includes(reason));
  const paint = layerInfoOf(input);
  const ordered = VISIBILITY_REASONS.filter((reason) => reasons.includes(reason));
  return {
    version: VOM_VISIBILITY_VERSION,
    paintable: !hardHidden,
    visible: !reasons.some((reason) => GATE_MODES.visible.includes(reason)),
    interactive: !reasons.some((reason) => GATE_MODES.interactable.includes(reason)),
    pointerEvents,
    offscreen,
    clipped,
    occluded: reasons.includes('occluded') || reasons.includes('blocking-layer'),
    blocked,
    paint,
    reasons: ordered,
    reason: ordered[0] || null,
  };
}

function nodeIdOf(node) {
  if (!node || typeof node !== 'object') return null;
  if (node.id != null && node.id !== '') return String(node.id);
  if (node.ref) return String(node.ref);
  if (node.stableRef) return String(node.stableRef);
  return null;
}

function ancestryOf(node) {
  const ids = new Set();
  if (!node || typeof node !== 'object') return ids;
  if (Array.isArray(node.ancestorIds)) for (const id of node.ancestorIds) if (id != null) ids.add(String(id));
  if (Array.isArray(node.ancestors)) {
    for (const item of node.ancestors) {
      if (!item) continue;
      const id = item.ref || item.id;
      if (id) ids.add(String(id));
    }
  }
  return ids;
}

/**
 * 用 paint-order + 层模型 + 几何求遮挡者。
 * 规则：只在“更高 paint-order 的阻挡层/顶层节点”里找；祖先/后代互相覆盖不算遮挡
 * （父容器本来就包住子元素，页面 hit-test 会把子元素判成可命中）；覆盖率 >= threshold 才记。
 * 文档壳、画在正常流之后的负 z-index 装饰背景、渲染不透明度为 0 的层都不算遮挡前景。
 * @param {Array} nodes 节点事实（需要 id/ref + bounds/rect）
 * @param {{layers?:Array, threshold?:number, limit?:number}} [options]
 * @returns {{byId:Map<string,{occluderId:string, coverage:number}>, count:number, checked:number}}
 */
export function resolveOcclusion(nodes, options = {}) {
  const max = Math.min(Math.max(Number(options.limit) || 600, 1), 4000);
  const threshold = Math.min(Math.max(Number(options.threshold) || 0.85, 0.3), 1);
  const list = (Array.isArray(nodes) ? nodes : []).slice(0, max);
  const byId = new Map();
  const candidates = [];
  for (const node of list) {
    const rect = rectOf(node);
    if (!rect) continue;
    const id = nodeIdOf(node);
    if (!id) continue;
    const info = layerInfoOf(node);
    const explicitBlocking = node.blocking === true || node.layerKind === 'blocking' || node.layerKind === 'top-layer';
    const dialogRole = ['dialog', 'alertdialog', 'overlay', 'mask', 'backdrop'].includes(String(node.role || '').toLowerCase());
    // 文档壳 / 负 z-index 装饰背景 / 渲染不透明度为 0 的层不是遮挡前景（isBehindPageNormalFlow 同口径）。
    if (isNonBlockingPageStructure(node)) continue;
    if (isBehindPageNormalFlow(node)) continue;
    if (renderedOpacity(node) <= 0) continue;
    if (explicitBlocking || dialogRole) {
      candidates.push({ id, rect, node, rank: info.rank, zIndex: info.zIndex, paintOrder: info.paintOrder });
    }
  }
 // 层模型里的阻挡层也参与遮挡（AX/DOMSnapshot 交叉检查得到的层）。
  for (const layer of Array.isArray(options.layers) ? options.layers : []) {
    if (!layer || layer.blocking !== true) continue;
    if (isNonBlockingPageStructure(layer)) continue;
    if (isBehindPageNormalFlow(layer)) continue;
    if (renderedOpacity(layer) <= 0) continue;
    const rect = rectOf(layer);
    if (!rect) continue;
    const id = nodeIdOf(layer);
    if (!id) continue;
    if (candidates.some((item) => item.id === id)) continue;
    const info = layerInfoOf(layer);
    candidates.push({ id, rect, node: layer, rank: info.rank, zIndex: info.zIndex, paintOrder: info.paintOrder });
  }
  candidates.sort((a, b) => (b.rank - a.rank) || ((b.zIndex || 0) - (a.zIndex || 0)) || ((b.paintOrder || 0) - (a.paintOrder || 0)));
  let checked = 0;
  for (const node of list) {
    const id = nodeIdOf(node);
    if (!id) continue;
    if (node.underBlockingLayer === true) {
      const blocker = candidates.find((item) => item.id !== id && !ancestryOf(node).has(item.id));
      if (blocker) byId.set(id, { occluderId: blocker.id, coverage: 1 });
      continue;
    }
    const rect = rectOf(node);
    if (!rect) continue;
    const area = rectArea(rect);
    if (!(area > 0)) continue;
    const ancestry = ancestryOf(node);
    checked += 1;
    let single = null;
    for (const candidate of candidates) {
      if (candidate.id === id) continue;
      if (ancestry.has(candidate.id)) continue;
      if (!fullyCovered(rect, candidate.rect)) continue;
      const coverage = overlapArea(rect, candidate.rect) / area;
      if (coverage < threshold) continue;
      single = { occluderId: candidate.id, coverage: Math.round(coverage * 1000) / 1000 };
      break;
    }
    if (single) {
      byId.set(id, single);
      continue;
    }
    // 单矩形不够、但多区域合起来盖住全部 9 点：按联合覆盖判遮挡。
    const joint = jointOccluder(rect, candidates, id, ancestry);
    if (joint) byId.set(id, joint);
  }
  return { byId, count: byId.size, checked };
}

/**
 * 按 gate 模式过滤。返回保留节点、丢弃节点与按原因计数，供 observe 诊断使用。
 * @param {Array} nodes
 * @param {{mode?:'paintable'|'visible'|'interactable', occlusion?:{byId:Map}}} [options]
 */
export function applyVisibilityGate(nodes, { mode = 'paintable', occlusion = null } = {}) {
  const rules = GATE_MODES[mode] || GATE_MODES.paintable;
  const occById = occlusion && occlusion.byId instanceof Map ? occlusion.byId : new Map();
  const kept = [];
  const dropped = [];
  const byReason = {};
  for (const node of Array.isArray(nodes) ? nodes : []) {
    const id = nodeIdOf(node) || ('n' + kept.length);
    const occluder = occById.get(id) || null;
    const verdict = evaluateVisibility(node, { occluder });
    const failed = verdict.reasons.filter((reason) => rules.includes(reason));
    if (failed.length) {
      const reason = failed[0];
      byReason[reason] = (byReason[reason] || 0) + 1;
      dropped.push({ id, reason, reasons: failed });
    } else {
      kept.push(node);
    }
  }
  const input = (Array.isArray(nodes) ? nodes : []).length;
  return {
    version: VOM_VISIBILITY_VERSION,
    mode,
    rules: rules.slice(),
    nodes: kept,
    kept: kept.length,
    dropped,
    counts: { input, kept: kept.length, dropped: dropped.length, byReason },
  };
}

/** gate 结果的紧凑摘要（observe 输出的 vomVisibility）。 */
export function summarizeVisibilityGate(result) {
  const counts = result && result.counts ? result.counts : { input: 0, kept: 0, dropped: 0, byReason: {} };
  return {
    version: VOM_VISIBILITY_VERSION,
    mode: result && result.mode ? result.mode : 'paintable',
    input: counts.input,
    kept: counts.kept,
    dropped: counts.dropped,
    byReason: { ...(counts.byReason || {}) },
  };
}

/** payload 节点上的紧凑 visibility 字段：保留判定与证据，不放大观测体积。 */
export function visibilityPayload(node, options = {}) {
  const verdict = evaluateVisibility(node, options);
  return {
    version: verdict.version,
    paintable: verdict.paintable,
    visible: verdict.visible,
    interactive: verdict.interactive,
    pointer: verdict.pointerEvents,
    paint: verdict.paint,
    reason: verdict.reason,
    reasons: verdict.reasons,
    ...(options.occluder && options.occluder.occluderId != null && verdict.occluded
      ? { occluder: { id: String(options.occluder.occluderId), coverage: options.occluder.coverage == null ? null : options.occluder.coverage } }
      : {}),
  };
}

export function visibilityVersion() {
  return VOM_VISIBILITY_VERSION;
}
