// 负 z-index 装饰背景 / 文档壳 / 祖先 opacity 相乘：遮挡前景与渲染事实（site S5 / global A09）。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  evaluateVisibility,
  isBehindPageNormalFlow,
  isNonBlockingPageStructure,
  isRootDocumentShell,
  renderedOpacity,
  resolveOcclusion,
} from '../../extension/src/lib/vom-visibility.js';

const source = readFileSync(new URL('../../extension/injected/page-lib.js', import.meta.url), 'utf8');

const FULL = { x: 0, y: 0, width: 800, height: 600 };
const BUTTON = { id: '@e1', role: 'button', tag: 'button', clickable: true, hitTest: 'self', bounds: { x: 20, y: 20, width: 120, height: 40 } };

test('负 z-index 装饰背景不算遮挡前景', () => {
  const background = { id: 'bg', tag: 'div', position: 'fixed', zIndex: -1, blocking: true, layerKind: 'floating', bounds: FULL };
  assert.equal(isBehindPageNormalFlow(background), true);
  const result = resolveOcclusion([BUTTON], { layers: [background] });
  assert.equal(result.byId.has('@e1'), false, '负 z-index 背景不应把按钮判成被遮挡');
  // 层模型条目没有 position 事实时，负 z 条目仍按装饰背景处理（正模态壳需要 rootZIndex 证据）。
  assert.equal(isBehindPageNormalFlow({ id: 'l2-bg', layerKind: 'floating', zIndex: -1, bounds: FULL }), true);
  assert.equal(resolveOcclusion([BUTTON], { layers: [{ id: 'l2-bg', layerKind: 'floating', zIndex: -1, blocking: true, bounds: FULL }] }).byId.has('@e1'), false);
});

test('负 z-index 堆叠上下文里的后代也算画在正常流之后', () => {
  assert.equal(isBehindPageNormalFlow({
    tag: 'span',
    chain: [
      { position: 'static', zIndex: null },
      { position: 'absolute', zIndex: -1 },
      { position: 'static', zIndex: null },
    ],
  }), true);
  // z-index:0 / 正常流里的元素不是“在正常流之后”。
  assert.equal(isBehindPageNormalFlow({
    tag: 'span',
    chain: [{ position: 'static', zIndex: null }, { position: 'relative', zIndex: 0 }],
  }), false);
  assert.equal(isBehindPageNormalFlow({ tag: 'button', zIndex: 0 }), false);
});

test('正 z-index 模态内的负 z-index 背景仍算遮挡', () => {
  const insideModal = {
    id: 'modal-bg',
    tag: 'div',
    position: 'absolute',
    zIndex: -1,
    rootZIndex: 1000,
    blocking: true,
    layerKind: 'blocking',
    bounds: FULL,
  };
  assert.equal(isBehindPageNormalFlow(insideModal), false);
  const occluded = resolveOcclusion([BUTTON], { layers: [insideModal] });
  assert.equal(occluded.byId.get('@e1')?.occluderId, 'modal-bg');

  // 也支持祖先链表达“包在正 z-index 模态壳里”，不依赖页面侧 rootZIndex。
  assert.equal(isBehindPageNormalFlow({
    tag: 'div',
    position: 'absolute',
    zIndex: -1,
    layerKind: 'blocking',
    ancestors: [{ position: 'fixed', zIndex: 1000 }],
  }), false);
});

test('html/body/main 文档壳不是遮挡前景', () => {
  for (const tag of ['html', 'body', 'main']) {
    assert.equal(isRootDocumentShell({ tag }), true);
    assert.equal(isNonBlockingPageStructure({ tag }), true);
    assert.equal(isBehindPageNormalFlow({ tag, blocking: true, layerKind: 'blocking', bounds: FULL }), true);
  }
  assert.equal(isRootDocumentShell({ role: 'main' }), true);
  assert.equal(isRootDocumentShell({ role: 'rootwebarea' }), true);
  assert.equal(isRootDocumentShell({ tag: 'div', role: 'button' }), false);
  const shellAsLayer = { id: 'shell', tag: 'body', blocking: true, zIndex: 10, bounds: FULL };
  assert.equal(resolveOcclusion([BUTTON], { layers: [shellAsLayer] }).byId.has('@e1'), false);
});

test('祖先 opacity 相乘：渲染不透明度是自身 × 祖先组 opacity', () => {
  assert.equal(renderedOpacity({ opacity: '0.5', opacityChain: [{ opacity: '0.4' }] }), 0.2);
  assert.equal(renderedOpacity({ opacity: 0.5 }), 0.5);
  assert.equal(renderedOpacity({}), 1);
  assert.equal(renderedOpacity({ renderedOpacity: 0.3 }), 0.3);
  assert.equal(renderedOpacity({ opacity: '0.5', ancestors: [{ styles: { opacity: '0' } }] }), 0);
  // 页面侧层事实带 renderedOpacity 时直接采用（不再二次相乘）。
  assert.equal(renderedOpacity({ layerKind: 'blocking', renderedOpacity: 0.25 }), 0.25);
});

test('祖先 opacity 为 0 的层不参与遮挡；paint 判定同步为 opacity-zero', () => {
  const faded = {
    id: 'faded',
    tag: 'div',
    blocking: true,
    layerKind: 'blocking',
    zIndex: 10,
    bounds: FULL,
    opacity: '0.6',
    opacityChain: [{ opacity: '0' }],
  };
  assert.equal(renderedOpacity(faded), 0);
  assert.equal(resolveOcclusion([BUTTON], { layers: [faded] }).byId.has('@e1'), false);
  const verdict = evaluateVisibility({ ...BUTTON, opacity: '0.6', opacityChain: [{ opacity: '0' }] });
  assert.equal(verdict.paintable, false);
  assert.equal(verdict.reason, 'paint-hidden');
});

test('page-lib 27 分块与扩展侧同口径：文档壳/负 z 背景/正模态背景', () => {
  const block = source.match(/\/\/ <stacking-context>([\s\S]*?)\/\/ <\/stacking-context>/);
  assert.ok(block, 'page-lib 的 27 分块缺少 <stacking-context> 标记块');
  const { behindPageNormalFlowFacts } = new Function(block[1] + '\nreturn { behindPageNormalFlowFacts };')();
  assert.equal(behindPageNormalFlowFacts({
    tag: 'body',
    role: '',
    chain: [{ tag: 'body', position: 'static', zIndex: null }],
  }), true);
  assert.equal(behindPageNormalFlowFacts({
    tag: 'div',
    role: '',
    chain: [
      { tag: 'div', position: 'fixed', zIndex: -1 },
      { tag: 'body', position: 'static', zIndex: null },
    ],
  }), true);
  assert.equal(behindPageNormalFlowFacts({
    tag: 'div',
    role: '',
    chain: [
      { tag: 'div', position: 'absolute', zIndex: -1 },
      { tag: 'div', position: 'fixed', zIndex: 1000 },
      { tag: 'body', position: 'static', zIndex: null },
    ],
  }), false);
  assert.equal(behindPageNormalFlowFacts({
    tag: 'div',
    role: '',
    chain: [{ tag: 'div', position: 'relative', zIndex: 2 }],
  }), false);
  // 根壳不裁剪：html/body 只跳过，不作为 overflow 裁剪边界。
  assert.match(source, /if \(tag !== 'html' && tag !== 'body'\)/);
});
