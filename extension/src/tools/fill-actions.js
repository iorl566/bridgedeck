// src/tools/fill-actions.js —— fill/press 事务与读回。
//
// 事务层次（W2 动作事务）：
// beginJournaledTransaction（派发前预写 journal）→ 行锚点守卫 → 快路径/程序化路径 → commit；
// 失败按证据落 abort（页面没被改）或 UNKNOWN（结果未知且禁止自动重放）。
import { bridgeError } from '../errors.js';
import { execPage, waitForPaint } from '../inject.js';
import { acquire, isTabArmed, release, send as cdpSend } from '../debugger.js';
import { withForegroundTab } from '../background-execution.js';
import { withOverlaysHidden } from '../overlay-suppress.js';
import { acquireInputLease, releaseInputLease } from '../input-lease.js';
import { focusRequested } from '../lib/focus-policy.js';
import { committedEffect } from '../lib/transaction-ledger.js';
import { beginJournaledTransaction } from '../lib/action-journal.js';
import { checkRowAnchor, hasLegacyRowFacts } from '../lib/virtual-row-guard.js';
import { pageAction } from './page-action.js';
import { requireTabId } from './shared.js';
import { inputFocusCache, recentFillFocus } from './state.js';
import { classifyFillControl, fillPlanFields, fillVerifyFields, fillVerifyTargets, planFillSteps } from './fill-verify.js';
import { beginInput, resolvePressKey, trustedKey } from './keyboard.js';
import {
  guardActionRowAnchor,
  inputEventStamp,
  recheckActionRowAnchor,
  scrollAndRecheckRowAnchor,
  trustedClickPoint,
} from './pointer-primitives.js';
import { retryTarget, ensureInputFocus } from './action-common.js';
import { armCooperationExpectation } from '../cooperation.js';

const rawFill = pageAction('fill');
const rawPress = pageAction('press');

function fillObserved(plan, parts = {}) {
  const observed = {};
  for (const step of plan && Array.isArray(plan.steps) ? plan.steps : []) {
    if (parts[step] !== undefined) observed[step] = parts[step];
  }
  return observed;
}

/** 目标所在 frame：dispatch 已把帧 alias 还原成 {frameId, ref}；主 frame 缺省 0。 */
function frameOf(params) {
  return params && Number.isInteger(params.frameId) ? params.frameId : 0;
}

/** fill/press 的目标：ref/selector（fill）/text（press 的页面内文本目标）；都不给则 null。 */
function actionTargetOf(params, { withText = false } = {}) {
  if (!params) return null;
  if (params.ref) return { ref: params.ref };
  if (params.selector) return { selector: params.selector };
  if (withText && params.text) return { text: params.text };
  return null;
}

/**
 * 读取 fill-focus 的准备事实（页面库返回 {ok:true, result} 被 execPage 解包后即 prep）。
 * 保留旧的 `raw.value` 兼容形态。
 */
async function readFillFocus(tabId, args, frameId) {
  const raw = await execPage(tabId, 'fill-focus', args, frameId);
  return raw && raw.value && typeof raw.value === 'object' ? raw.value : raw;
}

/**
 * 后台标签页里 focus() 已落到目标，但渲染器还没真正拿到焦点（iframe body 编辑宿主最典型）：
 * 用一次空按键把焦点送达（对齐 0.7 flushBackgroundFocus）；失败时由调用方回退 trusted 路径。
 */
async function flushBackgroundFocus(tabId) {
  try {
    await cdpSend(tabId, 'Input.dispatchKeyEvent', { type: 'rawKeyDown', commands: [] });
    await cdpSend(tabId, 'Input.dispatchKeyEvent', { type: 'keyUp' }).catch(() => {});
  } catch { /* 忽略：由后续 hasFocus 复核决定是否回退 */ }
}

/**
 * 按规划执行清空/选区/写入/读回（0.7 语义）：
 * - editor-select：只整段选中（不删节点），随后 insertText 覆盖；
 * - editor-delete：选区 + execCommand('delete')，让富文本编辑器收到 deleteContentBackward；
 * - native-clear：原生 value setter 清空 + input；
 * - value 为空时只清空、不 insertText；空编辑器不清空。
 */
async function writeFillValue(tabId, params, target, frameId, tx, prep, focusVia) {
  const value = String(params.value === undefined ? '' : params.value);
  // 0.7：--no-clear 追加的期望值是“写入前文本 + 新值”；敏感字段不回传 before，退回仅新值。
  const appendBase = params.noClear === true && prep && prep.hadValue === true && typeof prep.before === 'string' ? prep.before : '';
  const expected = appendBase + value;
  const isContentEditable = prep && prep.textLike === true && prep.tag !== 'input' && prep.tag !== 'textarea';
  const plan = planFillSteps({
    textLike: prep.textLike,
    tag: prep.tag,
    inputType: prep.inputType || prep.type,
    isContentEditable,
    hadValue: prep.hadValue,
    noClear: params.noClear === true,
    value,
  });
  let clock = null;
  let inserted = false;
  if (plan.needs_clear) {
    if (plan.clear_via === 'editor-select') {
      // 仅选区，不改动页面；选区没覆盖全部内容时立即停止（effect 仍为 none，可安全回退/重试）。
      const selection = await execPage(tabId, 'fill-select-contents', target, frameId);
      if (!selection || selection.selected !== true || selection.coversContents !== true) {
        throw bridgeError('E_NOT_ACTIONABLE', '富文本编辑器未选中全部内容，已停止输入（避免把新值追加到旧内容后）', {
          phase: 'fill-clear',
          reason: 'selection-not-covered',
          dispatched: false,
        });
      }
    } else if (plan.clear_via === 'editor-delete' || plan.clear_via === 'native-clear') {
      if (tx) tx.markDispatched({ phase: 'fill-clear', via: plan.clear_via });
      const command = plan.clear_via === 'editor-delete' ? 'fill-clear-editor' : 'fill-clear-native';
      const cleared = await execPage(tabId, command, target, frameId);
      if (plan.clear_via === 'editor-delete' && cleared && cleared.empty === false && cleared.afterLength > 0) {
        throw bridgeError('E_NOT_ACTIONABLE', '富文本编辑器清空后仍有内容，已停止输入', {
          phase: 'fill-clear',
          reason: 'editor-not-empty-after-clear',
          dispatched: true,
        });
      }
    } else if (plan.clear_via === 'keyboard') {
      // 旧版路径（仅当未走 value-aware 规划时才可能出现）：保留 Ctrl+A 行为。
      if (tx) tx.markDispatched({ phase: 'fill-clear', via: 'keyboard' });
      await trustedKey(tabId, 'Control+a');
    }
  }
  if (plan.insert_text_calls > 0 && value !== '') {
    const endInput = beginInput(tabId, 'fill');
    try {
      await acquire(tabId, 'input');
      try {
        clock = inputEventStamp(tabId, 'fill-insert');
        // 预写已落盘，且从这里开始输入已发往页面：之后任何失败都必须按 UNKNOWN 收口。
        if (tx) tx.markDispatched({ phase: 'fill-insert', plan: plan.steps });
        await cdpSend(tabId, 'Input.insertText', { text: value });
        inserted = true;
      } finally {
        await release(tabId, 'input').catch(() => {});
      }
    } finally {
      endInput();
    }
  }
  const verified = await execPage(tabId, 'fill-verify', { ...target, expected }, frameId).catch(() => null);
  const observed = fillObserved(plan, {
    focus: {
      focused: prep.focused === true,
      occluded: prep.occluded === true,
      hasFocus: prep.hasFocus !== false,
      ...(focusVia ? { via: focusVia } : {}),
      // 空富文本才用 caretAccepted 判定（非空替换由 fill-select-contents 的选区覆盖校验负责）。
      ...(isContentEditable && prep.hadValue !== true ? { caretAccepted: prep.caretAccepted !== false } : {}),
    },
    ...(plan.needs_clear ? { clear: { via: plan.clear_via, ok: true } } : {}),
    ...(inserted ? { insert: { matches: verified ? verified.matches === true : null, value_length: value.length } } : {}),
  });
  return { plan, observed, verified, clock, value, inserted };
}

/**
 * 行锚点守卫：params.rowAnchor（observe payload 的 node.anchor）存在时：
 * 1) 带 legacy 分类字段（previous 系列/detached/…）的先做纯函数判定；
 * 2) 再读“动作前当前行事实”并逐字段比对，不稳定抛 E_TARGET_MISMATCH（data.guard='virtual-row'）。
 */
async function guardRowAnchor(params) {
  const facts = params && (params.rowAnchor || params.row_anchor);
  if (!facts || typeof facts !== 'object') return null;
  const tabId = requireTabId(params);
  if (hasLegacyRowFacts(facts)) {
    const result = checkRowAnchor(facts);
    if (result.ok !== true) {
      throw bridgeError('E_TARGET_MISMATCH', result.message, {
        guard: 'virtual-row',
        stable: false,
        reason: result.classification.reason,
        rowIndex: result.classification.rowIndex,
        kind: result.classification.kind,
        checks: result.classification.checks,
        evidence: result.evidence,
        dispatched: false,
        replay: false,
      });
    }
  }
  return guardActionRowAnchor(tabId, params);
}

/** 读控件 tag（select/date/checkbox… 的路径分派用）：node-signature 只读，不改页面。 */
async function probeFillControl(params) {
  const tabId = requireTabId(params);
  const target = fillVerifyTargets(params);
  if (!target.ref && !target.selector) return null;
  const signature = await execPage(tabId, 'node-signature', target, frameOf(params)).catch(() => null);
  if (!signature || signature.present !== true) return null;
  return {
    tag: String(signature.tag || '').toLowerCase(),
    disabled: signature.disabled === true,
  };
}

/** select 真实路径：页面库 select 命令先匹配 option（value→文本→label），再 input/change。 */
async function selectProgrammaticFill(params, tx) {
  const tabId = requireTabId(params);
  const target = fillVerifyTargets(params);
  const value = String(params.value === undefined ? '' : params.value);
  const plan = planFillSteps({ textLike: false, tag: 'select' });
  // F23（0.7.1）：页面侧 select 自己会 scrollIntoView；先滚到可视并复核行身份，
  // 槽位已换成另一条记录就拒绝，绝不让选项落到新行。
  const rowRecheck = await scrollAndRecheckRowAnchor(tabId, params);
  const selection = await execPage(tabId, 'select', { ...target, value }, frameOf(params));
  if (tx) tx.markDispatched({ phase: 'select-commit' });
  const verified = await execPage(tabId, 'fill-verify', { ...target, expected: value }, frameOf(params)).catch(() => null);
  const observed = fillObserved(plan, {
    focus: { ok: true, via: 'element-focus' },
    'match-option': {
      value: selection && selection.value != null ? String(selection.value) : null,
      label: selection && selection.label ? String(selection.label) : null,
      matched_by: selection && selection.value === value ? 'value' : 'label',
    },
    commit: { matches: verified ? verified.matches === true : null, selected: selection && selection.selected ? selection.selected.length : null },
  });
  return {
    ok: true,
    trusted: false,
    programmatic: true,
    via: 'page-select',
    element: 'select',
    selection: selection || null,
    ...(rowRecheck ? { row_guard_after_scroll: rowRecheck } : {}),
    ...fillPlanFields({ ...plan, observed }),
    ...fillVerifyFields(verified),
  };
}

/** date/time 真实路径：浏览器要求完整 value，页面库用原生 setter + 合法性校验。 */
async function dateProgrammaticFill(params, inputType, tx) {
  const tabId = requireTabId(params);
  const target = fillVerifyTargets(params);
  const value = String(params.value === undefined ? '' : params.value);
  const plan = planFillSteps({ textLike: false, tag: 'input', inputType });
  const result = await rawFill(params);
  if (tx) tx.markDispatched({ phase: 'date-commit', inputType });
  const verified = await execPage(tabId, 'fill-verify', { ...target, expected: value }, frameOf(params)).catch(() => null);
  const observed = fillObserved(plan, {
    focus: { ok: true, via: 'element-focus' },
    'set-value': { input_type: String(inputType || ''), value_length: value.length, actual: verified && verified.value != null ? String(verified.value).slice(0, 40) : null },
    commit: { matches: verified ? verified.matches === true : null, formatted: verified ? verified.formatted === true : null },
  });
  return {
    ...result,
    trusted: false,
    programmatic: true,
    via: 'native-value-setter',
    element: 'input',
    input_type: String(inputType || ''),
    ...fillPlanFields({ ...plan, observed }),
    ...fillVerifyFields(verified),
  };
}

/** 其余 programmatic 控件保持既有行为：页面库一次性写值 + 读回。 */
async function legacyProgrammaticFill(params, fast, tx) {
  const result = await rawFill(params);
  const verified = await execPage(Number(params.tabId), 'fill-verify', {
    ...fillVerifyTargets(params),
    expected: String(params.value === undefined ? '' : params.value),
  }, frameOf(params)).catch(() => null);
  const plan = planFillSteps({ textLike: false, inputType: fast && fast.inputType });
  const observed = fillObserved(plan, {
    focus: { ok: true, via: 'element-focus' },
    'set-value': { actual: verified && verified.value != null ? String(verified.value).length : null },
    commit: { matches: verified ? verified.matches === true : null },
  });
  return {
    ...result,
    ...fillPlanFields({ ...plan, observed }),
    ...fillVerifyFields(verified),
    trusted: false,
    fallback: 'programmatic',
    reason: fast && fast.reason ? fast.reason : 'programmatic-only',
  };
}

async function trustedFillFast(params, tx) {
  const tabId = requireTabId(params);
  const target = actionTargetOf(params);
  if (!target) return null;
  const frameId = frameOf(params);
  const now = Date.now();
  const cachedFocus = inputFocusCache.get(tabId);
  if (!cachedFocus || now - cachedFocus > 1000) {
    const focused = await ensureInputFocus(tabId, params);
    if (!focused) return null;
    inputFocusCache.set(tabId, now);
  }
  // 0.7.1 F16：fill-focus/insertText 前用 isolated world 的 rAF 证明渲染器已就绪（页面暂停自己的回调不影响）。
  await waitForPaint(tabId).catch(() => {});
  const focusArgs = { ...target, noClear: params.noClear === true };
  let prep = await readFillFocus(tabId, focusArgs, frameId);
  if (prep && prep.textLike === false) return { __programmatic: true, reason: prep.reason || 'programmatic-only', inputType: prep.inputType || '' };
  if (!prep || prep.textLike !== true) return null;
 // 0.7 对齐（iframe body 编辑宿主）：文档没有焦点时 activeElement 仍会报告 body。
 // fill-focus 已显式 focus()；若 hasFocus 仍为 false，先冲刷一次后台焦点再复核，仍不行就回退 trusted 路径。
  if (prep.focused !== false && prep.hasFocus === false) {
    await flushBackgroundFocus(tabId);
    prep = await readFillFocus(tabId, focusArgs, frameId);
    if (!prep || prep.textLike !== true) return null;
  }
 // 焦点没有真正落到目标上（常见于 closed shadow / 页面抢焦点）：不要 insertText 到错误元素，回退 trusted 点选路径。
  if (prep.focused === false) return null;
  if (prep.hasFocus === false) return null;
  if (prep.occluded === true && params.force !== true) {
    throw bridgeError('E_NOT_ACTIONABLE', '目标被遮挡（occluded），可用 --force 强制填写');
  }
  const isContentEditable = prep.tag !== 'input' && prep.tag !== 'textarea';
 // 空富文本编辑器：caret 没落到编辑器（含 ProseMirror 占位段落）内时不要 insertText，回退 trusted 路径。
 // 非空替换由 fill-select-contents 校验收选区覆盖全部内容，不依赖空态 caret。
  if (isContentEditable && prep.hadValue !== true && prep.caretAccepted === false) return null;

  // F23（0.7.1）：fill-focus 的 focus()/select() 可能再次滚动；写入（insertText/赋值）前复核行身份。
  const rowRecheck = await recheckActionRowAnchor(tabId, params);
  const lease = acquireInputLease(tabId, 'trusted:fill');
  try {
    const result = await writeFillValue(tabId, params, target, frameId, tx, prep, 'element-focus');
    return {
      ok: true,
      trusted: true,
      fast: true,
      ...(rowRecheck ? { row_guard_after_scroll: rowRecheck } : {}),
      ...committedEffect(),
      ...fillPlanFields({ ...result.plan, observed: result.observed }),
      ...(result.clock ? { input_clock: { epoch: result.clock.epoch, seq: result.clock.seq, timestamp: result.clock.timestamp } } : {}),
      ...fillVerifyFields(result.verified),
    };
  } finally {
    releaseInputLease(tabId, lease.token);
  }
}

async function trustedFill(params, fallback, tx) {
  const tabId = requireTabId(params);
  const frameId = frameOf(params);
  const target = actionTargetOf(params);
  if (!target) return fallback(params);
  const now = Date.now();
  const cachedFocus = inputFocusCache.get(tabId);
  if (!cachedFocus || now - cachedFocus > 1000) {
    const focused = await ensureInputFocus(tabId, params);
    if (focused) inputFocusCache.set(tabId, now);
  }
 // 给了目标就必须解析成功：非法 selector / 缺失目标 / 失效 ref 直接抛出（0.7：目标错误不能吞掉后把输入发给当前焦点）。
  const point = await execPage(tabId, 'point', target, frameId);
  if (!point || !Number.isFinite(point.x) || !Number.isFinite(point.y)) return fallback(params);
  // F23（0.7.1）：point 会把目标滚进视口；点击/写入前先复核一次行身份（失败不回退）。
  const pointRecheck = await recheckActionRowAnchor(tabId, params);
  const lease = acquireInputLease(tabId, 'trusted:fill');
  let pointerMoves = null;
  let prep = null;
  try {
    await acquire(tabId, 'input');
    try {
 // 三个 CDP 设置互不依赖；后台路径只开焦点仿真 + active 生命周期，不 bringToFront。
      const setup = [];
      const tab = await chrome.tabs.get(tabId).catch(() => null);
      if (!tab || tab.active === false) {
        setup.push(cdpSend(tabId, 'Page.setWebLifecycleState', { state: 'active' }).catch(() => {}));
      }
      setup.push(cdpSend(tabId, 'Emulation.setFocusEmulationEnabled', { enabled: true }).catch(() => {}));
      await Promise.all(setup);
      // 0.7.1 F16：点击/输入前用 isolated world 的 rAF 证明渲染器已就绪（页面暂停自己的回调不影响）。
      await waitForPaint(tabId).catch(() => {});
 // iframe 目标的 point 是 frame-local 坐标，不能直接当顶层坐标点击：由下面的 fill-focus 在 frame 内聚焦。
      if (frameId === 0) {
        const clickResult = await trustedClickPoint(tabId, point, { human: params.human === true });
        pointerMoves = clickResult && clickResult.moves ? clickResult.moves : null;
      }
 // 点击/聚焦后重新读目标事实（控件类型 / hadValue / 焦点），再按 value-aware 规划执行写入。
      const focusArgs = { ...target, noClear: params.noClear === true };
      prep = await readFillFocus(tabId, focusArgs, frameId);
      if (prep && prep.textLike === true && prep.hasFocus === false) {
        await flushBackgroundFocus(tabId);
        prep = await readFillFocus(tabId, focusArgs, frameId);
      }
    } finally {
      if (!isTabArmed(tabId)) void cdpSend(tabId, 'Emulation.setFocusEmulationEnabled', { enabled: false }).catch(() => {});
      await release(tabId, 'input').catch(() => {});
    }
  } finally {
    releaseInputLease(tabId, lease.token);
  }
  if (!prep || prep.textLike !== true) return fallback(params);
  // F23（0.7.1）：点击/聚焦之后、写入之前再复核一次行身份（滚动可能让槽位换成另一条记录）。
  const rowRecheck = await recheckActionRowAnchor(tabId, params);
  const result = await writeFillValue(tabId, params, target, frameId, tx, prep, frameId === 0 ? 'trusted-click' : 'frame-focus');
  const basePlan = result.plan;
  const plan = {
    ...basePlan,
    strategy: 'trusted',
    path: 'trusted-click-insert',
    step_evidence: basePlan.steps.map((step) => ({
      step,
      via: step === 'focus'
        ? (frameId === 0 ? 'trusted-click' : 'page-lib:focus')
        : step === 'clear'
          ? (basePlan.clear_via === 'page-select' ? 'page-select' : (basePlan.clear_via === 'keyboard' ? 'keyboard:Control+a' : 'page-lib:' + basePlan.clear_via))
          : step === 'insert' ? 'cdp-insertText' : step,
    })),
  };
  plan.observed = result.observed;
  return {
    ok: true,
    trusted: true,
    ...(rowRecheck || pointRecheck ? { row_guard_after_scroll: rowRecheck || pointRecheck } : {}),
    ...committedEffect(),
    ...fillPlanFields(plan),
    ...(pointerMoves ? { pointer_moves: pointerMoves } : {}),
    ...fillVerifyFields(result.verified),
  };
}

async function trustedPress(params, fallback, tx) {
  const tabId = requireTabId(params);
  const frameId = frameOf(params);
  const key = String(params.key == null ? '' : params.key);
 // 0.7 对齐：先校验按键（未知 key 在触碰页面/目标之前就报 E_BAD_ARG），再解析目标。
  const descriptor = resolvePressKey(key, params.modifiers);
  const target = actionTargetOf(params, { withText: true });
  if (target) {
 // 0.7 对齐：press 只聚焦目标（不再先派发 mouse click，避免 --ref @button 触发 click 副作用）；
 // 目标解析失败（E_BAD_ARG / E_NOT_FOUND / E_STALE_REF）直接抛出，绝不把按键发给当前焦点。
    await execPage(tabId, 'focus', target, frameId);
  }
  await ensureInputFocus(tabId, params);
  const lease = acquireInputLease(tabId, 'trusted:press');
  try {
    await acquire(tabId, 'input');
    try {
      await cdpSend(tabId, 'Page.setWebLifecycleState', { state: 'active' }).catch(() => {});
      await cdpSend(tabId, 'Emulation.setFocusEmulationEnabled', { enabled: true }).catch(() => {});
      // 0.7.1 F16：按键前用 isolated world 的 rAF 证明渲染器已就绪（页面暂停自己的回调不影响）。
      await waitForPaint(tabId).catch(() => {});
      await armCooperationExpectation(tabId, { kinds: ['pointer', 'key', 'focus', 'scroll'], key }).catch(() => {});
      if (tx) tx.markDispatched({ phase: 'press-key', key });
      const pressed = await trustedKey(tabId, key, params.holdMs, { modifiers: params.modifiers });
      return {
        ok: true,
        trusted: true,
        ...committedEffect(),
        key: pressed && pressed.key !== undefined ? pressed.key : descriptor.key,
        code: pressed && pressed.code !== undefined ? pressed.code : descriptor.code,
        modifiers: pressed && Array.isArray(pressed.modifiers) ? pressed.modifiers : descriptor.modifierNames.slice(),
      };
    } finally {
      if (!isTabArmed(tabId)) void cdpSend(tabId, 'Emulation.setFocusEmulationEnabled', { enabled: false }).catch(() => {});
      await release(tabId, 'input').catch(() => {});
    }
  } finally {
    releaseInputLease(tabId, lease.token);
  }
}

export async function fill(params = {}) {
 // 行锚点守卫必须在任何页面交互之前：读当前 anchor 失败（fail-closed）就直接拒绝派发。
  const rowGuard = await guardRowAnchor(params);
  const { tx, degraded, recovered } = await beginJournaledTransaction({ method: 'fill', params, phase: 'pointer' });
  try {
    let rowRecheck = null;
    const result = await retryTarget(params, async () => {
      // F23（0.7.1）：fill 的路径（快路径 focus、trusted 点击、select/date）都会滚动目标；
      // 先滚到可视并复核行身份，槽位已被回收成另一条记录就直接拒绝，绝不写入新行。
      rowRecheck = await scrollAndRecheckRowAnchor(params.tabId, params);
      if (!params || params.trusted !== true) {
        const result = await rawFill(params);
        if (params && params.ref) recentFillFocus.set(Number(params.tabId), { ref: params.ref, at: Date.now() });
 // 合成路径也回填校验结果：agent 不能只看 "ok" 就以为值真的写进去了。
        if (params && Number.isInteger(params.tabId)) {
          const verified = await execPage(params.tabId, 'fill-verify', {
            ...fillVerifyTargets(params),
            expected: String(params.value === undefined ? '' : params.value),
          }, frameOf(params)).catch(() => null);
          return { ...result, ...fillVerifyFields(verified) };
        }
        return result;
      }
      const run = async () => {
        const fast = await trustedFillFast(params, tx).catch(async (error) => {
 // 语义错误必须让调用方看到；输入时钟异常也不能改走其它派发路径。
          if (error && error.code === 'E_TARGET_NOT_FILLABLE') {
 // select 在快路径里不可填空：改走真实 select 路径（选项匹配 + input/change）。
            const detected = await probeFillControl(params).catch(() => null);
            if (detected && detected.tag === 'select') return selectProgrammaticFill(params, tx);
            throw error;
          }
 // 0.7 对齐：目标解析/选区类错误必须原样暴露给调用方，不能被回退吞掉（尤其 iframe 目标不能错帧重试）。
 // F23（0.7.1）：行身份复核失败（E_TARGET_MISMATCH）同样必须原样抛出，不能回退到 trusted/fill 再写一次。
          if (error && ['E_INPUT_BUSY', 'E_NOT_ACTIONABLE', 'E_BAD_ARG', 'E_NOT_FOUND', 'E_STALE_REF', 'E_TARGET_MISMATCH', 'E_OPTION_NOT_FOUND', 'E_OPTION_AMBIGUOUS'].includes(error.code)) throw error;
          if (error && error.data && error.data.cause === 'clock_regression') throw error;
 // 已经 insertText 过：结果未知，禁止回退成第二次输入（会重复写入）。
          if (tx && tx.effectState === 'unknown') throw error;
          return null;
        });
        if (fast) {
          if (fast.__programmatic === true) {
            const control = classifyFillControl({ tag: 'input', inputType: fast.inputType, textLike: false });
            if (control.kind === 'date-control') return dateProgrammaticFill(params, fast.inputType, tx);
            if (control.kind === 'file-control' || control.kind === 'check-control') {
              throw bridgeError('E_TARGET_NOT_FILLABLE', '目标控件不支持 fill（' + control.kind + '）：请改用 click / upload');
            }
            return legacyProgrammaticFill(params, fast, tx);
          }
          if (params.ref) recentFillFocus.set(Number(params.tabId), { ref: params.ref, at: Date.now() });
          return fast;
        }
        const result = await trustedFill(params, rawFill, tx).catch((error) => {
 // 目标解析/语义错误不再退回合成 fill：保持 frame 语义并把真实错误交给调用方。
 // F23（0.7.1）：行身份复核失败（E_TARGET_MISMATCH）不得回退合成 fill，否则会写到被回收后的新行。
          if (error && ['E_INPUT_BUSY', 'E_BAD_ARG', 'E_NOT_FOUND', 'E_STALE_REF', 'E_NOT_ACTIONABLE', 'E_TARGET_MISMATCH'].includes(error.code)) throw error;
          if (error && error.data && error.data.cause === 'clock_regression') throw error;
          if (tx && tx.effectState === 'unknown') throw error;
          return rawFill(params);
        });
        if (params.ref) recentFillFocus.set(Number(params.tabId), { ref: params.ref, at: Date.now() });
        return result;
      };
      return Number.isInteger(params.tabId) ? withForegroundTab(params.tabId, () => withOverlaysHidden(params.tabId, run), { focus: focusRequested(params) }) : run();
    });
    await tx.commit({ details: { matches: result && result.matches === true, trusted: result && result.trusted === true } });
    const afterScroll = (result && result.row_guard_after_scroll) || rowRecheck;
    return {
      ...result,
      ...(afterScroll ? { row_guard_after_scroll: afterScroll } : {}),
      ...tx.fields(),
      ...(degraded ? { journal_degraded: true } : {}),
      ...(recovered.length ? { journal_recovered: recovered } : {}),
      ...(rowGuard ? { row_guard: rowGuard } : {}),
    };
  } catch (error) {
    await tx.fail(error);
    throw error;
  }
}

export async function press(params = {}) {
  const { tx, degraded, recovered } = await beginJournaledTransaction({ method: 'press', params, phase: 'key' });
  try {
    const result = await retryTarget(params, () => {
      if (!params || params.trusted !== true) return rawPress(params);
      const run = () => trustedPress(params, rawPress, tx).catch((error) => {
 // 0.7 对齐：按键/目标解析错误直接暴露（非法 selector → E_BAD_ARG、缺失目标 → E_NOT_FOUND、失效 ref → E_STALE_REF），
 // 不再回退成“把按键发给当前焦点”的合成路径；只有可信输入通道本身失败才回退。
        if (error && ['E_INPUT_BUSY', 'E_BAD_ARG', 'E_NOT_FOUND', 'E_STALE_REF', 'E_NOT_ACTIONABLE'].includes(error.code)) throw error;
        if (tx && tx.effectState === 'unknown') throw error;
        return rawPress(params);
      });
      return Number.isInteger(params.tabId) ? withForegroundTab(params.tabId, () => withOverlaysHidden(params.tabId, run), { focus: focusRequested(params) }) : run();
    });
    await tx.commit({ details: { trusted: result && result.trusted === true } });
    return { ...result, ...tx.fields(), ...(degraded ? { journal_degraded: true } : {}), ...(recovered.length ? { journal_recovered: recovered } : {}) };
  } catch (error) {
    await tx.fail(error);
    throw error;
  }
}
