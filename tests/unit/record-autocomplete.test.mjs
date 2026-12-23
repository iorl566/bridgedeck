// tests/unit/record-autocomplete.test.mjs —— 录制 autocomplete/combobox 选值与键盘 press。
//
// 不启动浏览器：用一个极简假 DOM/事件总线加载真实的 content/record-capture.js（以及从
// extension/src/lib/record-injected-recorder.js 的注入式 recorderFunc），按场景表驱动真实录制代码，
// 再走 buildRecordStep / buildTraceV3 / record-merge 校验产出的 fill/press/click 步骤。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  RECORD_AUTOCOMPLETE_SCENARIOS,
  fixtureContext,
  recordedSteps,
  traceStepsFromExpected,
  describeSteps,
} from '../browser/record-autocomplete.fixtures.js';
import { buildTraceV3 } from '../../lib/trace-v3.mjs';
import {
  buildRecordStep,
  classifyRecordEvent,
  toRecipeSteps,
} from '../../extension/src/record-steps.js';
import { dedupeEventList, mergeEventPair } from '../../extension/src/record-merge.js';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const CONTENT_SOURCE = fs.readFileSync(path.join(ROOT, 'extension/content/record-capture.js'), 'utf8');
const OPS_RECORDER_FILE = path.join(ROOT, 'extension/src/lib/record-injected-recorder.js');
const OPS_RECORDER_SOURCE = (() => {
  const source = fs.readFileSync(OPS_RECORDER_FILE, 'utf8');
  const start = source.indexOf('function recorderFunc() {');
  assert.ok(start >= 0, '找不到注入式 recorderFunc');
  return source.slice(start);
})();

// ---------------------------------------------------------------------------
// 极简假 DOM：只实现录制器路径会用到的接口（nodeType/getAttribute/closest/
// addEventListener/contains/children/textContent/value/…）。
// ---------------------------------------------------------------------------

function matchCompound(el, rawCompound) {
  let rest = String(rawCompound || '').trim();
  if (!rest) return false;
  const attrs = [];
  rest = rest.replace(/\[([^\]]+)\]/g, (_, body) => {
    attrs.push(body);
    return '';
  });
  rest = rest.replace(/:not\([^)]*\)/g, '');
  const tag = /^([a-zA-Z][\w-]*)/.exec(rest);
  if (tag) {
    if (String(el.tagName).toLowerCase() !== tag[1].toLowerCase()) return false;
    rest = rest.slice(tag[1].length);
  }
  for (const m of rest.matchAll(/#([\w-]+)/g)) if (el.id !== m[1]) return false;
  for (const m of rest.matchAll(/\.([\w-]+)/g)) {
    if (!String(el.className || '').split(/\s+/).includes(m[1])) return false;
  }
  for (const body of attrs) {
    const parsed = /^([\w:-]+)\s*(?:([*^$]?=)\s*(?:"([^"]*)"|'([^']*)'|([^\]]*)))?$/.exec(body.trim());
    if (!parsed) return false;
    const name = parsed[1];
    const op = parsed[2];
    const value = parsed[3] !== undefined ? parsed[3] : (parsed[4] !== undefined ? parsed[4] : (parsed[5] !== undefined ? parsed[5] : ''));
    const actual = el.getAttribute(name);
    if (op === undefined) {
      if (actual === null) return false;
    } else {
      if (actual === null) return false;
      if (op === '=' && actual !== value) return false;
      if (op === '*=' && !actual.includes(value)) return false;
      if (op === '^=' && !actual.startsWith(value)) return false;
      if (op === '$=' && !actual.endsWith(value)) return false;
    }
  }
  return true;
}

class FakeElement {
  constructor(tag, attrs = {}) {
    this.nodeType = 1;
    this.tagName = String(tag).toUpperCase();
    this._attrs = { ...attrs };
    this._listeners = [];
    this.children = [];
    this.parentElement = null;
    this.textContent = '';
    this.value = Object.prototype.hasOwnProperty.call(attrs, 'value') ? attrs.value : '';
    this.isContentEditable = Object.prototype.hasOwnProperty.call(attrs, 'contenteditable')
      && String(attrs.contenteditable) !== 'false';
  }
  get id() { return this._attrs.id || ''; }
  get className() { return this._attrs.class || ''; }
  get innerText() { return this.textContent; }
  get type() {
    if (Object.prototype.hasOwnProperty.call(this._attrs, 'type')) return this._attrs.type;
    return this.tagName === 'INPUT' ? 'text' : '';
  }
  getAttribute(name) { return Object.prototype.hasOwnProperty.call(this._attrs, name) ? this._attrs[name] : null; }
  hasAttribute(name) { return Object.prototype.hasOwnProperty.call(this._attrs, name); }
  setAttribute(name, value) { this._attrs[name] = String(value); }
  appendChild(child) {
    if (child && typeof child === 'object') {
      child.parentElement = this;
      this.children.push(child);
    }
    return child;
  }
  append(...items) {
    for (const item of items) {
      if (typeof item === 'string') this.textContent += item;
      else this.appendChild(item);
    }
  }
  contains(node) {
    for (let n = node; n; n = n.parentElement) if (n === this) return true;
    return false;
  }
  matches(selector) {
    return String(selector).split(',').some((part) => matchCompound(this, part));
  }
  closest(selector) {
    for (let n = this; n; n = n.parentElement) if (n.matches(selector)) return n;
    return null;
  }
  querySelector(selector) {
    for (const child of this.children) {
      if (child.matches(selector)) return child;
      const found = child.querySelector(selector);
      if (found) return found;
    }
    return null;
  }
  querySelectorAll(selector) {
    const out = [];
    for (const child of this.children) {
      if (child.matches(selector)) out.push(child);
      out.push(...child.querySelectorAll(selector));
    }
    return out;
  }
  addEventListener(type, handler, options) {
    const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
    this._listeners.push({ type, handler, capture });
  }
  removeEventListener(type, handler, options) {
    const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
    this._listeners = this._listeners.filter((item) => !(item.type === type && item.handler === handler && item.capture === capture));
  }
  getBoundingClientRect() {
    return { x: 0, y: 0, top: 0, left: 0, right: 100, bottom: 20, width: 100, height: 20 };
  }
}

class FakeDocument {
  constructor() {
    this._listeners = [];
    this.documentElement = new FakeElement('html');
    this.body = new FakeElement('body');
    this.documentElement.appendChild(this.body);
  }
  addEventListener(type, handler, options) {
    const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
    this._listeners.push({ type, handler, capture });
  }
  removeEventListener(type, handler, options) {
    const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
    this._listeners = this._listeners.filter((item) => !(item.type === type && item.handler === handler && item.capture === capture));
  }
  querySelector(selector) { return this.documentElement.querySelector(selector); }
  querySelectorAll(selector) { return this.documentElement.querySelectorAll(selector); }
  getElementById(id) { return this.querySelector('#' + id); }
}

class FakeMutationObserver {
  constructor(callback) { this.callback = callback; }
  observe() {}
  disconnect() {}
  takeRecords() { return []; }
}

class FakeEvent {
  constructor(type, init = {}) {
    this.type = type;
    this.bubbles = init.bubbles !== false;
    this.cancelable = init.cancelable !== false;
    this.defaultPrevented = false;
    this.target = null;
    this.currentTarget = null;
    Object.assign(this, init);
  }
  preventDefault() { this.defaultPrevented = true; }
  composedPath() {
    const path = [];
    for (let n = this.target; n; n = n.parentElement) path.push(n);
    return path;
  }
}

function createWindow() {
  const win = {
    _listeners: [],
    top: null,
    addEventListener(type, handler, options) {
      const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
      this._listeners.push({ type, handler, capture });
    },
    removeEventListener(type, handler, options) {
      const capture = typeof options === 'boolean' ? options : !!(options && options.capture);
      this._listeners = this._listeners.filter((item) => !(item.type === type && item.handler === handler && item.capture === capture));
    },
    postMessage() {},
    open() {},
  };
  win.top = win;
  return win;
}

const VOID_TAGS = new Set(['input', 'br', 'img', 'meta', 'link', 'hr', 'area', 'base', 'col', 'embed', 'source', 'track', 'wbr']);

function decodeEntities(text) {
  return String(text)
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .replace(/&amp;/g, '&');
}

/** 极简 HTML 解析：足够解析 fixtures 里的静态标记（无注释/脚本）。 */
function parseMarkup(root, html) {
  const stack = [root];
  let index = 0;
  while (index < html.length) {
    const lt = html.indexOf('<', index);
    if (lt < 0) {
      stack[stack.length - 1].textContent += decodeEntities(html.slice(index));
      break;
    }
    if (lt > index) stack[stack.length - 1].textContent += decodeEntities(html.slice(index, lt));
    const gt = html.indexOf('>', lt);
    if (gt < 0) break;
    const raw = html.slice(lt + 1, gt).trim();
    index = gt + 1;
    if (!raw) continue;
    if (raw.startsWith('/')) {
      if (stack.length > 1) stack.pop();
      continue;
    }
    const selfClosing = raw.endsWith('/');
    const token = selfClosing ? raw.slice(0, -1).trim() : raw;
    const space = token.search(/\s/);
    const tag = (space < 0 ? token : token.slice(0, space)).toLowerCase();
    const attrText = space < 0 ? '' : token.slice(space + 1);
    const attrs = {};
    const attrRe = /([\w:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?/g;
    let match;
    while ((match = attrRe.exec(attrText))) {
      attrs[match[1]] = match[2] !== undefined ? match[2] : (match[3] !== undefined ? match[3] : (match[4] !== undefined ? match[4] : ''));
    }
    const el = new FakeElement(tag, attrs);
    stack[stack.length - 1].appendChild(el);
    if (!VOID_TAGS.has(tag) && !selfClosing) stack.push(el);
  }
}

/** 假事件总线：document 捕获监听先于目标/祖先冒泡监听（与真实浏览器一致）。 */
function createDispatcher(win, doc) {
  return (target, event) => {
    event.target = target;
    event.currentTarget = doc;
    for (const listener of doc._listeners) {
      if (listener.type === event.type && listener.capture) listener.handler.call(doc, event);
    }
    for (const listener of win._listeners) {
      if (listener.type === event.type && listener.capture) listener.handler.call(win, event);
    }
    let node = target;
    while (node) {
      for (const listener of node._listeners || []) {
        if (listener.type === event.type && !listener.capture) listener.handler.call(node, event);
      }
      node = node.parentElement;
    }
    for (const listener of doc._listeners) {
      if (listener.type === event.type && !listener.capture) listener.handler.call(doc, event);
    }
    for (const listener of win._listeners) {
      if (listener.type === event.type && !listener.capture) listener.handler.call(win, event);
    }
    return event;
  };
}

function createEnvironment() {
  const win = createWindow();
  const doc = new FakeDocument();
  const root = new FakeElement('div', { id: 'fixture' });
  doc.body.appendChild(root);
  const location = { href: 'https://a.test/form' };
  const history = { pushState() {}, replaceState() {} };
  return { win, doc, root, location, history, dispatch: createDispatcher(win, doc) };
}

// ---------------------------------------------------------------------------
// 加载真实录制器（不启动浏览器）
// ---------------------------------------------------------------------------

function createChrome(messages) {
  return {
    runtime: {
      lastError: undefined,
      onMessage: { addListener() {} },
      connect() {
        return { postMessage() {}, onDisconnect: { addListener() {} }, disconnect() {} };
      },
      sendMessage(message, callback) {
        if (message && message.type === 'bb.record.status') {
          if (typeof callback === 'function') callback({ active: false });
          return undefined;
        }
        if (message && message.type === 'bb.ops.event') messages.push(message);
        if (typeof callback === 'function') callback({ ok: true });
        return undefined;
      },
    },
  };
}

const fakeComputedStyle = () => ({ display: 'block', visibility: 'visible', pointerEvents: 'auto' });

function loadContentRecorder(env) {
  const messages = [];
  const chrome = createChrome(messages);
  const factory = new Function(
    'window', 'document', 'location', 'history', 'chrome', 'MutationObserver', 'getComputedStyle', 'performance',
    CONTENT_SOURCE,
  );
  factory(env.win, env.doc, env.location, env.history, chrome, FakeMutationObserver, fakeComputedStyle, performance);
  const controller = env.win.__bb_record_capture;
  assert.equal(typeof controller.start, 'function', 'content recorder 未挂载 start');
  return {
    kind: 'content',
    messages,
    start: () => controller.start({ documentId: 'doc-autocomplete' }),
    stop: () => controller.stop(),
  };
}

function loadInjectedRecorder(env) {
  const messages = [];
  const chrome = createChrome(messages);
  const factory = new Function(
    'window', 'document', 'location', 'history', 'chrome', 'MutationObserver', 'getComputedStyle', 'performance',
    OPS_RECORDER_SOURCE + '\nreturn recorderFunc;',
  );
  const recorderFunc = factory(env.win, env.doc, env.location, env.history, chrome, FakeMutationObserver, fakeComputedStyle, performance);
  const result = recorderFunc();
  assert.equal(result.active, true, '注入式 recorder 未启动');
  assert.equal(typeof env.win.__bb_ops.stop, 'function', '注入式 recorder 未挂载 stop');
  return {
    kind: 'injected',
    messages,
    start: () => {},
    stop: () => env.win.__bb_ops.stop(),
  };
}

function eventsFrom(messages) {
  return messages
    .filter((message) => message && message.type === 'bb.ops.event')
    .map(({ type, ...event }) => event);
}

/** 执行一份场景表里的动作；与真实浏览器夹具的动作语义一致。 */
function applyAction(env, ctx, action) {
  const { field, go, options } = ctx;
  const dispatch = env.dispatch;
  switch (action.type) {
    case 'clickField': {
      dispatch(field, new FakeEvent('focusin', { bubbles: true }));
      dispatch(field, new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      break;
    }
    case 'type': {
      for (const char of String(action.text || '')) {
        field.value = String(field.value || '') + char;
        dispatch(field, new FakeEvent('input', { bubbles: true }));
      }
      break;
    }
    case 'mousedownOption': {
      const option = options[action.index];
      const event = dispatch(option, new FakeEvent('mousedown', { bubbles: true, cancelable: true, button: 0 }));
      // 模拟浏览器默认行为：mousedown 未被 preventDefault 时焦点从输入框移走。
      if (!event.defaultPrevented) dispatch(field, new FakeEvent('focusout', { bubbles: true }));
      break;
    }
    case 'clickOption': {
      dispatch(options[action.index], new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      break;
    }
    case 'key': {
      const mods = new Set(action.modifiers || []);
      dispatch(field, new FakeEvent('keydown', {
        bubbles: true,
        cancelable: true,
        key: action.key,
        altKey: mods.has('alt'),
        ctrlKey: mods.has('ctrl'),
        metaKey: mods.has('meta'),
        shiftKey: mods.has('shift'),
      }));
      break;
    }
    case 'tab': {
      dispatch(field, new FakeEvent('keydown', { bubbles: true, cancelable: true, key: 'Tab' }));
      if (action.changed) dispatch(field, new FakeEvent('change', { bubbles: true }));
      dispatch(field, new FakeEvent('focusout', { bubbles: true }));
      break;
    }
    case 'clickGo': {
      dispatch(go, new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      break;
    }
    default:
      throw new Error('未知动作：' + action.type);
  }
}

async function runScenario(loader, scenario) {
  const env = createEnvironment();
  parseMarkup(env.root, scenario.markup);
  const ctx = fixtureContext(env.root);
  assert.ok(ctx.field, scenario.name + '：缺少 #field');
  assert.ok(ctx.go, scenario.name + '：缺少 #go');
  scenario.setup(ctx);
  const recorder = loader(env);
  recorder.start();
  try {
    for (const action of scenario.actions) applyAction(env, ctx, action);
  } finally {
    recorder.stop();
  }
  return { events: eventsFrom(recorder.messages), messages: recorder.messages };
}

function recordStepView(events) {
  return events.map((event, index) => {
    const step = buildRecordStep(event, { seq: event.seq, index, frameId: 0, documentId: 'doc-autocomplete' });
    assert.ok(step, '事件未生成 recordStep：' + JSON.stringify(event));
    if (step.method === 'fill') {
      const value = step.params && step.params.value !== undefined ? step.params.value : event.value;
      return ['fill', value, step.commit || 'blur'];
    }
    if (step.method === 'press') return ['press', step.params && step.params.key];
    if (step.method === 'click') return ['click', event.name || event.text || event.selector || ''];
    return [step.method];
  });
}

function traceView(events) {
  const trace = buildTraceV3({
    url: 'https://a.test/form',
    startedAt: 1700000000000,
    endedAt: 1700000001000,
    events,
  });
  return trace.steps.map((step) => (
    step.op === 'fill'
      ? ['fill', step.value]
      : (step.op === 'press' ? ['press', step.key] : [step.op, step.target && step.target.name])
  ));
}

// ---------------------------------------------------------------------------
// 1) 录制器场景：content/record-capture.js 与注入式 recorder 都要满足
// ---------------------------------------------------------------------------

for (const [kind, loader] of [['content', loadContentRecorder], ['injected', loadInjectedRecorder]]) {
  test(`录制器（${kind}）：autocomplete/combobox 选值 8 类场景 + 边界场景`, async () => {
    for (const scenario of RECORD_AUTOCOMPLETE_SCENARIOS) {
      const { events, messages } = await runScenario(loader, scenario);
      // 信封 type 必须始终是 bb.ops.event：input 事件的控件类型放在 inputType（否则 bridge 不路由）。
      for (const message of messages) {
        assert.equal(message.type, 'bb.ops.event', `${kind} / ${scenario.name}：信封 type 被覆盖 ` + JSON.stringify(message));
      }
      for (const message of messages.filter((item) => item.kind === 'input')) {
        assert.equal(typeof message.inputType, 'string', `${kind} / ${scenario.name}：input 事件缺 inputType`);
      }
      const actual = recordedSteps(events);
      assert.deepEqual(actual, scenario.expected, `${kind} / ${scenario.name}：` + describeSteps(actual, scenario.expected));
      const seqs = events.map((event) => event.seq);
      for (let i = 1; i < seqs.length; i += 1) {
        assert.ok(seqs[i] > seqs[i - 1], `${kind} / ${scenario.name}：seq 未严格递增 ${JSON.stringify(seqs)}`);
      }
      for (const event of events.filter((item) => item.kind === 'input')) {
        assert.ok(['blur', 'enter', 'suggestion'].includes(event.commit), `${kind} / ${scenario.name}：fill 缺 commit`);
        assert.equal(typeof event.value, 'string', `${kind} / ${scenario.name}：fill 缺 value`);
      }
      const steps = recordStepView(events);
      assert.deepEqual(steps, scenario.expected, `${kind} / ${scenario.name}：recordStep 与原始步骤不一致 ` + describeSteps(steps, scenario.expected));
      const traceSteps = traceView(events);
      const expectedTrace = traceStepsFromExpected(scenario.expected);
      assert.deepEqual(traceSteps, expectedTrace, `${kind} / ${scenario.name}：trace-v3 步骤不一致 ` + describeSteps(traceSteps, expectedTrace));
    }
  });
}

test('选项 click 被抑制时不会出现在任何步骤里；chip 场景则保留选项 click', async () => {
  const clickScenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes('页面 click handler'));
  const chipScenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes('变成 chip 并清空 field'));
  const { events: clickEvents } = await runScenario(loadContentRecorder, clickScenario);
  assert.equal(clickEvents.filter((event) => event.kind === 'click').length, 1, '选中写回时只应剩 Search 一次 click');
  assert.equal(clickEvents.find((event) => event.kind === 'click').name, 'Search');
  const { events: chipEvents } = await runScenario(loadContentRecorder, chipScenario);
  const chipClicks = chipEvents.filter((event) => event.kind === 'click').map((event) => event.name);
  assert.deepEqual(chipClicks, ['New York', 'Search'], 'chip 场景应补记选项 click');
});

test('信封修复后非文本控件不产出 fill：select 仍记 select、checkbox 仍记 click', async () => {
  for (const [kind, loader] of [['content', loadContentRecorder], ['injected', loadInjectedRecorder]]) {
    const env = createEnvironment();
    parseMarkup(
      env.root,
      '<select id="sel"><option>One</option><option>Two</option></select>'
        + '<input id="cb" type="checkbox"><button id="go" type="button">Search</button>',
    );
    const sel = env.root.querySelector('#sel');
    const cb = env.root.querySelector('#cb');
    const go = env.root.querySelector('#go');
    const recorder = loader(env);
    recorder.start();
    try {
      sel.value = 'Two';
      env.dispatch(sel, new FakeEvent('input', { bubbles: true }));
      env.dispatch(sel, new FakeEvent('change', { bubbles: true }));
      cb.value = 'on';
      env.dispatch(cb, new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      env.dispatch(cb, new FakeEvent('input', { bubbles: true }));
      env.dispatch(cb, new FakeEvent('change', { bubbles: true }));
      env.dispatch(go, new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
    } finally {
      recorder.stop();
    }
    const events = eventsFrom(recorder.messages);
    assert.equal(events.filter((event) => event.kind === 'input').length, 0, kind + '：非文本控件不应产出 fill');
    assert.equal(events.filter((event) => event.kind === 'select').length, 1, kind + '：select 应记 1 条');
    const clickNames = events.filter((event) => event.kind === 'click').map((event) => event.selector);
    assert.deepEqual(clickNames, ['#cb', '#go'], kind + '：checkbox 与按钮仍按 click 记录');
    for (const message of recorder.messages) assert.equal(message.type, 'bb.ops.event', kind + '：信封 type');
  }
});

test('点击输入框本身不再单独记 click；普通输入只在提交时产出 1 条 fill', async () => {
  const scenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes('普通输入后点击按钮'));
  const { events } = await runScenario(loadContentRecorder, scenario);
  assert.equal(events.filter((event) => event.kind === 'click').length, 1);
  assert.equal(events.filter((event) => event.kind === 'input').length, 1);
  assert.equal(events[0].kind, 'input');
  assert.equal(events[0].value, 'hello');
});

test('Enter 延迟提交：没有后续步骤时由 0ms 定时器落库（不依赖 stop）', async () => {
  const scenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes('Enter 选中高亮选项'));
  const env = createEnvironment();
  parseMarkup(env.root, scenario.markup);
  const ctx = fixtureContext(env.root);
  scenario.setup(ctx);
  const recorder = loadContentRecorder(env);
  recorder.start();
  try {
    // 去掉最后的 clickGo：Enter 之后没有别的步骤，只能靠延迟提交定时器。
    for (const action of scenario.actions.slice(0, -1)) applyAction(env, ctx, action);
    await new Promise((resolve) => setTimeout(resolve, 20));
    assert.deepEqual(
      recordedSteps(eventsFrom(recorder.messages)),
      [['fill', 'New York Mills', 'enter'], ['press', 'Enter']],
      '定时器应把 Enter 选中的最终值作为 fill 落库，并在其后记录 press',
    );
    assert.ok(recorder.messages.every((message) => message.type === 'bb.ops.event'), '信封 type 必须是 bb.ops.event');
  } finally {
    recorder.stop();
  }
  assert.deepEqual(recordedSteps(eventsFrom(recorder.messages)), [['fill', 'New York Mills', 'enter'], ['press', 'Enter']], 'stop 不应重复提交');
});

// ---------------------------------------------------------------------------
// 1b) 键盘 press：Enter / Escape、顺序、修饰键、忽略规则（content 与注入式两路）
// ---------------------------------------------------------------------------

function scenarioNamed(needle) {
  const scenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes(needle));
  assert.ok(scenario, '找不到场景：' + needle);
  return scenario;
}

test('Enter 选值：fill(最终值, commit=enter) → press Enter → click；Tab 选中仍不产生 press', async () => {
  for (const [kind, loader] of [['content', loadContentRecorder], ['injected', loadInjectedRecorder]]) {
    const enter = await runScenario(loader, scenarioNamed('Enter 选中高亮选项'));
    assert.deepEqual(
      recordedSteps(enter.events),
      [['fill', 'New York Mills', 'enter'], ['press', 'Enter'], ['click', 'Search']],
      kind + '：Enter 选值顺序应为 fill → press → click',
    );
    assert.deepEqual(enter.events.map((event) => event.kind), ['input', 'press', 'click'], kind + '：事件顺序');
    const fill = enter.events[0];
    const press = enter.events[1];
    assert.equal(fill.value, 'New York Mills', kind + '：fill 取页面写入的最终值');
    assert.equal(fill.commit, 'enter', kind + '：fill 提交方式为 enter');
    assert.equal(press.key, 'Enter', kind + '：press 记录 Enter');
    assert.ok(fill.seq < press.seq, kind + '：fill 必须先于 press 入队并分配 seq');

    const tab = await runScenario(loader, scenarioNamed('Tab 选中高亮选项'));
    assert.deepEqual(
      recordedSteps(tab.events),
      [['fill', 'New York Mills', 'blur'], ['click', 'Search']],
      kind + '：Tab 选中只产生 fill(commit=blur)，不产生 press',
    );
    assert.equal(tab.events.filter((event) => event.kind === 'press').length, 0, kind + '：Tab 不应记录 press');
  }
});

test('press 原始事件：Enter 带 expects_navigation 与目标字段，Escape 带 target/modifiers，不记录字段值', async () => {
  for (const [kind, loader] of [['content', loadContentRecorder], ['injected', loadInjectedRecorder]]) {
    const enter = await runScenario(loader, scenarioNamed('普通输入框按 Enter'));
    const enterPress = enter.events.find((event) => event.kind === 'press');
    assert.ok(enterPress, kind + '：普通输入框 Enter 应记录 press');
    assert.equal(enterPress.key, 'Enter');
    assert.equal(enterPress.expects_navigation, true, kind + '：Enter 标记 expects_navigation');
    assert.equal(enterPress.selector, '#field');
    assert.equal(enterPress.name, 'City');
    assert.equal(enterPress.tag, 'input');
    assert.equal(Object.prototype.hasOwnProperty.call(enterPress, 'modifiers'), false, kind + '：无修饰键时不产出 modifiers');
    assert.equal(Object.prototype.hasOwnProperty.call(enterPress, 'text'), false, kind + '：输入控件不记录文本/值');
    assert.equal(JSON.stringify(enterPress).includes('hello'), false, kind + '：press 不应带出字段值');
    const fill = enter.events.find((event) => event.kind === 'input');
    assert.ok(fill && fill.seq < enterPress.seq, kind + '：普通 Enter 的 fill 在 press 之前');

    const esc = await runScenario(loader, scenarioNamed('Escape 记录 press'));
    const escPress = esc.events.find((event) => event.kind === 'press');
    assert.ok(escPress, kind + '：Escape 应记录 press');
    assert.equal(escPress.key, 'Escape');
    assert.equal(escPress.selector, '#field');
    assert.equal(escPress.name, 'City');
    assert.equal(Object.prototype.hasOwnProperty.call(escPress, 'expects_navigation'), false, kind + '：Escape 不标记导航');
    assert.equal(Object.prototype.hasOwnProperty.call(escPress, 'modifiers'), false);
    assert.deepEqual(recordedSteps(esc.events), [['press', 'Escape'], ['fill', 'draft', 'blur'], ['click', 'Search']],
      kind + '：Escape 只补 press，填写会话仍按失焦/点击语义提交');
    const escFill = esc.events.find((event) => event.kind === 'input');
    assert.ok(escPress.seq < escFill.seq, kind + '：Escape 不提交 fill，fill 仍晚于 press');

    const ctrlEnter = await runScenario(loader, scenarioNamed('Ctrl+Enter'));
    const ctrlPress = ctrlEnter.events.find((event) => event.kind === 'press');
    assert.ok(ctrlPress, kind + '：Ctrl+Enter 应记录 press');
    assert.deepEqual(ctrlPress.modifiers, ['ctrl'], kind + '：modifiers 只在非空时出现且只含实际按键');
    assert.equal(ctrlPress.expects_navigation, true);
    assert.deepEqual(recordedSteps(ctrlEnter.events), [['fill', 'go', 'enter'], ['press', 'Enter'], ['click', 'Search']]);

    const shiftEsc = await runScenario(loader, {
      name: 'Shift+Escape 临时场景',
      markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
      setup: () => {},
      actions: [
        { type: 'clickField' },
        { type: 'type', text: 'draft' },
        { type: 'key', key: 'Escape', modifiers: ['shift'] },
        { type: 'clickGo' },
      ],
    });
    const shiftPress = shiftEsc.events.find((event) => event.kind === 'press');
    assert.ok(shiftPress, kind + '：Shift+Escape 应记录 press');
    assert.deepEqual(shiftPress.modifiers, ['shift'], kind + '：Escape 也保留实际按下的修饰键');
    assert.equal(Object.prototype.hasOwnProperty.call(shiftPress, 'expects_navigation'), false);
    assert.deepEqual(recordedSteps(shiftEsc.events), [['press', 'Escape'], ['fill', 'draft', 'blur'], ['click', 'Search']]);
  }
});

test('press 忽略规则：Tab/方向键/单字符/剪贴板组合键不记录；overlay 内事件被忽略', async () => {
  for (const [kind, loader] of [['content', loadContentRecorder], ['injected', loadInjectedRecorder]]) {
    const ignored = await runScenario(loader, scenarioNamed('Tab、方向键、单字符与剪贴板组合键'));
    assert.equal(ignored.events.filter((event) => event.kind === 'press').length, 0, kind + '：非 Enter/Escape 按键不应记录');
    assert.deepEqual(recordedSteps(ignored.events), [['fill', 'x', 'blur'], ['click', 'Search']], kind + '：填写与点击语义不变');

    const overlay = await runScenario(loader, scenarioNamed('overlay/扩展 UI'));
    assert.equal(overlay.events.filter((event) => event.kind === 'press').length, 0, kind + '：overlay 内按键必须忽略');
    assert.equal(overlay.events.filter((event) => event.kind === 'input').length, 0, kind + '：overlay 内输入/点击必须忽略');
    assert.deepEqual(recordedSteps(overlay.events), [['click', 'Search']], kind + '：overlay 外点击仍正常记录');
  }
});

test('无填写会话时 Enter/Escape 只记 press：目标按钮，不产出 fill', async () => {
  for (const [kind, loader] of [['content', loadContentRecorder], ['injected', loadInjectedRecorder]]) {
    const env = createEnvironment();
    parseMarkup(env.root, '<button id="go" type="button">Search</button>');
    const go = env.root.querySelector('#go');
    const recorder = loader(env);
    recorder.start();
    try {
      env.dispatch(go, new FakeEvent('click', { bubbles: true, cancelable: true, button: 0 }));
      env.dispatch(go, new FakeEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter' }));
      env.dispatch(go, new FakeEvent('keydown', { bubbles: true, cancelable: true, key: 'Escape' }));
    } finally {
      recorder.stop();
    }
    const events = eventsFrom(recorder.messages);
    assert.deepEqual(recordedSteps(events), [['click', 'Search'], ['press', 'Enter'], ['press', 'Escape']], kind + '：按钮上只有 press，没有 fill');
    assert.equal(events.filter((event) => event.kind === 'input').length, 0, kind + '：无填写会话不产出 fill');
    const [enter, escape] = events.filter((event) => event.kind === 'press');
    assert.equal(enter.selector, '#go');
    assert.equal(enter.tag, 'button');
    assert.equal(enter.name, 'Search');
    assert.equal(enter.expects_navigation, true, kind + '：Enter 标记可能导航');
    assert.equal(escape.key, 'Escape');
    assert.equal(escape.selector, '#go');
    assert.equal(Object.prototype.hasOwnProperty.call(escape, 'expects_navigation'), false);
  }
});

// ---------------------------------------------------------------------------
// 2) 规范化层：fill 的 commit 只在新事件上出现，旧事件形状不变
// ---------------------------------------------------------------------------

test('record-steps：input 的 commit 进入 fill step 与 recipe；旧事件不产生 commit 字段', () => {
  const suggestion = buildRecordStep(
    { documentId: 'd', kind: 'input', seq: 1, selector: '#city', value: 'New York', commit: 'suggestion' },
    { seq: 1 },
  );
  assert.equal(suggestion.method, 'fill');
  assert.equal(suggestion.params.value, 'New York');
  assert.equal(suggestion.commit, 'suggestion');

  const enter = classifyRecordEvent({ kind: 'input', selector: '#city', value: 'New York', commit: 'enter' });
  assert.equal(enter.commit, 'enter');
  const blur = classifyRecordEvent({ kind: 'input', selector: '#city', value: 'x', commit: 'blur' });
  assert.equal(blur.commit, 'blur');

  // 非法 commit 被忽略
  const invalid = buildRecordStep({ kind: 'input', seq: 2, selector: '#city', value: 'x', commit: 'bogus' }, { seq: 2 });
  assert.equal(Object.prototype.hasOwnProperty.call(invalid, 'commit'), false);
  // 旧事件（无 commit）step 形状保持 v2
  const legacy = buildRecordStep({ kind: 'input', seq: 3, selector: '#city', value: 'x' }, { seq: 3 });
  assert.equal(Object.prototype.hasOwnProperty.call(legacy, 'commit'), false);

  const recipe = toRecipeSteps([suggestion, legacy]);
  assert.equal(recipe[0].commit, 'suggestion');
  assert.equal(Object.prototype.hasOwnProperty.call(recipe[1], 'commit'), false);

  // 真实录制事件把控件类型放在 inputType（信封 type 是 bb.ops.event）；密码字段仍走人工补值。
  const typedPassword = buildRecordStep(
    { kind: 'input', seq: 4, selector: '#pwd', value: 'new-password-value', inputType: 'password' },
    { seq: 4 },
  );
  assert.ok(typedPassword.humanGate, 'inputType=password 应触发人工补值');
  assert.equal(typedPassword.risk, 'human_gate');
});

test('record-merge：两路 fill 合并时保留信息量更大的 commit，并同步 recordStep', () => {
  const at = 1_700_000_000_000;
  const make = (seq, commit, source) => {
    const event = {
      kind: 'input',
      documentId: 'doc-merge',
      seq,
      ts: at + seq,
      selector: '#city',
      name: 'City',
      value: 'New York',
      commit,
      source,
    };
    event.recordStep = buildRecordStep(event, { seq, index: 0, documentId: 'doc-merge' });
    return event;
  };
  const blurFirst = mergeEventPair(make(1, 'blur', 'injected'), make(2, 'suggestion', 'content'), { now: at + 5, windowMs: 60 });
  assert.equal(blurFirst.event.commit, 'suggestion');
  assert.equal(blurFirst.event.recordStep.commit, 'suggestion');
  assert.equal(blurFirst.event.recordStep.params.value, 'New York');

  const suggestionFirst = mergeEventPair(make(1, 'suggestion', 'content'), make(2, 'blur', 'injected'), { now: at + 5, windowMs: 60 });
  assert.equal(suggestionFirst.event.commit, 'suggestion');
  assert.equal(suggestionFirst.event.recordStep.commit, 'suggestion');

  const enterVsSuggestion = mergeEventPair(make(1, 'enter', 'content'), make(2, 'suggestion', 'injected'), { now: at + 5, windowMs: 60 });
  assert.equal(enterVsSuggestion.event.commit, 'suggestion', 'suggestion 比 enter 更具体');
});

test('record-merge：严格重复的 suggestion fill 合并后仍保留最终值与 commit', () => {
  const at = 1_700_000_000_000;
  const base = {
    kind: 'input',
    documentId: 'doc-dup-fill',
    selector: '#city',
    name: 'City',
    value: 'New York',
    ts: at,
  };
  const first = { ...base, seq: 1, commit: 'suggestion', source: 'content' };
  first.recordStep = buildRecordStep(first, { seq: 1, index: 0, documentId: 'doc-dup-fill' });
  const second = { ...base, seq: 1, commit: 'blur', source: 'injected', observation: '合并来的观察' };
  second.recordStep = buildRecordStep(second, { seq: 1, index: 1, documentId: 'doc-dup-fill' });
  const result = dedupeEventList([first, second], { windowMs: 60, now: at + 5 });
  assert.equal(result.stats.dropped, 1, '严格重复应丢弃后到者');
  assert.equal(result.events.length, 1);
  assert.equal(result.events[0].commit, 'suggestion');
  assert.equal(result.events[0].recordStep.params.value, 'New York');
  assert.equal(result.events[0].recordStep.commit, 'suggestion');
});

// ---------------------------------------------------------------------------
// 3) 端到端：真实录制事件 → Trace v3（record export 的消费方）
// ---------------------------------------------------------------------------

test('buildTraceV3：autocomplete 写回场景产出 fill(最终值) → click(Search)，无选项 click', async () => {
  const scenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes('页面 click handler'));
  const { events } = await runScenario(loadContentRecorder, scenario);
  const trace = buildTraceV3({ url: 'https://a.test/form', events, startedAt: 1700000000000, endedAt: 1700000001000 });
  assert.deepEqual(
    trace.steps.map((step) => (step.op === 'fill' ? ['fill', step.value] : [step.op, step.target.name])),
    [['fill', 'New York'], ['click', 'Search']],
  );
  const fill = trace.steps[0];
  assert.equal(fill.target.name, 'City', 'fill 目标应是字段名');
  assert.equal(fill.value, 'New York', 'fill 必须带页面写入的最终值');
  assert.equal(fill.redacted, false);
  // trace 导出保留 suggestion（autocomplete 选值），不再归一成 blur。
  assert.equal(fill.commit, 'suggestion');
});

test('buildTraceV3：chip 场景产出 fill(用户输入) → click(选项) → click(Search)', async () => {
  const scenario = RECORD_AUTOCOMPLETE_SCENARIOS.find((item) => item.name.includes('变成 chip 并清空 field'));
  const { events } = await runScenario(loadContentRecorder, scenario);
  const trace = buildTraceV3({ url: 'https://a.test/form', events, startedAt: 1700000000000, endedAt: 1700000001000 });
  assert.deepEqual(
    trace.steps.map((step) => (step.op === 'fill' ? ['fill', step.value] : [step.op, step.target.name])),
    [['fill', 'new'], ['click', 'New York'], ['click', 'Search']],
  );
});
