// F23（BSK 0.7.1）：虚拟列表滚动后二次校验。
// 覆盖三层：
// 1) 纯函数 compareRowIdentity：同一条记录滚进视口（transform/scrollTop/recycled 变化）不算换行；
//    槽位换成另一条记录（rowKey/rowText/index 变化）必须拒绝；
// 2) 运行时 recheckActionRowAnchor / scrollAndRecheckRowAnchor（注入 deps 模拟滚动后回收）；
// 3) 真实动作入口：click / fill / select 走“先滚动、再复核、后派发”，回收时 0 次输入派发。
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const listener = () => ({ addListener() {}, removeListener() {}, hasListener: () => false });
const cdpLog = [];
const pageLog = [];
const page = {
  anchor: null,
  scrolls: 0,
  recycleOnScroll: false,
  recycleAfterScrolls: 0,
  recycleOnFocus: false,
};
const read = (rel) => readFileSync(new URL('../../' + rel, import.meta.url), 'utf8');

function rowAnchor(patch = {}) {
  return {
    ariaRowIndex: 12,
    dataIndex: 12,
    transform: 'matrix(1, 0, 0, 1, 0, -48)',
    rowKey: 'order-0012',
    rowText: 'ORD-0012 张三 待发货 128.00',
    containerScrollTop: 496,
    recycled: false,
    role: 'row',
    tag: 'div',
    ...patch,
  };
}

/** 同一槽位被回收成另一条记录：行号/行键/行文本都变了。 */
function recycledAnchor() {
  return rowAnchor({
    ariaRowIndex: 13,
    dataIndex: 13,
    rowKey: 'order-0013',
    rowText: 'ORD-0013 李四 已取消 0.00',
    transform: 'matrix(1, 0, 0, 1, 0, -196)',
    containerScrollTop: 680,
  });
}

/** 同一条记录被滚进视口：只有布局字段变化，页面侧还可能把 recycled 标成 true。 */
function scrolledAnchor() {
  return rowAnchor({
    transform: 'matrix(1, 0, 0, 1, 0, -160)',
    containerScrollTop: 720,
    recycled: true,
  });
}

function pageCommand(name, args) {
  const target = args || {};
  pageLog.push({ name, args: target });
  if (name === 'scroll-to') {
    page.scrolls += 1;
    const recycle = page.recycleOnScroll
      || (page.recycleAfterScrolls > 0 && page.scrolls >= page.recycleAfterScrolls);
    page.anchor = recycle ? recycledAnchor() : scrolledAnchor();
    return { ok: true };
  }
  if (name === 'row-anchor') return { anchor: page.anchor, revision: 9 };
  if (name === 'hit-test') return { state: 'self', occludedBy: null, rect: { x: 10, y: 10, w: 120, h: 32 } };
  if (name === 'point') return { x: 60, y: 28, width: 120, height: 32 };
  if (name === 'fill-focus') {
    if (page.focusError) return { __error: page.focusError };
    if (page.selectFast) return { ok: true, textLike: false, reason: 'programmatic-only', inputType: 'select-one' };
    if (page.recycleOnFocus) page.anchor = recycledAnchor();
    return {
      ok: true,
      textLike: true,
      tag: 'input',
      type: 'text',
      focused: true,
      hasFocus: true,
      hadValue: false,
      before: '',
    };
  }
  if (name === 'node-signature') return { present: true, tag: 'select', disabled: false };
  if (name === 'fill-verify') {
    return { ok: true, value: target.expected === undefined ? '' : target.expected, expected_value: target.expected, formatted: false, matches: true };
  }
  if (name === 'fill') return { ok: true };
  if (name === 'select') return { ok: true, value: target.value, label: target.value, selected: [{ value: target.value, label: target.value }] };
  if (name === 'fill-select-contents') return { ok: true, selected: true, coversContents: true };
  return {};
}

globalThis.chrome = {
  runtime: {
    getManifest: () => ({ version: '0.4.5' }),
    onMessage: listener(), onConnect: listener(), onInstalled: listener(), onStartup: listener(),
    sendMessage: async () => ({}),
    getURL: (p) => 'chrome-extension://stub/' + p,
    lastError: null,
  },
  storage: {
    local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  tabs: {
    onRemoved: listener(), onUpdated: listener(), onCreated: listener(), onActivated: listener(),
    query: async () => [],
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://example.test/grid', title: 'Grid', index: 0, active: true }),
    create: async () => ({ id: 1 }),
    remove: async () => {},
    update: async () => ({}),
    captureVisibleTab: async () => 'data:image/png;base64,',
    async sendMessage() { return { ok: true }; },
  },
  windows: { getLastFocused: async () => ({ id: 1 }), get: async () => ({ id: 1, type: 'normal' }), create: async () => ({ id: 1 }), update: async () => ({}), getAll: async () => [] },
  debugger: {
    onEvent: listener(), onDetach: listener(),
    attach: async () => {}, detach: async () => {},
    sendCommand: async (target, method, params) => {
      cdpLog.push({ tabId: target.tabId, method, params: params || {} });
      return {};
    },
  },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
  scripting: {
    async executeScript(options) {
      const args = options && Array.isArray(options.args) ? options.args : null;
      // waitForPaint / 浮层抑制等注入函数（args[0] 不是页面命令名）直接返回成功。
      if (!args || typeof args[0] !== 'string' || args.length < 2) {
        return [{ frameId: 0, result: true }];
      }
      const name = String(args[0]);
      const frameId = options.target && Array.isArray(options.target.frameIds) ? options.target.frameIds[0] : 0;
      const result = pageCommand(name, args[1] || {});
      if (result && result.__error) return [{ frameId, result: { ok: false, error: result.__error } }];
      return [{ frameId, result: { ok: true, result } }];
    },
  },
  downloads: { onCreated: listener(), search: async () => [], download: async () => 1 },
  action: { openPopup: async () => {} },
  permissions: { contains: async () => true },
};

const {
  compareRowIdentity,
  recheckActionRowAnchor,
  scrollAndRecheckRowAnchor,
} = await import('../../extension/src/tools/pointer-primitives.js');
const { click, hover } = await import('../../extension/src/tools/pointer-actions.js');
const { fill } = await import('../../extension/src/tools/fill-actions.js');
const { select } = await import('../../extension/src/tools/interaction.js');

function resetPage(overrides = {}) {
  cdpLog.length = 0;
  pageLog.length = 0;
  page.anchor = rowAnchor();
  page.scrolls = 0;
  page.recycleOnScroll = false;
  page.recycleAfterScrolls = 0;
  page.recycleOnFocus = false;
  page.selectFast = false;
  page.focusError = null;
  Object.assign(page, overrides);
}

const pageNames = () => pageLog.map((item) => item.name);
const mouseEvents = () => cdpLog.filter((item) => item.method === 'Input.dispatchMouseEvent');
const inserts = () => cdpLog.filter((item) => item.method === 'Input.insertText');

// ---------------------------------------------------------------------------
// 1) 纯函数：身份比对忽略布局漂移，只认记录身份
// ---------------------------------------------------------------------------

test('compareRowIdentity：同一记录滚动/translate/recycled 变化不算换行', () => {
  const result = compareRowIdentity(rowAnchor(), scrolledAnchor());
  assert.equal(result.ok, true);
  assert.equal(result.stable, true);
  assert.equal(result.layout_ignored, true);
  assert.equal(result.reason, 'stable');
  assert.equal(result.checks.every((item) => item.ok === true), true, JSON.stringify(result.checks));
  // 非虚拟行/无身份字段：跳过而不是误报。
  const skipped = compareRowIdentity({ transform: 'none' }, null);
  assert.equal(skipped.ok, true);
  assert.equal(skipped.skipped, true);
  assert.equal(skipped.reason, 'no-anchor-identity');
});

test('compareRowIdentity：槽位换成另一条记录（index/rowKey/rowText）必须拒绝', () => {
  const cases = [
    ['recycled-all', recycledAnchor(), 'index-mismatch'],
    ['index-only', rowAnchor({ ariaRowIndex: 13, dataIndex: 13 }), 'index-mismatch'],
    ['row-key-only', rowAnchor({ rowKey: 'order-0013' }), 'row-recycled'],
    ['row-text-only', rowAnchor({ rowText: 'ORD-0013 李四 已取消 0.00' }), 'row-text-changed'],
  ];
  for (const [name, current, reason] of cases) {
    const result = compareRowIdentity(rowAnchor(), current);
    assert.equal(result.ok, false, name + ' 未被拒绝');
    assert.equal(result.code, 'E_TARGET_MISMATCH');
    assert.equal(result.guard, 'virtual-row');
    assert.equal(result.reason, reason, name + ' reason=' + result.reason);
    assert.equal(result.layout_ignored, true);
    assert.equal(result.evidence.guard, 'virtual-row');
    assert.equal(JSON.stringify(result.evidence).includes('张三'), false, '证据泄漏了行正文');
  }
  const missing = compareRowIdentity(rowAnchor(), null, { cause: 'target-not-found' });
  assert.equal(missing.ok, false);
  assert.equal(missing.reason, 'target-not-found');
});

// ---------------------------------------------------------------------------
// 2) 运行时复核：注入 deps 模拟“滚动后 anchor 变化”
// ---------------------------------------------------------------------------

test('recheckActionRowAnchor：无 rowAnchor / 无目标时不启用、不碰页面', async () => {
  let calls = 0;
  const deps = { execPage: async () => { calls += 1; return { anchor: rowAnchor() }; } };
  assert.equal(await recheckActionRowAnchor(4, { ref: '@e2' }, deps), null);
  assert.equal(await recheckActionRowAnchor(4, { rowAnchor: rowAnchor() }, deps), null);
  assert.equal(await recheckActionRowAnchor(null, { ref: '@e2', rowAnchor: rowAnchor() }, deps), null);
  assert.equal(calls, 0, '未启用时不应读取页面');
});

test('recheckActionRowAnchor：滚动后同记录（布局漂移 + recycled=true）通过；换记录抛 E_TARGET_MISMATCH', async () => {
  const stableDeps = {
    execPage: async (tabId, name, args) => {
      assert.equal(name, 'row-anchor');
      assert.deepEqual(args, { ref: '@e2' });
      return { anchor: scrolledAnchor(), revision: 21 };
    },
  };
  const stable = await recheckActionRowAnchor(4, { ref: '@e2', rowAnchor: rowAnchor() }, stableDeps);
  assert.equal(stable.guard, 'virtual-row');
  assert.equal(stable.phase, 'post-scroll');
  assert.equal(stable.stable, true);
  assert.equal(stable.layout_ignored, true);
  assert.equal(stable.anchor_source, 'page-lib:row-anchor');
  assert.equal(stable.revision, 21);
  assert.equal(stable.dispatched, false);

  const recycledDeps = {
    execPage: async () => ({ anchor: recycledAnchor(), revision: 22 }),
  };
  await assert.rejects(
    () => recheckActionRowAnchor(4, { ref: '@e2', rowAnchor: rowAnchor() }, recycledDeps),
    (error) => {
      assert.equal(error.code, 'E_TARGET_MISMATCH');
      assert.equal(error.data.guard, 'virtual-row');
      assert.equal(error.data.phase, 'post-scroll');
      assert.equal(error.data.layout_ignored, true);
      assert.equal(error.data.stable, false);
      assert.equal(error.data.dispatched, false);
      assert.equal(error.data.replay, false);
      assert.equal(error.data.anchor_source, 'page-lib:row-anchor');
      assert.equal(error.data.reason, 'index-mismatch');
      assert.equal(typeof error.data.evidence.check, 'string');
      assert.equal(JSON.stringify(error.data).includes('张三'), false, '错误证据泄漏了行正文');
      return true;
    },
  );
});

test('recheckActionRowAnchor：当前 anchor 读不到时 fail-closed；legacy 字段先纯函数拒绝', async () => {
  await assert.rejects(
    () => recheckActionRowAnchor(4, { ref: '@e2', rowAnchor: rowAnchor() }, { execPage: async () => ({ anchor: null }) }),
    (error) => error.code === 'E_TARGET_MISMATCH' && error.data.reason === 'anchor-missing' && error.data.phase === 'post-scroll',
  );
  await assert.rejects(
    () => recheckActionRowAnchor(4, { ref: '@e2', rowAnchor: { ...rowAnchor(), previousRowIndex: 3 } }),
    (error) => error.code === 'E_TARGET_MISMATCH' && error.data.anchor_source === 'legacy-classifier' && error.data.phase === 'post-scroll',
  );
});

test('scrollAndRecheckRowAnchor：先 scroll-to 再 row-anchor；滚动触发回收时拒绝', async () => {
  let scrolled = false;
  const calls = [];
  const deps = {
    execPage: async (tabId, name, args) => {
      calls.push(name);
      if (name === 'scroll-to') {
        assert.deepEqual(args, { ref: '@e2' });
        scrolled = true;
        return { ok: true };
      }
      if (name === 'row-anchor') {
        assert.equal(scrolled, true, 'row-anchor 必须在 scroll-to 之后读取');
        return { anchor: scrolled ? recycledAnchor() : rowAnchor(), revision: 3 };
      }
      throw new Error('unexpected page call: ' + name);
    },
  };
  await assert.rejects(
    () => scrollAndRecheckRowAnchor(4, { ref: '@e2', rowAnchor: rowAnchor() }, deps),
    (error) => {
      assert.equal(error.code, 'E_TARGET_MISMATCH');
      assert.equal(error.data.phase, 'post-scroll');
      assert.equal(error.data.guard, 'virtual-row');
      assert.deepEqual(calls, ['scroll-to', 'row-anchor']);
      return true;
    },
  );
});

test('scrollAndRecheckRowAnchor：正常滚动（同记录）通过；无 rowAnchor 不滚动；目标缺失交回原路径', async () => {
  const calls = [];
  const stable = await scrollAndRecheckRowAnchor(4, { selector: '#row-12-input', rowAnchor: rowAnchor() }, {
    execPage: async (tabId, name, args) => {
      calls.push(name);
      if (name === 'scroll-to') {
        assert.deepEqual(args, { selector: '#row-12-input' });
        return { ok: true };
      }
      if (name === 'row-anchor') return { anchor: scrolledAnchor(), revision: 4 };
      throw new Error('unexpected page call: ' + name);
    },
  });
  assert.equal(stable.phase, 'post-scroll');
  assert.equal(stable.stable, true);
  assert.deepEqual(calls, ['scroll-to', 'row-anchor']);

  let touched = false;
  assert.equal(await scrollAndRecheckRowAnchor(4, { ref: '@e2' }, { execPage: async () => { touched = true; return {}; } }), null);
  assert.equal(touched, false, '没有 rowAnchor 时不得滚动或读行事实');

  let readAfter = 0;
  const missing = await scrollAndRecheckRowAnchor(4, { selector: '#missing', rowAnchor: rowAnchor() }, {
    execPage: async (tabId, name) => {
      if (name === 'scroll-to') {
        const error = new Error('找不到元素');
        error.code = 'E_NOT_FOUND';
        throw error;
      }
      readAfter += 1;
      return { anchor: null };
    },
  });
  assert.equal(missing, null, '目标缺失应交给调用方的正常解析/重试路径');
  assert.equal(readAfter, 0);

  // scroll-to 的其它失败（如通道错误）仍做一次复核（fail-closed）。
  const channelFailure = await scrollAndRecheckRowAnchor(4, { ref: '@e2', rowAnchor: rowAnchor() }, {
    execPage: async (tabId, name) => {
      if (name === 'scroll-to') {
        const error = new Error('注入通道失败');
        error.code = 'E_INTERNAL';
        throw error;
      }
      return { anchor: scrolledAnchor() };
    },
  });
  assert.equal(channelFailure.phase, 'post-scroll');
  assert.equal(channelFailure.stable, true);
});

// ---------------------------------------------------------------------------
// 3) 动作入口：滚动后回收 → 0 次输入派发 + E_TARGET_MISMATCH
// ---------------------------------------------------------------------------

test('click：滚动后行被回收 → E_TARGET_MISMATCH，0 次鼠标派发；行身份稳定则正常点击', async () => {
  resetPage({ recycleOnScroll: true });
  await assert.rejects(
    () => click({ tabId: 901, ref: '@e2', trusted: true, rowAnchor: rowAnchor() }),
    (error) => {
      assert.equal(error.code, 'E_TARGET_MISMATCH');
      assert.equal(error.data.guard, 'virtual-row');
      assert.equal(error.data.stage, 'post-scroll');
      assert.equal(error.data.layout_ignored, true);
      assert.equal(error.data.dispatched, false);
      assert.match(error.message, /重新 observe/);
      return true;
    },
  );
  assert.equal(mouseEvents().length, 0, '行被回收后不得派发任何鼠标事件');
  assert.deepEqual(pageNames(), ['row-anchor', 'scroll-to', 'row-anchor'], '顺序必须是 入口守卫 → 滚动 → 滚动后复核');

  resetPage();
  const clicked = await click({ tabId: 902, ref: '@e2', trusted: true, rowAnchor: rowAnchor() });
  assert.equal(clicked.ok, true);
  assert.equal(clicked.trusted, true);
  assert.equal(clicked.row_guard.stable, true);
  assert.equal(clicked.row_guard_after_scroll.phase, 'post-scroll');
  assert.equal(clicked.row_guard_after_scroll.stable, true);
  assert.ok(mouseEvents().length >= 2, '行身份稳定时应正常派发鼠标事件');
  const names = pageNames();
  assert.ok(names.indexOf('scroll-to') >= 0 && names.indexOf('scroll-to') < names.indexOf('hit-test'), '先滚动再命中测试');
  assert.ok(names.lastIndexOf('row-anchor') > names.indexOf('point'), 'point 取坐标之后、派发输入前还要复核一次');
});

test('click：没有 rowAnchor 的普通点击不触发滚动/行复核（不误伤）', async () => {
  resetPage();
  const clicked = await click({ tabId: 903, ref: '@e2', trusted: true });
  assert.equal(clicked.ok, true);
  assert.equal(clicked.row_guard, undefined);
  assert.equal(clicked.row_guard_after_scroll, undefined);
  assert.equal(pageNames().includes('scroll-to'), false, '无 rowAnchor 不应有额外滚动');
  assert.equal(pageNames().includes('row-anchor'), false, '无 rowAnchor 不应读行事实');
  assert.ok(mouseEvents().length >= 2);
});

test('hover：滚动后行被回收同样拒绝，0 次鼠标派发（默认可信 hover）', async () => {
  resetPage({ recycleOnScroll: true });
  await assert.rejects(
    () => hover({ tabId: 904, ref: '@e2', rowAnchor: rowAnchor() }),
    (error) => error.code === 'E_TARGET_MISMATCH' && error.data.stage === 'post-scroll',
  );
  assert.equal(mouseEvents().length, 0);
  assert.deepEqual(pageNames(), ['row-anchor', 'scroll-to', 'row-anchor']);
});

test('fill（合成回退）：滚动后行被回收 → 不调用页面 fill', async () => {
  resetPage({ recycleOnScroll: true });
  await assert.rejects(
    () => fill({ tabId: 911, selector: '#row-12-input', value: '新值', rowAnchor: rowAnchor() }),
    (error) => error.code === 'E_TARGET_MISMATCH' && error.data.guard === 'virtual-row' && error.data.stage === 'post-scroll',
  );
  assert.equal(pageNames().includes('fill'), false, '行被回收后不得派发页面 fill');
  assert.equal(inserts().length, 0);
  assert.deepEqual(pageNames(), ['row-anchor', 'scroll-to', 'row-anchor']);

  resetPage();
  const filled = await fill({ tabId: 912, selector: '#row-12-input', value: '新值', rowAnchor: rowAnchor() });
  assert.equal(filled.ok, true);
  assert.equal(filled.row_guard_after_scroll.phase, 'post-scroll');
  const names = pageNames();
  assert.ok(names.indexOf('scroll-to') < names.indexOf('fill'), '先滚动再写值');
  assert.ok(names.lastIndexOf('row-anchor') < names.indexOf('fill'), '写值前必须完成滚动后复核');
});

test('fill 可信快路径：fill-focus 滚动后行被回收 → 不 insertText（回退也不能再写一次）', async () => {
  resetPage({ recycleOnFocus: true });
  await assert.rejects(
    () => fill({ tabId: 921, ref: '@e2', value: '新值', trusted: true, rowAnchor: rowAnchor() }),
    (error) => error.code === 'E_TARGET_MISMATCH' && error.data.stage === 'post-scroll' && error.data.guard === 'virtual-row',
  );
  assert.equal(inserts().length, 0, 'focus 后行被回收不得 insertText');
  assert.equal(pageNames().includes('fill'), false, '不得回退到合成 fill');
  const names = pageNames();
  const lastRowAnchor = names.lastIndexOf('row-anchor');
  assert.ok(names.indexOf('fill-focus') >= 0 && lastRowAnchor > names.indexOf('fill-focus'), 'fill-focus 之后必须再读一次行事实');
});

test('select（fill 可信路径）：滚动后行被回收 → 不调用页面 fill/select 改选项；稳定时才写选项', async () => {
  // select 目标在快路径返回 textLike=false（programmatic-only），随后走 select/legacy programmatic 写入。
  resetPage({ recycleOnScroll: true, selectFast: true });
  await assert.rejects(
    () => fill({ tabId: 931, ref: '@e5', value: 'CN', trusted: true, rowAnchor: rowAnchor() }),
    (error) => error.code === 'E_TARGET_MISMATCH' && error.data.stage === 'post-scroll' && error.data.guard === 'virtual-row',
  );
  assert.equal(pageNames().includes('select'), false, '行被回收后不得调用页面 select 改选项');
  assert.equal(pageNames().includes('fill'), false, '行被回收后不得调用页面 fill 改选项');
  assert.deepEqual(pageNames(), ['row-anchor', 'scroll-to', 'row-anchor']);

  resetPage({ selectFast: true });
  const filled = await fill({ tabId: 932, ref: '@e5', value: 'CN', trusted: true, rowAnchor: rowAnchor() });
  assert.equal(filled.ok, true);
  assert.equal(filled.row_guard_after_scroll.phase, 'post-scroll');
  const names = pageNames();
  assert.ok(names.indexOf('fill-focus') >= 0, 'select 走快路径探测');
  assert.ok(names.lastIndexOf('row-anchor') < names.indexOf('fill'), '页面写入选项之前必须完成行身份复核');
});

test('fill 对 select 目标：页面 fill-focus 的 E_TARGET_NOT_FILLABLE 保留原码并进入 selectProgrammaticFill', async () => {
  // 修复 errors.js 前：E_TARGET_NOT_FILLABLE 被 bridgeError 降级成 E_INTERNAL，
  // fill 的 E_TARGET_NOT_FILLABLE 分支永远进不去；现在应走真实 select 路径并成功改选项。
  resetPage({ focusError: { code: 'E_TARGET_NOT_FILLABLE', message: '目标不可填写' } });
  const result = await fill({ tabId: 941, ref: '@e5', value: 'CN', trusted: true });
  assert.equal(result.ok, true, 'select 目标应经 selectProgrammaticFill 成功：' + JSON.stringify(result));
  assert.equal(result.via, 'page-select');
  assert.equal(result.element, 'select');
  assert.equal(result.programmatic, true);
  const names = pageNames();
  assert.ok(names.indexOf('node-signature') >= 0, '应对目标做控件签名探测');
  assert.ok(names.indexOf('select') > names.indexOf('node-signature'), '探测为 select 后才调用页面 select');
  assert.equal(names.includes('fill'), false, 'select 目标不得回退到页面 fill');
});

test('selectProgrammaticFill：滚动后行被回收 → E_TARGET_MISMATCH 且不调用页面 select', async () => {
  // 入口滚动（第 1 次）稳定；selectProgrammaticFill 自己再滚一次（第 2 次）触发回收 → 改选项前拒绝。
  resetPage({
    focusError: { code: 'E_TARGET_NOT_FILLABLE', message: '目标不可填写' },
    recycleAfterScrolls: 2,
  });
  page.anchor = rowAnchor();
  await assert.rejects(
    () => fill({ tabId: 942, ref: '@e5', value: 'CN', trusted: true, rowAnchor: rowAnchor() }),
    (error) => {
      assert.equal(error.code, 'E_TARGET_MISMATCH');
      assert.equal(error.data.guard, 'virtual-row');
      assert.equal(error.data.stage, 'post-scroll');
      return true;
    },
  );
  assert.equal(pageNames().includes('select'), false, '行被回收后不得调用页面 select 改选项');
  assert.equal(pageNames().includes('fill'), false, '行被回收后不得回退到页面 fill');
  const names = pageNames();
  assert.equal(names.filter((name) => name === 'scroll-to').length, 2, '入口一次 + select 前一次');
  assert.equal(names[names.length - 1], 'row-anchor', '最后一次页面调用必须是滚动后的行复核');
});

test('独立 select（interaction.select）：带 rowAnchor 时滚动后复核、回收拒绝且不改选项；无 rowAnchor 直通', async () => {
  // 回收：入口守卫 → scroll-to → 复核拒绝，页面 select 不得执行。
  resetPage({ recycleOnScroll: true });
  await assert.rejects(
    () => select({ tabId: 951, ref: '@e5', value: 'CN', rowAnchor: rowAnchor() }),
    (error) => {
      assert.equal(error.code, 'E_TARGET_MISMATCH');
      assert.equal(error.data.guard, 'virtual-row');
      assert.equal(error.data.stage, 'post-scroll');
      return true;
    },
  );
  assert.equal(pageNames().includes('select'), false, '行被回收后不得调用页面 select');
  assert.deepEqual(pageNames(), ['row-anchor', 'scroll-to', 'row-anchor']);

  // 稳定：复核通过后才调用页面 select，回包带 row_guard / row_guard_after_scroll。
  resetPage();
  const stable = await select({ tabId: 952, ref: '@e5', value: 'CN', rowAnchor: rowAnchor() });
  assert.equal(stable.ok, true);
  assert.equal(stable.row_guard.stable, true);
  assert.equal(stable.row_guard_after_scroll.phase, 'post-scroll');
  assert.equal(stable.row_guard_after_scroll.stable, true);
  const names = pageNames();
  assert.deepEqual(names, ['row-anchor', 'scroll-to', 'row-anchor', 'select']);
  assert.ok(names.lastIndexOf('row-anchor') < names.indexOf('select'), '页面改选项前必须完成滚动后复核');

  // 无 rowAnchor：保持原样直通 page-lib，不产生额外页面调用（不改变既有 select 语义）。
  resetPage();
  const plain = await select({ tabId: 953, ref: '@e5', value: 'CN' });
  assert.equal(plain.ok, true);
  assert.equal(plain.row_guard, undefined);
  assert.equal(plain.row_guard_after_scroll, undefined);
  assert.deepEqual(pageNames(), ['select']);
});

// ---------------------------------------------------------------------------
// 4) 源码守护：二次校验真的接在“滚动之后、派发之前”
// ---------------------------------------------------------------------------

test('接线守护：click/hover/fill/select 在滚动后复核行身份，E_TARGET_MISMATCH 不得被回退吞掉', () => {
  const pointer = read('extension/src/tools/pointer-actions.js');
  const fillActions = read('extension/src/tools/fill-actions.js');

  // 入口守卫仍在（原有保证不回退）。
  assert.match(pointer, /guardRowAnchorForAction\(params\)/);
  assert.match(fillActions, /guardRowAnchor\(params\)/);
  assert.match(fillActions, /checkRowAnchor\(facts\)/);

  // 二次校验接在 click / hover / click-backend 的输入路径上。
  assert.match(pointer, /scrollAndRecheckRowAnchor\(params\.tabId, params\)/);
  assert.match(pointer, /scrollAndRecheckRowAnchor\(effective\.tabId, effective\)/);
  assert.match(pointer, /recheckActionRowAnchor\(tabId, params\)/);
  assert.match(pointer, /row_guard_after_scroll/);
  // 顺序：click 里先滚动+复核，再进入 trustedOrFallback 派发。
  const clickBody = pointer.slice(pointer.indexOf('export async function click('), pointer.indexOf('export async function clickBackend('));
  assert.ok(clickBody.indexOf('scrollAndRecheckRowAnchor') < clickBody.indexOf("trustedOrFallback('click'"), 'click 复核必须在派发之前');
  const hoverBody = pointer.slice(pointer.indexOf('export async function hover('));
  assert.ok(hoverBody.indexOf('scrollAndRecheckRowAnchor') < hoverBody.indexOf("trustedOrFallback('hover'"), 'hover 复核必须在派发之前');

  // fill：入口滚动+复核 → 快路径 focus 后再复核 → 写值；select 改选项前复核。
  assert.match(fillActions, /scrollAndRecheckRowAnchor\(params\.tabId, params\)/);
  assert.match(fillActions, /scrollAndRecheckRowAnchor\(tabId, params\)/);
  assert.match(fillActions, /recheckActionRowAnchor\(tabId, params\)/);
  assert.match(fillActions, /row_guard_after_scroll/);
  const fillBody = fillActions.slice(fillActions.indexOf('export async function fill('), fillActions.indexOf('export async function press('));
  assert.ok(fillBody.indexOf('scrollAndRecheckRowAnchor') < fillBody.indexOf('trustedFillFast(params, tx)'), 'fill 复核必须在快路径之前');
  const selectBody = fillActions.slice(fillActions.indexOf('async function selectProgrammaticFill('), fillActions.indexOf('async function dateProgrammaticFill('));
  assert.ok(selectBody.indexOf('scrollAndRecheckRowAnchor') < selectBody.indexOf("execPage(tabId, 'select'"), 'select 复核必须在改选项之前');
  assert.match(fillActions, /'E_TARGET_MISMATCH'/, 'fill 回退链必须原样抛出 E_TARGET_MISMATCH');
  assert.equal((fillActions.match(/'E_TARGET_MISMATCH'/g) || []).length >= 2, true, 'fast 与 trusted 两处回退都要保留 E_TARGET_MISMATCH');

  // 独立 select（interaction.js）：带 rowAnchor 时同口径；无 rowAnchor 直通 page-lib。
  const interaction = read('extension/src/tools/interaction.js');
  assert.match(interaction, /guardActionRowAnchor\(tabId, params\)/);
  assert.match(interaction, /scrollAndRecheckRowAnchor\(tabId, params\)/);
  const selectCommand = interaction.slice(interaction.indexOf('export async function select('));
  assert.match(selectCommand, /if \(!rowAnchor \|\| typeof rowAnchor !== 'object'\) return rawSelect\(params\)/, '无 rowAnchor 必须原样直通');
  assert.ok(selectCommand.indexOf('guardActionRowAnchor') < selectCommand.indexOf('scrollAndRecheckRowAnchor'), 'select 入口守卫在滚动复核之前');
  assert.ok(selectCommand.indexOf('scrollAndRecheckRowAnchor') < selectCommand.lastIndexOf('rawSelect(params)'), 'select 滚动复核必须在最终 page-lib select 之前');
});
