// src/ops.js —— 操作录制：把用户在页面上的点击/输入/导航记成 JSON，供 Agent 参考
import { execPage } from './inject.js';
import { log } from './log.js';
import { ensureRecordContentScript, releaseRecordContentScript } from './content-inject.js';
import { showRecordOverlay, hideRecordOverlay } from './record-overlay.js';
import { clearCooperationPassthroughs } from './cooperation.js';
import { withOverlaysHidden } from './overlay-suppress.js';
import { suppressionScope, SUPPRESSION_KINDS } from './lib/suppression-scope.js';

const RECORDINGS_KEY = 'bb.ops.recordings';
const MAX_EVENTS = 500;
const MAX_RECORDINGS = 20;
const MAX_SHOTS = 30;
const SHOT_MAX_WIDTH = 320;
// A8 record.await：轮询间隔 100–200ms（足够及时，又不会把事件循环打满）。
const AWAIT_POLL_MS = 150;
// 与兼容目标 tool.record_await 的 timeout_ms 缺省口径一致：30s；上限 5 分钟避免长挂。
const AWAIT_DEFAULT_TIMEOUT_MS = 30000;
const AWAIT_MAX_TIMEOUT_MS = 300000;
// 录制结束后确认落盘的宽限：正常 storage.set 很快；持久化失败时不要白白耗完整个等待预算。
const AWAIT_PERSIST_GRACE_MS = 2000;
const active = new Map(); // tabId -> { id, tabId, url, title, startedAt, events }

/** 新录制 id：start 时生成并贯穿到 stop 落盘，record.await 才能按 id 精确等待。 */
function newRecordingId() {
  return crypto.randomUUID ? crypto.randomUUID() : String(Date.now()) + '-' + Math.random().toString(16).slice(2);
}

/** 可选的按步骤截图：仅当录制页是当前窗口的活动标签页时截一张缩略图。 */
async function captureStepShot(session, event) {
  if (!session.screenshots || session.shotCount >= MAX_SHOTS) return;
 // 【接线】录制步骤截图也走 capture 抑制：截之前 acquire、finally release，
 // 失败/超时同样释放（suppression-scope 的看门狗兜底），避免录制浮层被截进图里。
  await suppressionScope.run(session.tabId, { kind: SUPPRESSION_KINDS.RECORD_SHOT, method: 'record.step-shot', owner: 'ops' }, () =>
    withOverlaysHidden(session.tabId, () => captureStepShotInner(session, event)),
  );
}

async function captureStepShotInner(session, event) {
  try {
    const tabs = await chrome.tabs.query({ active: true, windowId: session.windowId });
    if (!tabs.length || tabs[0].id !== session.tabId) return;
    const dataUrl = await chrome.tabs.captureVisibleTab(session.windowId, { format: 'jpeg', quality: 45 });
 // 截图是异步的：期间用户可能切走标签页，切走则丢弃，避免把别的页面录进 trace。
    const after = await chrome.tabs.query({ active: true, windowId: session.windowId });
    if (!after.length || after[0].id !== session.tabId) return;
    const base64 = String(dataUrl || '').split(',')[1] || '';
    if (!base64) return;
    const binary = atob(base64);
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/jpeg' }));
    const scale = Math.min(1, SHOT_MAX_WIDTH / Math.max(1, bitmap.width));
    const canvas = new OffscreenCanvas(
      Math.max(1, Math.round(bitmap.width * scale)),
      Math.max(1, Math.round(bitmap.height * scale)),
    );
    const context = canvas.getContext('2d');
    context.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
    if (typeof bitmap.close === 'function') bitmap.close();
    const blob = await canvas.convertToBlob({ type: 'image/jpeg', quality: 0.4 });
    const output = new Uint8Array(await blob.arrayBuffer());
    let text = '';
    for (let i = 0; i < output.length; i += 8192) text += String.fromCharCode(...output.subarray(i, i + 8192));
    event.screenshot = 'data:image/jpeg;base64,' + btoa(text);
    session.shotCount += 1;
  } catch {
 // 截图失败不影响录制本身
  }
}

/** 注入函数：在页面里挂记录器（必须自包含）。 */
function recorderFunc() {
  if (window.__bb_ops && window.__bb_ops.active) return { active: true, existing: true };
  if (window.__bb_record_capture && window.__bb_record_capture.active) return { active: true, existing: 'content' };
  const state = { active: true, seq: 0 };
  // F21：延迟提交（autocomplete 选值）在任何后续事件之前落库，保持步骤顺序。
  let beforeRecord = null;
  const pending = [];
  let sending = false;
  const flushTimer = globalThis['set' + 'Interval'](() => flush(), 500);
  const flush = () => {
    if (sending || !pending.length) return;
    sending = true;
    const item = pending[0];
    let settled = false;
    const done = (ok) => {
      if (settled) return;
      settled = true;
      sending = false;
      if (ok) pending.shift();
      else if (pending.length > 1) pending.splice(0, 1); // 队头坏消息不阻塞后续
      if (pending.length) globalThis['set' + 'Timeout'](() => flush(), 300);
    };
    try {
      const reply = chrome.runtime.sendMessage(item, () => {
        if (chrome.runtime.lastError) done(false);
        else done(true);
      });
      if (reply && typeof reply.then === 'function') reply.then(() => done(true), () => done(false));
    } catch (error) {
      done(false);
    }
  };
  const send = (payload) => {
    // 信封 type 必须是 bb.ops.event，不能被 input 事件的 type 覆盖；输入类型改放 inputType。
    pending.push(Object.assign({}, payload, { type: 'bb.ops.event' }));
    if (pending.length > 200) pending.shift();
    flush();
  };
  const selectorOf = (el) => {
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return '#' + el.id;
    const parts = [];
    let node = el;
    let depth = 0;
    while (node && node.nodeType === 1 && depth < 5) {
      let part = node.tagName.toLowerCase();
      if (node.getAttribute && node.getAttribute('name')) part += '[name="' + node.getAttribute('name') + '"]';
      else if (node.getAttribute && node.getAttribute('aria-label')) part += '[aria-label="' + node.getAttribute('aria-label') + '"]';
      else {
        const parent = node.parentElement;
        if (parent) {
          const siblings = Array.from(parent.children).filter((child) => child.tagName === node.tagName);
          if (siblings.length > 1) part += ':nth-of-type(' + (siblings.indexOf(node) + 1) + ')';
        }
      }
      parts.unshift(part);
      if (node.id) break;
      node = node.parentElement;
      depth += 1;
    }
    return parts.join(' > ');
  };
  // <display-text>
  // F14（0.7.1 Fixed #14）：图标字体字形（PUA）是展示噪声；录制步骤的名字/文本不带图标字形，
  // 图标-only 控件因此回落到 title/alt（见 nameOf）。表单 value 仍按原数据取。
  const PUA_GLYPH_RE = /[\uE000-\uF8FF]|[\u{F0000}-\u{10FFFF}]/gu;
  const cleanDisplayText = (value) => String(value == null ? '' : value).replace(PUA_GLYPH_RE, ' ').replace(/\s+/g, ' ').trim();
  // </display-text>
  const textOf = (el) => cleanDisplayText((el && (el.innerText || el.value || el.getAttribute('aria-label') || '')) || '').slice(0, 80);
  const roleOf = (el) => {
    if (!el || el.nodeType !== 1) return '';
    const explicit = String(el.getAttribute('role') || '').trim().toLowerCase();
    if (explicit) return explicit;
    const tag = String(el.tagName || '').toLowerCase();
    if (tag === 'a') return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'input') {
      const type = String(el.getAttribute('type') || 'text').toLowerCase();
      if (type === 'checkbox' || type === 'radio' || type === 'range' || type === 'file') return type;
      return 'textbox';
    }
    return '';
  };
  const nameOf = (el) => {
    if (!el || el.nodeType !== 1) return '';
    const aria = cleanDisplayText(el.getAttribute('aria-label') || '');
    if (aria) return aria.slice(0, 80);
    const title = cleanDisplayText(el.getAttribute('title') || '');
    if (title) return title.slice(0, 80);
    const alt = cleanDisplayText(el.getAttribute('alt') || '');
    if (alt) return alt.slice(0, 80);
    const text = cleanDisplayText(el.innerText || el.textContent || '');
    if (text) return text.slice(0, 80);
    return cleanDisplayText(el.value || '').slice(0, 80);
  };
  const popupTriggerOf = (el) => {
    let node = el;
    for (let depth = 0; node && node.nodeType === 1 && depth < 4; depth += 1) {
      const expanded = String(node.getAttribute('aria-expanded') || '').toLowerCase();
      const className = typeof node.className === 'string' ? node.className : '';
      if (node.hasAttribute('aria-haspopup')
        || expanded === 'false'
        || /(menu|popup|dropdown|flyout|popover|submenu|combobox|autocomplete)/i.test(className + ' ' + String(node.id || ''))) {
        return node;
      }
      node = node.parentElement;
    }
    return null;
  };
  let lastHoverSelector = '';
  let lastHoverAt = 0;
  let lastHoverEl = null;
  const onPointerOver = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    const trigger = popupTriggerOf(el);
    if (!trigger) return;
    const selector = selectorOf(trigger);
    const now = Date.now();
    if (selector === lastHoverSelector && now - lastHoverAt < 2000) return;
    lastHoverSelector = selector;
    lastHoverAt = now;
    lastHoverEl = trigger;
    record('hover', {
      selector,
      tag: String(trigger.tagName || '').toLowerCase(),
      role: roleOf(trigger),
      name: nameOf(trigger),
      expectsPopup: true,
    });
  };
  const parentOfClick = (el) => {
    if (!lastHoverEl || !lastHoverSelector || Date.now() - lastHoverAt > 5000) return '';
    if (lastHoverEl.contains(el)) return lastHoverSelector;
    let node = el;
    for (let depth = 0; node && node.nodeType === 1 && depth < 6; depth += 1) {
      if (node === lastHoverEl) return lastHoverSelector;
      node = node.parentElement;
    }
    return '';
  };
  const record = (kind, payload) => {
    if (!state.active) return;
    // 先 flush 延迟提交，再分配 seq：fill 必须排在触发它之后的 click 之前。
    if (beforeRecord) beforeRecord();
    if (!state.active) return;
    state.seq += 1;
    const seq = state.seq;
    send(Object.assign({ kind, seq, ts: Date.now(), url: location.href }, payload));
    if (kind !== 'state') scheduleState(seq);
  };
  let stateTimer = null;
  let pendingStateSeq = 0;
  const scheduleState = (seq) => {
    pendingStateSeq = seq;
    if (stateTimer) clearTimeout(stateTimer);
    stateTimer = setTimeout(async () => {
      stateTimer = null;
      if (!state.active) return;
      const api = globalThis.__BB_PAGE__;
      if (!api || typeof api.handle !== 'function') return;
      try {
        const reply = await api.handle('observe', { probeHover: false });
        if (!reply || reply.ok !== true || !reply.result) return;
        send({
          kind: 'state',
          seq: pendingStateSeq,
          ts: Date.now(),
          url: location.href,
          observation: String(reply.result.observation || '').slice(0, 20000),
          refs: Number(reply.result.refs) || 0,
          title: String(reply.result.title || ''),
        });
      } catch {
 // 页面不可观察时忽略该步状态
      }
    }, 300);
  };
  // <sensitive-field>
  // F17（0.7.1 Fixed #17）：与 page-lib sensitiveField / record-capture isSensitiveField 同口径。
  // 注入函数必须自包含；改规则时三处一起改，tests/unit/sensitive-fields.test.mjs 校验一致性。
  const SENSITIVE_AUTOCOMPLETE_FIELDS = new Set(['current-password', 'new-password', 'one-time-code']);
  const SENSITIVE_AUTOCOMPLETE_WORDS = new Set(['otp', 'csc', 'cvc', 'cvv']);
  const SENSITIVE_AUTOCOMPLETE_FRAGMENTS = ['password', 'token', 'secret', 'one-time-code'];
  const PASSWORD_LIKE_TOKENS = ['password', 'passwd', 'passcode', 'passphrase', 'pwd'];
  const PASS_CONFIRM_WORDS = new Set(['confirm', 'confirmation', 'confirmed', 'check', 'repeat', 'retype', 'verify', 'again']);
  const PASS_WORD_PARTS = new Set(['word', 'words', 'phrase']);
  const PASS_KEEP_PREFIXES = new Set(['by']);
  const sensitiveAutocomplete = (value) => String(value == null ? '' : value)
    .toLowerCase()
    .split(/[\t\n\f\r ]+/)
    .some((token) => token !== '' && (
      token.startsWith('cc-')
      || SENSITIVE_AUTOCOMPLETE_FIELDS.has(token)
      || SENSITIVE_AUTOCOMPLETE_WORDS.has(token)
      || SENSITIVE_AUTOCOMPLETE_FRAGMENTS.some((fragment) => token.includes(fragment))
    ));
  const sensitiveFieldNameTokens = (value) => String(value == null ? '' : value)
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .map((token) => token.replace(/\d+$/, ''))
    .filter(Boolean);
  const sensitiveFieldNamePart = (value) => {
    const tokens = sensitiveFieldNameTokens(value);
    for (let index = 0; index < tokens.length; index += 1) {
      const base = tokens[index];
      // password/passwd/passcode/passphrase/pwd 出现在词内即命中（new_password2 / password_confirmation / mypassword）。
      if (PASSWORD_LIKE_TOKENS.some((like) => base.includes(like))) return true;
      if (base !== 'pass') continue;
      const next = tokens[index + 1] || '';
      if (!next) {
        // 末尾 pass：current_pass / userPass / db-pass / pass1；by-pass / byPass 保留。
        const prev = tokens[index - 1];
        if (prev && PASS_KEEP_PREFIXES.has(prev)) continue;
        return true;
      }
      if (PASS_CONFIRM_WORDS.has(next)) return true;
      if (PASS_WORD_PARTS.has(next)) {
        const after = tokens[index + 2];
        if (!after || PASS_CONFIRM_WORDS.has(after)) return true;
      }
      // pass 后接其它词（pass_through / pass_port / pass_word_x）：不是密码字段。
    }
    return false;
  };
  const sensitiveFieldName = (name, id) => sensitiveFieldNamePart(name) || sensitiveFieldNamePart(id);

  const sensitiveFields = new WeakSet();
  const isSensitiveField = (el) => {
    if (!el || el.nodeType !== 1) return false;
    if (sensitiveFields.has(el)) return true;
    const tag = String(el.tagName || '').toLowerCase();
    if (tag !== 'input' && tag !== 'textarea') return false;
    const type = String(el.getAttribute('type') || (tag === 'input' ? el.type : '') || '').trim().toLowerCase();
    if (tag === 'input' && (type === 'password' || type === 'file')) {
      sensitiveFields.add(el);
      return true;
    }
    if (el.hasAttribute && el.hasAttribute('data-bb-record-password')) {
      sensitiveFields.add(el);
      return true;
    }
    if (sensitiveAutocomplete(el.getAttribute('autocomplete'))) {
      sensitiveFields.add(el);
      return true;
    }
    // 只有文本输入（type 缺失或 text）才按 name/id 当密码：email/search 等不误伤。
    if (tag === 'input' && type !== '' && type !== 'text') return false;
    if (sensitiveFieldName(el.getAttribute('name'), el.getAttribute('id'))) {
      sensitiveFields.add(el);
      return true;
    }
    return false;
  };
  // 记录期间才把 type=password 改成 text 的字段（即使没有 name/id）也要记住旧类型。
  const rememberFormerPasswords = (records) => {
    for (const record of records || []) {
      if (record && record.oldValue && String(record.oldValue).toLowerCase() === 'password'
        && record.target && record.target.nodeType === 1) {
        sensitiveFields.add(record.target);
      }
    }
  };
  // </sensitive-field>
  let sensitiveObserver = null;
  try {
    sensitiveObserver = new MutationObserver(rememberFormerPasswords);
    sensitiveObserver.observe(document.documentElement || document, {
      subtree: true,
      attributes: true,
      attributeFilter: ['type'],
      attributeOldValue: true,
    });
  } catch {
    sensitiveObserver = null;
  }
  const markSensitive = (event) => {
    const el = event.target;
    if (el && el.nodeType === 1) isSensitiveField(el);
  };
  document.addEventListener('focusin', markSensitive, true);
  document.addEventListener('pointerdown', markSensitive, true);

  const overlayEvent = (event) => {
    const path = event.composedPath ? event.composedPath() : [];
    return path.some((node) => node && node.id === '__bb_record_host');
  };
  // F21（0.7.1 Fixed #21）：autocomplete/combobox 选值（与 content/record-capture.js 同口径）。
  // 输入留在会话里，提交（失焦/change/Enter/点别处/停止/离开页面）时只发一条 input；
  // 点选项时等页面 handler 写完 field 再读值：字段接住 -> 只记 fill；清空（chip）/没接住 -> fill 保留输入并补记选项 click。
  let fillSession = null;
  let composing = false;
  let deferredCommit = null;
  const committedValues = new WeakMap(); // 每个字段上次提交后的值（提交后继续输入/再失焦的基线）
  const NON_TEXT_INPUT_TYPES = ['checkbox', 'radio', 'file', 'button', 'submit', 'reset', 'image', 'hidden'];
  const fieldValueOf = (el) => {
    const tag = String(el.tagName || '').toLowerCase();
    return tag === 'input' || tag === 'textarea' ? String(el.value == null ? '' : el.value) : String(el.isContentEditable ? (el.textContent || '') : '');
  };
  const fillableOf = (target) => {
    for (let node = target, depth = 0; node && node.nodeType === 1 && depth < 6; node = node.parentElement, depth += 1) {
      const tag = String(node.tagName || '').toLowerCase();
      if (tag === 'textarea' || node.isContentEditable === true || String(node.getAttribute('contenteditable') || '').toLowerCase() === 'true') return node;
      if (tag === 'input' && !NON_TEXT_INPUT_TYPES.includes(String(node.getAttribute('type') || node.type || 'text').toLowerCase())) return node;
    }
    return null;
  };
  const isComboboxField = (el) => !!((el.closest && el.closest('[role="combobox"]') !== null)
    || (el.hasAttribute && (el.hasAttribute('aria-autocomplete') || el.hasAttribute('aria-activedescendant'))));
  const flushDeferredCommit = () => {
    const pending = deferredCommit;
    if (!pending) return;
    deferredCommit = null;
    globalThis['clear' + 'Timeout'](pending.timer);
    pending.run();
  };
  const deferCommit = (run) => {
    flushDeferredCommit();
    const pending = { run, timer: 0 };
    pending.timer = globalThis['set' + 'Timeout'](() => { if (deferredCommit === pending) flushDeferredCommit(); }, 0);
    deferredCommit = pending;
  };
  const commitFillSession = (commit = 'blur') => {
    flushDeferredCommit();
    if (!fillSession || composing) return;
    const session = fillSession;
    fillSession = null;
    if (session.lastValue !== session.baselineValue) {
      record('input', Object.assign({}, session.target, { value: isSensitiveField(session.element) ? '********' : session.lastValue, commit }));
    }
    committedValues.set(session.element, fieldValueOf(session.element));
  };
  const commitPickedValue = (session, typed, commit) => {
    if (fillSession !== session) return false;
    const value = fieldValueOf(session.element);
    const picked = value !== '' && value !== typed;
    session.lastValue = picked ? value : typed;
    commitFillSession(commit);
    return picked;
  };
  const syncSession = (el, takeEmpty) => {
    if (!fillSession || fillSession.element !== el) return;
    const value = fieldValueOf(el);
    if (takeEmpty || value !== '') fillSession.lastValue = value;
  };
  const beginFillSession = (el) => {
    if (fillSession && fillSession.element === el) return;
    if (fillSession) commitFillSession('blur');
    const value = fieldValueOf(el);
    const tag = String(el.tagName || '').toLowerCase();
    fillSession = {
      element: el,
      baselineValue: committedValues.has(el) ? committedValues.get(el) : value,
      lastValue: value,
      target: { selector: selectorOf(el), tag, inputType: String(el.getAttribute('type') || '').toLowerCase() || tag, role: roleOf(el), name: nameOf(el) },
    };
  };
  const isCompletionClick = (target) => {
    if (!fillSession || !target || target.nodeType !== 1) return false;
    if (fillSession.element === target || (fillSession.element.contains && fillSession.element.contains(target))) return false;
    const option = target.closest ? target.closest('[role="option"]') : null;
    if (option && option.closest && option.closest('[role="listbox"]')) return true;
    const root = target.closest ? target.closest('[id*="Sug"], [id*="sug"], [class*="suggest"], [class*="autocomplete"], [class*="typeahead"], [data-autocomplete]') : null;
    return !!(root && !(root.contains && root.contains(fillSession.element)));
  };
  const flushFillSession = () => { flushDeferredCommit(); if (fillSession) syncSession(fillSession.element, false); commitFillSession('blur'); };
  beforeRecord = flushDeferredCommit;

  const clickPayloadFor = (el) => {
    const parent = parentOfClick(el);
    return { selector: selectorOf(el), tag: el.tagName.toLowerCase(), role: roleOf(el), name: nameOf(el), text: textOf(el), ...(parent ? { parent } : {}) };
  };
  const onClick = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    isSensitiveField(el);
    const fillable = fillableOf(el);
    if (fillable) { beginFillSession(fillable); return; }
    if (isCompletionClick(el)) {
      const session = fillSession;
      const typed = session.lastValue;
      const optionClick = clickPayloadFor(el); // 列表通常马上关闭/移除，先描述
      deferCommit(() => { if (!commitPickedValue(session, typed, 'suggestion')) record('click', optionClick); });
      return;
    }
    if (fillSession) syncSession(fillSession.element, false); // Tab/自动补全可能未经 input 改了值；清空则保留输入
    commitFillSession();
    record('click', clickPayloadFor(el));
  };
  const onInput = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    const fillable = fillableOf(el); // 只记文本类 fill；select/file/checkbox 由各自 change/click 记录
    if (!fillable || composing) return;
    isSensitiveField(fillable);
    beginFillSession(fillable);
    syncSession(fillable, true);
  };
  const onFocusIn = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    const fillable = fillableOf(el);
    if (fillable) { isSensitiveField(fillable); beginFillSession(fillable); }
  };
  const onFocusOut = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    const fillable = fillableOf(el);
    if (fillable && fillSession && fillSession.element === fillable) { syncSession(fillable, false); commitFillSession(); }
  };
  const onKeyDown = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    flushDeferredCommit();
    const fillable = fillableOf(el);
    if (fillable) { isSensitiveField(fillable); beginFillSession(fillable); syncSession(fillable, true); }
    if (event.key !== 'Enter') return;
    const tag = fillable ? String(fillable.tagName || '').toLowerCase() : '';
    const multiline = !!fillable && (tag === 'textarea' || fillable.isContentEditable === true || String(fillable.getAttribute('contenteditable') || '').toLowerCase() === 'true');
    if (fillable && !multiline && fillSession && fillSession.element === fillable && isComboboxField(fillable)) {
      const session = fillSession;
      const typed = session.lastValue;
      deferCommit(() => { commitPickedValue(session, typed, 'enter'); });
      return;
    }
    if (fillable && !multiline) commitFillSession('enter');
  };
  const onCompositionStart = (event) => { if (!overlayEvent(event)) composing = true; };
  const onCompositionEnd = (event) => {
    composing = false;
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    const fillable = fillableOf(el);
    if (fillable) { isSensitiveField(fillable); beginFillSession(fillable); syncSession(fillable, true); }
  };
  const onChange = (event) => {
    const el = event.target;
    if (!el || el.nodeType !== 1 || overlayEvent(event)) return;
    if (String(el.tagName).toLowerCase() === 'select') {
      commitFillSession();
      record('select', { selector: selectorOf(el), role: roleOf(el), name: nameOf(el), value: String(el.value || '') });
      return;
    }
    const fillable = fillableOf(el);
    if (fillable && fillSession && fillSession.element === fillable) { syncSession(fillable, false); commitFillSession(); }
  };
  const onPageHide = () => { commitFillSession(); flush(); };
  document.addEventListener('pointerover', onPointerOver, true);
  document.addEventListener('click', onClick, true);
  document.addEventListener('input', onInput, true);
  document.addEventListener('change', onChange, true);
  document.addEventListener('focusin', onFocusIn, true);
  document.addEventListener('focusout', onFocusOut, true);
  document.addEventListener('keydown', onKeyDown, true);
  document.addEventListener('compositionstart', onCompositionStart, true);
  document.addEventListener('compositionend', onCompositionEnd, true);
  window.addEventListener('pagehide', onPageHide);

 // 同页导航（pushState/replaceState/popstate/hashchange）也作为步骤记录。
  let lastNavUrl = location.href;
  const onNavigate = (source) => {
    if (!state.active || location.href === lastNavUrl) return;
    // 同页导航前先提交当前填写会话，保证 fill 在 navigate 之前。
    commitFillSession();
    lastNavUrl = location.href;
    record('navigate', { url: lastNavUrl, source });
  };
  const originalPush = history.pushState;
  const originalReplace = history.replaceState;
  history.pushState = function patchedPushState(...args) {
    const result = originalPush.apply(this, args);
    queueMicrotask(() => onNavigate('pushState'));
    return result;
  };
  history.replaceState = function patchedReplaceState(...args) {
    const result = originalReplace.apply(this, args);
    queueMicrotask(() => onNavigate('replaceState'));
    return result;
  };
  const onPopState = () => onNavigate('popstate');
  const onHashChange = () => onNavigate('hashchange');
  window.addEventListener('popstate', onPopState);
  window.addEventListener('hashchange', onHashChange);
  window.__bb_ops = {
    active: true,
    get seq() { return state.seq; },
    stop() {
      // F21：停止录制时把还在会话里的输入/延迟提交落库（必须在 state.active=false 之前）。
      try {
        flushFillSession();
      } catch { /* 提交失败不影响停止 */ }
      state.active = false;
      window.__bb_ops.active = false;
      if (sensitiveObserver) sensitiveObserver.disconnect();
      globalThis['clear' + 'Interval'](flushTimer);
      flush();
      document.removeEventListener('pointerover', onPointerOver, true);
      document.removeEventListener('click', onClick, true);
      document.removeEventListener('input', onInput, true);
      document.removeEventListener('change', onChange, true);
      document.removeEventListener('focusin', onFocusIn, true);
      document.removeEventListener('focusout', onFocusOut, true);
      document.removeEventListener('keydown', onKeyDown, true);
      document.removeEventListener('compositionstart', onCompositionStart, true);
      document.removeEventListener('compositionend', onCompositionEnd, true);
      window.removeEventListener('pagehide', onPageHide);
      window.removeEventListener('popstate', onPopState);
      window.removeEventListener('hashchange', onHashChange);
      history.pushState = originalPush;
      history.replaceState = originalReplace;
      return { events: state.seq };
    },
  };
  return { active: true, existing: false };
}

/** 注入函数：停止记录器。 */
function stopperFunc() {
  if (window.__bb_ops && typeof window.__bb_ops.stop === 'function') return window.__bb_ops.stop();
  return { events: 0 };
}

async function execFunc(tabId, func, args) {
  const results = await chrome.scripting.executeScript({
    target: { tabId, frameIds: [0] },
    world: 'ISOLATED',
    func,
    args: args || [],
  });
  const first = Array.isArray(results) ? results[0] : null;
  return first ? first.result : null;
}

async function execFuncAllFrames(tabId, func, args) {
  const results = await chrome.scripting.executeScript({
    target: { tabId, allFrames: true },
    world: 'ISOLATED',
    func,
    args: args || [],
  });
  return Array.isArray(results) ? results : [];
}

async function sendToAllFrames(tabId, message) {
  let frames = [{ frameId: 0 }];
  try {
    if (chrome.webNavigation && typeof chrome.webNavigation.getAllFrames === 'function') {
      const all = await chrome.webNavigation.getAllFrames({ tabId });
      if (Array.isArray(all) && all.length) frames = all;
    }
  } catch { /* 保持主文档兜底 */ }
  let replied = false;
  await Promise.all(frames.map(async (frame) => {
    try {
      const reply = await chrome.tabs.sendMessage(tabId, { ...message, documentId: frame.documentId || null }, { frameId: Number(frame.frameId) || 0 });
      if (reply && reply.ok === true) replied = true;
    } catch { /* 某帧未注入不阻塞其他帧 */ }
  }));
  return replied;
}

async function activateContentRecorder(tabId, startedAt, includeAgent) {
  const replied = await sendToAllFrames(tabId, { type: 'bb.record.activate', startedAt, includeAgent: includeAgent === true });
 // 跨源 iframe 的 tabs.sendMessage 可能拿不到接收者；按 frame 逐个注入，携带 documentId。
  let frames = [];
  try {
    if (chrome.webNavigation && typeof chrome.webNavigation.getAllFrames === 'function') {
      frames = (await chrome.webNavigation.getAllFrames({ tabId })) || [];
    }
  } catch { frames = []; }
  if (!frames.length) frames = [{ frameId: 0 }];
  await Promise.all(frames.map(async (frame) => {
    try {
      await chrome.scripting.executeScript({
        target: { tabId, frameIds: [Number(frame.frameId) || 0] },
        world: 'ISOLATED',
        func: (at, agent, documentId) => { try { globalThis.__bb_record_capture?.start({ startedAt: at, includeAgent: agent, documentId }); } catch { /* ignore */ } },
        args: [startedAt, includeAgent === true, frame.documentId || null],
      });
    } catch { /* 某帧不可注入 */ }
  }));
  return replied;
}

async function deactivateContentRecorder(tabId) {
  await sendToAllFrames(tabId, { type: 'bb.record.deactivate' });
  return { ok: true };
}

function pushEvent(tabId, event) {
  const session = active.get(tabId);
  if (!session) return;
  if (!session.includeAgent && event && event.actor === 'agent' && ['click', 'hover', 'input', 'key', 'drag'].includes(event.kind)) return;
  if (event && event.kind === 'media') {
    if (!event.media || !event.media.selector) return;
    const target = [...session.events].reverse().find((item) =>
      item.seq <= event.seq &&
      item.kind !== 'state' &&
      item.kind !== 'media');
    if (target) {
      const merged = [...(Array.isArray(target.media) ? target.media : []), event.media];
      target.media = merged.slice(-20);
    }
    return;
  }
  if (event && event.kind === 'text') {
    if (!Array.isArray(event.changes) || !event.changes.length) return;
    const target = [...session.events].reverse().find((item) =>
      item.seq <= event.seq &&
      item.kind !== 'state' &&
      item.kind !== 'text');
    if (target) {
      const merged = [...(Array.isArray(target.textChanges) ? target.textChanges : []), ...event.changes];
      target.textChanges = merged.slice(-20);
    }
    return;
  }
  if (event && event.kind === 'state') {
    const frameId = Number(event.frameId) || 0;
    const target = [...session.events].reverse().find((item) =>
      item.seq <= event.seq &&
      item.kind !== 'state' &&
      (Number(item.frameId) || 0) === frameId);
    if (target) {
      target.observation = String(event.observation || '').slice(0, 20000);
      target.refs = Number(event.refs) || 0;
      target.stateAt = event.ts || Date.now();
      target.stateUrl = event.url || target.url || '';
    }
    return;
  }
  if (event && event.kind === 'click' && event.parentToken) {
    const hover = [...session.events].reverse().find((item) => item.kind === 'hover' && item.token === event.parentToken);
    if (hover) {
      event.parent = hover.selector || event.parentSelector || '';
      event.parentFrameId = hover.frameId;
    }
    delete event.parentToken;
  }
  if (session.events.length >= MAX_EVENTS) return;
  session.events.push(event);
  if (session.screenshots && session.shotCount < MAX_SHOTS) {
    const task = captureStepShot(session, event);
    session.pendingShots.add(task);
    task.finally(() => session.pendingShots.delete(task));
  }
}

export async function startRecording(params = {}) {
  const tabId = Number(params.tabId);
  if (!Number.isInteger(tabId)) throw new Error('需要 tabId');
  let tab = null;
  try {
    tab = await chrome.tabs.get(tabId);
  } catch {
    throw new Error('标签页不存在或已关闭');
  }
  const currentUrl = String(tab.url || '');
  if (/^(chrome|edge|about|devtools|view-source|chrome-extension):/i.test(currentUrl)) {
    throw new Error('受限页面不能录制');
  }
 // 录制起始 URL：调用方显式传入的优先（例如 CLI/MCP 在页面还没导航完时给出的目标地址），
 // 缺失时回落到标签页当前 URL（currentUrl，既有行为）。受限页判断仍以真实标签页 URL 为准。
  const requestedUrl = typeof params.url === 'string' ? params.url.trim() : '';
  const url = requestedUrl || currentUrl;
  active.set(tabId, {
    id: newRecordingId(),
    tabId,
    windowId: tab.windowId,
    url,
    title: tab.title || '',
    startedAt: Date.now(),
    events: [],
    purpose: typeof params.purpose === 'string' ? params.purpose.slice(0, 500) : '',
    redactValues: params.redactValues === true,
    maxPageTokens: Number.isInteger(params.maxPageTokens) ? params.maxPageTokens : undefined,
    traceVersion: params.traceVersion === 3 ? 3 : 2,
    supportsTabSwitchSteps: params.supportsTabSwitchSteps === true,
    screenshots: params.screenshots === true,
    includeAgent: params.includeAgent === true,
    shotCount: 0,
    pendingShots: new Set(),
    capture: 'injected',
  });
  await ensureRecordContentScript(tabId).catch(() => {});
  try {
    const usingContent = await activateContentRecorder(tabId, active.get(tabId).startedAt, active.get(tabId).includeAgent);
    if (usingContent) {
      active.get(tabId).capture = 'content';
    } else {
      try {
        await execFuncAllFrames(tabId, recorderFunc);
      } catch {
        await execFunc(tabId, recorderFunc);
      }
    }
  } catch (error) {
    active.delete(tabId);
    throw new Error('注入记录器失败：' + ((error && error.message) || error));
  }
  void clearCooperationPassthroughs(tabId);
  void showRecordOverlay(tabId, active.get(tabId).startedAt);
  log('操作录制开始 tab=' + tabId + ' id=' + active.get(tabId).id);
  // id 是 record.await（--recording）与 record.status 的稳定标识；startedAt 保持既有回包形状。
  return { ok: true, tabId, startedAt: Date.now(), id: active.get(tabId).id };
}

export async function stopRecording(params = {}) {
  const tabId = Number(params.tabId);
  const session = active.get(tabId);
  if (!session) return { ok: false, error: '该标签页没有进行中的录制' };
  if (session.pendingShots && session.pendingShots.size) {
    await Promise.allSettled([...session.pendingShots]);
  }
  try {
    if (session.capture === 'content') {
      const stopped = await deactivateContentRecorder(tabId);
      if (!stopped) {
        try {
          await execFuncAllFrames(tabId, stopperFunc);
        } catch {
          await execFunc(tabId, stopperFunc);
        }
      } else {
 // 内容脚本的 deactivate 会先 flush 队列；留一拍让消息落库。
        await new Promise((resolve) => setTimeout(resolve, 150));
      }
    } else {
      try {
        await execFuncAllFrames(tabId, stopperFunc);
      } catch {
        await execFunc(tabId, stopperFunc);
      }
    }
  } catch {
 // 页面可能已关闭
  }
  releaseRecordContentScript(tabId);
  void clearCooperationPassthroughs(tabId);
  let finalObservation = null;
  try {
    const observation = await execPage(tabId, 'observe', { probeHover: false });
    finalObservation = {
      text: String(observation.observation || ''),
      url: observation.url || session.url,
      title: observation.title || session.title,
      refs: Number(observation.refs) || 0,
      at: Date.now(),
    };
  } catch {
 // 录制页面可能已导航/关闭，允许没有最终观察
  }
  if (finalObservation && session.events.length) {
    const last = [...session.events].reverse().find((event) => event && event.kind !== 'state');
    if (last && !last.observation) {
      last.observation = String(finalObservation.text || '').slice(0, 20000);
      last.refs = Number(finalObservation.refs) || 0;
      last.stateAt = finalObservation.at || Date.now();
      last.stateUrl = finalObservation.url || last.url || '';
    }
  }
  active.delete(tabId);
  void hideRecordOverlay(tabId);
  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  const list = Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
  const recording = {
    // 沿用 start 时生成的 id：同一条录制在 record.start/status/await/stop 里是同一个标识。
    id: session.id || (crypto.randomUUID ? crypto.randomUUID() : String(Date.now())),
    tabId,
    url: session.url,
    title: session.title,
    startedAt: session.startedAt,
    endedAt: Date.now(),
    events: session.events,
    finalObservation,
    purpose: session.purpose || '',
    redactValues: session.redactValues === true,
    maxPageTokens: session.maxPageTokens,
    traceVersion: session.traceVersion || 2,
    supportsTabSwitchSteps: session.supportsTabSwitchSteps === true,
  };
  list.unshift(recording);
 // 持久化失败（如配额不足）时重试一次并裁剪，确保已捕获的步骤不丢。
  let saved = false;
  let saveError = '';
  for (let attempt = 0; attempt < 2 && !saved; attempt += 1) {
    try {
      await chrome.storage.local.set({ [RECORDINGS_KEY]: list.slice(0, MAX_RECORDINGS) });
      saved = true;
    } catch (error) {
      saveError = String((error && error.message) || error);
      if (attempt === 0) {
        for (const item of list) {
          if (item && Array.isArray(item.events)) item.events = item.events.slice(-200);
          if (item && item.finalObservation && item.finalObservation.text) item.finalObservation.text = String(item.finalObservation.text).slice(0, 2000);
        }
        for (const item of list.slice(1)) {
          if (item && Array.isArray(item.events)) for (const event of item.events) if (event) delete event.screenshot;
        }
        list.splice(1);
      }
    }
  }
  log('操作录制结束 tab=' + tabId + ' events=' + recording.events.length + (saved ? '' : '（持久化失败：' + saveError + '）'));
  return {
    ok: true,
    recording: { id: recording.id, events: recording.events.length },
    ...(saved ? {} : { persisted: false, warning: saveError }),
  };
}

/** 录制过程中切换标签页：在当前录制里记一条 tab-switch 并尝试抓新页状态。 */
export async function recordTabSwitch(tabId) {
  for (const session of active.values()) {
    if (session.tabId === tabId) continue;
    let tab = null;
    try { tab = await chrome.tabs.get(tabId); } catch { continue; }
    const seq = session.events.length + 1;
    const crossWindow = Number.isInteger(session.windowId) && Number.isInteger(tab.windowId) && tab.windowId !== session.windowId;
    const event = {
      kind: crossWindow ? 'window-switch' : 'tab-switch',
      seq,
      ts: Date.now(),
      url: tab.url || '',
      title: tab.title || '',
      fromTabId: session.tabId,
      toTabId: tabId,
      fromWindowId: session.windowId,
      toWindowId: tab.windowId,
    };
    session.events.push(event);
    try {
      const observation = await execPage(tabId, 'observe', { probeHover: false });
      event.observation = String(observation.observation || '').slice(0, 20000);
      event.refs = Number(observation.refs) || 0;
      event.stateAt = Date.now();
      event.stateUrl = observation.url || event.url;
    } catch {
 // 新标签页可能是受限页面，保留 tab-switch 元数据即可
    }
  }
}

export async function listRecordings() {  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  const list = Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
  return { ok: true, recordings: list };
}

export async function deleteRecording(params = {}) {
  const id = String(params.id || '');
  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  const list = Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
  const next = list.filter((item) => item.id !== id);
  await chrome.storage.local.set({ [RECORDINGS_KEY]: next });
  return { ok: true, removed: list.length - next.length };
}

export function activeRecordings() {
  return { ok: true, active: [...active.values()].map((session) => ({ id: session.id, tabId: session.tabId, url: session.url, startedAt: session.startedAt, events: session.events.length })) };
}

// ===========================================================================
// A8 record.await —— 等待录制结束/落盘完成（对齐 0.6 基线 tool.record_await）
//
// 语义（全部不抛错，超时是正常结果而不是失败）：
// - 指定 recording（录制 id）：等该录制结束且历史库里能查到；若它既不在活跃集合、历史库
//   里也没有，立即返回 found:false（不假装等到了）。
// - 省略 recording：等当前 tab 的活跃录制结束；没有活跃录制立即返回 { active:false, waitedMs:0 }。
// - 超时：{ ok:true, timedOut:true, active:true, waitedMs }（active 表示还没等到）。
// - 轮询间隔 AWAIT_POLL_MS，总预算受 params.timeoutMs 约束（缺省 30s，上限 5 分钟）。
// ===========================================================================

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** 把一次等待预算归一成 [1, AWAIT_MAX_TIMEOUT_MS] 的整数毫秒。 */
function awaitTimeoutOf(value) {
  const number = Number(value);
  if (!Number.isFinite(number) || number <= 0) return AWAIT_DEFAULT_TIMEOUT_MS;
  return Math.min(Math.max(Math.round(number), 1), AWAIT_MAX_TIMEOUT_MS);
}

/** 录制摘要：结果里只带稳定、可判定事实，不把整份 events 复制出来。 */
function recordingSummary(recording) {
  if (!recording || typeof recording !== 'object') return null;
  return {
    id: String(recording.id || ''),
    tabId: Number.isInteger(recording.tabId) ? recording.tabId : null,
    startedAt: Number(recording.startedAt) || null,
    endedAt: Number(recording.endedAt) || null,
    events: Array.isArray(recording.events) ? recording.events.length : Number(recording.events) || 0,
  };
}

async function storedRecordingList() {
  const stored = await chrome.storage.local.get(RECORDINGS_KEY);
  return Array.isArray(stored && stored[RECORDINGS_KEY]) ? stored[RECORDINGS_KEY] : [];
}

function isActiveRecordingId(recordingId) {
  for (const session of active.values()) {
    if (session.id === recordingId) return true;
  }
  return false;
}

/**
 * 在剩余预算内等历史库里出现指定录制（落盘完成）；超出预算返回 null。
 * 预算 <= 0 时仍然读一次（stop 刚返回的常见路径已经落盘）。
 */
async function waitForStoredRecording(recordingId, remainingMs) {
  const deadline = Date.now() + Math.max(0, remainingMs);
  for (;;) {
    const list = await storedRecordingList();
    const hit = list.find((item) => item && item.id === recordingId);
    if (hit) return hit;
    if (Date.now() >= deadline) return null;
    await sleep(Math.min(AWAIT_POLL_MS, Math.max(1, deadline - Date.now())));
  }
}

/** 等“同一 tab、同一 startedAt”的录制出现在历史库（省略 recording 时的落盘确认）。 */
async function waitForStoredRecordingMatch({ tabId, startedAt }, remainingMs) {
  const deadline = Date.now() + Math.max(0, remainingMs);
  for (;;) {
    const list = await storedRecordingList();
    const hit = list.find((item) => item && Number(item.tabId) === Number(tabId) && Number(item.startedAt) === Number(startedAt));
    if (hit) return hit;
    if (Date.now() >= deadline) return null;
    await sleep(Math.min(AWAIT_POLL_MS, Math.max(1, deadline - Date.now())));
  }
}

/**
 * record.await 的扩展实现：等录制结束（并尽可能确认落盘）。
 * @param {{tabId?:number, timeoutMs?:number, recording?:string}} params
 */
export async function awaitRecording(params = {}) {
  const startedAt = Date.now();
  const elapsed = () => Date.now() - startedAt;
  const timeoutMs = awaitTimeoutOf(params.timeoutMs);
  const remaining = () => Math.max(0, timeoutMs - elapsed());
  const requestedId = typeof params.recording === 'string' ? params.recording.trim() : '';
  const tabId = Number(params.tabId);

  if (requestedId) {
    // 指定录制：先等它从活跃集合消失，再等它落盘。
    if (!isActiveRecordingId(requestedId)) {
      const stored = await waitForStoredRecording(requestedId, Math.min(remaining(), AWAIT_POLL_MS));
      if (stored) {
        return { ok: true, active: false, found: true, waitedMs: elapsed(), recording: recordingSummary(stored) };
      }
      // 既不在录、也不在历史库：没有可等的对象，立即返回并如实标 found:false。
      return { ok: true, active: false, found: false, waitedMs: elapsed(), recording: { id: requestedId } };
    }
    while (isActiveRecordingId(requestedId)) {
      if (remaining() <= 0) {
        return { ok: true, timedOut: true, active: true, waitedMs: elapsed(), recording: { id: requestedId } };
      }
      await sleep(Math.min(AWAIT_POLL_MS, remaining()));
    }
    const stored = await waitForStoredRecording(requestedId, Math.min(remaining(), AWAIT_PERSIST_GRACE_MS));
    if (stored) return { ok: true, active: false, found: true, waitedMs: elapsed(), recording: recordingSummary(stored) };
    // 录制已结束但落盘未在预算内完成：不谎报"落盘完成"。
    return { ok: true, active: false, found: false, waitedMs: elapsed(), recording: { id: requestedId } };
  }

  // 省略 recording：等当前 tab 的活跃录制结束（没有就立即返回）。
  const session = Number.isInteger(tabId) ? active.get(tabId) : null;
  if (!session) return { ok: true, active: false, waitedMs: 0 };
  const identity = { tabId: session.tabId, startedAt: session.startedAt };
  while (active.has(tabId)) {
    if (remaining() <= 0) {
      return { ok: true, timedOut: true, active: true, tabId, waitedMs: elapsed() };
    }
    await sleep(Math.min(AWAIT_POLL_MS, remaining()));
  }
  const stored = await waitForStoredRecordingMatch(identity, Math.min(remaining(), AWAIT_PERSIST_GRACE_MS));
  return {
    ok: true,
    active: false,
    tabId,
    waitedMs: elapsed(),
    ...(stored
      ? { persisted: true, recording: recordingSummary(stored) }
      : { persisted: false }),
  };
}

export function collectEvent(tabId, event) {
  pushEvent(tabId, event);
}

/** 页面导航后自动补挂记录器（同一个 tab 仍在录制时）。 */
export async function reattach(tabId) {
  const session = active.get(tabId);
  if (!session) return;
  try {
    if (await activateContentRecorder(tabId, session.startedAt, session.includeAgent)) {
      session.capture = 'content';
      log('操作录制：tab=' + tabId + ' 导航后恢复内容脚本采集');
      return;
    }
    try {
      await execFuncAllFrames(tabId, recorderFunc);
    } catch {
      await execFunc(tabId, recorderFunc);
    }
    session.capture = 'injected';
    log('操作录制：tab=' + tabId + ' 导航后重新挂载');
  } catch {
 // 页面可能还没准备好，下一次导航再试
  }
}
