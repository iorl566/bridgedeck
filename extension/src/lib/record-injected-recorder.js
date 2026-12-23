// extension/src/lib/record-injected-recorder.js —— 注入到页面的自包含录制器（不能依赖模块外部作用域）。
export function recorderFunc() {
  if (window.__bb_ops && window.__bb_ops.active) return { active: true, existing: true };
  if (window.__bb_record_capture && window.__bb_record_capture.active) return { active: true, existing: 'content' };
  const state = { active: true, seq: 0 };
  // 延迟提交（autocomplete 选值）在任何后续事件之前落库，保持步骤顺序。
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
  // 图标字体字形（PUA）是展示噪声；录制步骤的名字/文本不带图标字形，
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
  // press 步骤的目标名：只取无障碍名称/可见文本/name 属性，不回落到字段值。
  const pressNameOf = (el, fillable) => {
    if (!el || el.nodeType !== 1) return '';
    const aria = cleanDisplayText(el.getAttribute('aria-label') || '');
    if (aria) return aria.slice(0, 80);
    const title = cleanDisplayText(el.getAttribute('title') || '');
    if (title) return title.slice(0, 80);
    const alt = cleanDisplayText(el.getAttribute('alt') || '');
    if (alt) return alt.slice(0, 80);
    if (!fillable) {
      const text = cleanDisplayText(el.innerText || el.textContent || '');
      if (text) return text.slice(0, 80);
    }
    return cleanDisplayText(el.getAttribute('name') || '').slice(0, 80);
  };
  // 键盘 press 策略：只记录 Enter / Escape；Tab、方向键、单字符与纯修饰键不记录，
  // 剪贴板组合键不记录；overlay/扩展 UI 事件在调用方先行忽略。
  const PRESS_MODIFIER_ONLY_KEYS = new Set(['Meta', 'Control', 'Alt', 'Shift', 'OS', 'Hyper', 'Super']);
  const PRESS_CLIPBOARD_KEYS = new Set(['a', 'c', 'v', 'x', 'A', 'C', 'V', 'X']);
  const shouldRecordPress = (rawKey, modifiers) => {
    const key = typeof rawKey === 'string' ? rawKey : '';
    if (PRESS_MODIFIER_ONLY_KEYS.has(key)) return false;
    const mods = modifiers || [];
    const hasCtrlOrMeta = mods.includes('ctrl') || mods.includes('meta');
    if (hasCtrlOrMeta && PRESS_CLIPBOARD_KEYS.has(key)) return false;
    if (key === 'Enter' || key === 'Escape') return true;
    if (key.length === 1 && !hasCtrlOrMeta && !mods.includes('alt')) return false;
    return false;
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
  // 与 page-lib sensitiveField / record-capture isSensitiveField 同口径。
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
    // 扩展 UI（录制浮层、接管/帮助/借用提示等）以 __bb_ 前缀或 data-bb-overlay 标记；
    // 这些区域里的按键/点击属于扩展自身，不得进入录制步骤。
    const isOverlayNode = (node) => {
      if (!node || node.nodeType !== 1) return false;
      if (typeof node.id === 'string' && node.id.startsWith('__bb_')) return true;
      if (typeof node.getAttribute !== 'function') return false;
      return node.getAttribute('data-bb-overlay') !== null || node.getAttribute('data-bb-ui') === 'takeover';
    };
    return path.some(isOverlayNode) || isOverlayNode(event.target);
  };
  // autocomplete/combobox 选值（与 content/record-capture.js 同口径）。
  // 输入留在会话里，提交（失焦/change/Enter/点别处/停止/离开页面）时只发一条 input；
  // 点选项时等页面 handler 写完 field 再读值：字段接住 -> 只记 fill；清空（chip）/没接住 -> fill 保留输入并补记选项 click。
  let fillSession = null;
  let composing = false;
  let deferredCommit = null;
  const committedValues = new WeakMap(); // 每个字段上次提交后的值（提交后继续输入/再失焦的基准）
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
  // press 原始事件：与 click/fill 同形（顶层 selector/tag/role/name/text），
  // 只带 key 与 modifier 列表；Enter 额外标记 expects_navigation。
  const pressPayloadFor = (event, el, fillable, modifiers) => {
    const tag = String(el.tagName || '').toLowerCase();
    const role = roleOf(el);
    const payload = {
      key: event.key,
      ...(modifiers.length ? { modifiers } : {}),
      selector: selectorOf(el),
      tag,
      role,
    };
    if (fillable || role) {
      const name = pressNameOf(el, fillable);
      if (name) payload.name = name;
    }
    // 文本只对非输入、非敏感控件记录（输入控件的值由 fill 负责）。
    if (!fillable && role && !isSensitiveField(el)) {
      const text = textOf(el);
      if (text) payload.text = text;
    }
    if (event.key === 'Enter') payload.expects_navigation = true;
    return payload;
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
    const modifiers = [
      ...(event.altKey ? ['alt'] : []),
      ...(event.ctrlKey ? ['ctrl'] : []),
      ...(event.metaKey ? ['meta'] : []),
      ...(event.shiftKey ? ['shift'] : []),
    ];
    if (!shouldRecordPress(event.key, modifiers)) return;
    const press = pressPayloadFor(event, el, fillable, modifiers);
    if (event.key === 'Enter') {
      const tag = fillable ? String(fillable.tagName || '').toLowerCase() : '';
      const multiline = !!fillable && (tag === 'textarea' || fillable.isContentEditable === true || String(fillable.getAttribute('contenteditable') || '').toLowerCase() === 'true');
      if (fillable && !multiline && fillSession && fillSession.element === fillable && isComboboxField(fillable)) {
        // 延迟提交里先落 fill、再发 press，seq 因而保持 fill 在 press 之前。
        const session = fillSession;
        const typed = session.lastValue;
        deferCommit(() => { commitPickedValue(session, typed, 'enter'); record('press', press); });
        return;
      }
      if (fillable && !multiline) commitFillSession('enter');
    }
    // Escape 不改变填写会话：仍由失焦/change/点击别处/停止/导航提交。
    record('press', press);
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
      // 停止录制时把还在会话里的输入/延迟提交落库（必须在 state.active=false 之前）。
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
