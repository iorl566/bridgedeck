// VOM 多区域联合覆盖：9 点内缩采样（0.1/0.5/0.9）的纯数据夹具，不依赖 DOM/CDP。
// 结论先行：
// - 单区域覆盖全部 9 点 → 判遮挡；只压角/边 → 不判（已实现，resolveOcclusion）；
// - 多条前景区域“各覆盖一部分、拼合覆盖 9 点” → 当前不判遮挡（行为缺口：resolveOcclusion
//   对每个候选单独要求 fullyCovered，:420-428）；本文件把缺口固化成可见断言，不造假成已实现；
// - root 文档壳层、负 z-index 层覆盖 9 点 → 不判遮挡（已实现）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { resolveOcclusion } from '../../extension/src/lib/vom-visibility.js';

const source = readFileSync(new URL('../../extension/src/lib/vom-visibility.js', import.meta.url), 'utf8');

// fullyCovered/insideRect 未导出（模块私有），按源码切片取出纯函数来直接断言采样语义；
// 行为断言仍走公开导出 resolveOcclusion。
function loadCoverageHelpers() {
  const start = source.indexOf('function insideRect(x, y, rect) {');
  const end = source.indexOf('function overlapArea(a, b) {');
  assert.ok(start >= 0 && end > start, 'vom-visibility.js 缺少 insideRect/fullyCovered 采样实现');
  return new Function(source.slice(start, end) + '\nreturn { insideRect, fullyCovered };')();
}

const { insideRect, fullyCovered } = loadCoverageHelpers();

const TARGET = { id: '@ctl', role: 'button', clickable: true, hitTest: 'self', paintOrder: 1, bounds: { x: 100, y: 100, width: 100, height: 100 } };
const FULL = { x: 0, y: 0, width: 800, height: 600 };
// 目标 9 个采样点：x/y 各取 110、150、190。
const SAMPLES = [0.1, 0.5, 0.9].flatMap((fx) => [0.1, 0.5, 0.9].map((fy) => ({
  x: TARGET.bounds.x + TARGET.bounds.width * fx,
  y: TARGET.bounds.y + TARGET.bounds.height * fy,
})));

/** 前景区域层事实：blocking 候选（fixed/absolute/sticky 只是定位事实，不改变 9 点规则）。 */
function region(id, bounds, extra = {}) {
  return { id, blocking: true, layerKind: 'blocking', position: 'fixed', zIndex: 10, bounds, ...extra };
}

function occludedBy(layers) {
  const result = resolveOcclusion([TARGET], { layers });
  return result.byId.get('@ctl') || null;
}

test('9 点采样规则：0.1/0.5/0.9 九个内缩点全部命中才算单区域覆盖', () => {
  // 源码守护：采样点与 insideRect 的闭区间判定。
  assert.match(source, /for \(const fx of \[0\.1, 0\.5, 0\.9\]\)/);
  assert.match(source, /for \(const fy of \[0\.1, 0\.5, 0\.9\]\)/);
  assert.match(source, /if \(!insideRect\(rect\.x \+ rect\.width \* fx, rect\.y \+ rect\.height \* fy, candidate\)\) return false;/);
  assert.equal(SAMPLES.length, 9);
  // 全覆盖 vs 角/边只覆盖一部分：完全相同的采样点集合，结论不同。
  assert.equal(fullyCovered(TARGET.bounds, { x: 90, y: 90, width: 120, height: 120 }), true);
  assert.equal(fullyCovered(TARGET.bounds, { x: 90, y: 90, width: 30, height: 30 }), false, '只压左上角');
  assert.equal(fullyCovered(TARGET.bounds, { x: 100, y: 90, width: 100, height: 20 }), false, '只压上边');
  assert.equal(fullyCovered(TARGET.bounds, { x: 90, y: 100, width: 20, height: 100 }), false, '只压左边');
  assert.equal(fullyCovered(TARGET.bounds, { x: 140, y: 140, width: 20, height: 20 }), false, '只压中心一个点');
});

test('单个 fixed/absolute/sticky 前景区域覆盖全部 9 点 → 判遮挡并给出遮挡者', () => {
  for (const position of ['fixed', 'absolute', 'sticky']) {
    const layer = region('@fore-' + position, { x: 90, y: 90, width: 120, height: 120 }, { position });
    const hit = occludedBy([layer]);
    assert.ok(hit, position + ' 全覆盖 9 点应判遮挡');
    assert.equal(hit.occluderId, '@fore-' + position);
    assert.equal(hit.coverage, 1);
  }
});

test('只覆盖角/边的部分重叠 → 不判遮挡（9 点规则防误杀）', () => {
  const partials = [
    ['左上角小方块', { x: 90, y: 90, width: 30, height: 30 }],
    ['上边横条', { x: 100, y: 90, width: 100, height: 20 }],
    ['左边竖条', { x: 90, y: 100, width: 20, height: 100 }],
    ['右边条', { x: 190, y: 90, width: 40, height: 120 }],
    ['只压中心点', { x: 140, y: 140, width: 20, height: 20 }],
  ];
  for (const [name, bounds] of partials) {
    assert.equal(occludedBy([region('@partial', bounds)]), null, name + ' 不应判成遮挡');
  }
});

test('多个前景区域中任一区域单独覆盖 9 点 → 判遮挡（现有联合判定最接近的形态）', () => {
  const corner = region('@corner', { x: 90, y: 90, width: 30, height: 30 });
  const full = region('@full', { x: 90, y: 90, width: 120, height: 120 });
  const hit = occludedBy([corner, full]);
  assert.ok(hit, '有一个区域单独全覆盖就应判遮挡');
  assert.equal(hit.occluderId, '@full');
});

test('两条区域各覆盖 6/9 点、拼合覆盖全部 9 点 → 判联合遮挡（R8 修复）', () => {
  // 左区域覆盖 x=110/150 两列（6 点），右区域覆盖 x=150/190 两列（6 点），并集=全部 9 点。
  const left = region('@left', { x: 90, y: 90, width: 70, height: 120 });
  const right = region('@right', { x: 140, y: 90, width: 70, height: 120 });
  const unionCovered = SAMPLES.filter(({ x, y }) => insideRect(x, y, left.bounds) || insideRect(x, y, right.bounds));
  assert.equal(unionCovered.length, 9, '两区域拼合确实覆盖全部 9 个采样点');
  // 两侧单独都只有 6 点，必须由“联合覆盖”路径判遮挡。
  assert.equal(fullyCovered(TARGET.bounds, left.bounds), false);
  assert.equal(fullyCovered(TARGET.bounds, right.bounds), false);
  assert.match(source, /function jointOccluder/, '必须有联合覆盖实现');
  const hit = occludedBy([left, right]);
  assert.ok(hit, '多区域联合覆盖全部 9 点应判遮挡');
  assert.equal(hit.coverage, 1);
  assert.equal(hit.joint, true);
  assert.ok(['@left', '@right'].includes(hit.occluderId), 'occluderId 必须是参与联合的区域之一');
});

test('root 文档壳层 / 负 z-index 层覆盖 9 点 → 不判遮挡', () => {
  const layers = [
    { id: '@body', tag: 'body', blocking: true, bounds: FULL },
    { id: '@html', tag: 'html', blocking: true, bounds: FULL },
    { id: '@main', tag: 'main', role: 'main', blocking: true, bounds: FULL },
    // 负 z-index 装饰背景（根堆叠上下文/文档壳）：即使几何全覆盖也不算遮挡前景。
    { id: '@bg-negative', blocking: true, layerKind: 'floating', zIndex: -1, bounds: FULL },
    { id: '@bg-negative-positioned', blocking: true, layerKind: 'floating', position: 'fixed', zIndex: -1, bounds: FULL },
    { id: '@bg-negative-root', blocking: true, layerKind: 'floating', position: 'fixed', zIndex: 5, rootZIndex: -2, bounds: FULL },
  ];
  for (const layer of layers) {
    assert.equal(occludedBy([layer]), null, layer.id + ' 不应把控件判成遮挡');
  }
  // 负 z-index 层存在时，正 z-index 全覆盖前景仍应正常判遮挡（不是整段跳过）。
  const hit = occludedBy([layers[3], region('@fore', { x: 90, y: 90, width: 120, height: 120 })]);
  assert.ok(hit);
  assert.equal(hit.occluderId, '@fore');
});
