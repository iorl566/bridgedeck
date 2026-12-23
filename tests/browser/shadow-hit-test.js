// 真实 Chromium DOM 夹具：
// click/hover/drag 不能把 web-component 控件（shadow / slotted，如 Web Component 自定义按钮）误判遮挡；
// 同时真实覆盖层仍必须 blocked。
//
// 关键场景：VOM walk 会进入 open shadow root，给组件内层 <button> 发 @eN ref；它的中心常被
// slotted 文本（light DOM）占据。旧 hitTestNode 只判 el.contains(hit)/hit.contains(el)，
// 对 slotted 内容返回 blocked → trusted click/hover 抛 E_OCCLUDED、VOM clickable=false。
// 成功 title = SHADOW_HIT_OK:<断言数>；失败 = SHADOW_HIT_FAIL:<信息>。
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let passed = 0;
function fail(message) { throw new Error(message); }
function expect(value, message) {
  if (!value) fail(message);
  passed += 1;
}

class XButton extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:100%;height:100%}button{width:100%;height:100%;display:flex;align-items:center;justify-content:center;gap:6px;border:1px solid #777;background:#eee;font:inherit}</style><button part="base"><slot></slot></button>';
  }
}
class XIcon extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:14px;height:14px;background:#333;flex:0 0 auto}</style><span part="icon" style="display:block;width:100%;height:100%"></span>';
  }
}
class XIconButton extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:100%;height:100%}button{width:100%;height:100%;display:flex;align-items:center;justify-content:center;gap:6px;border:1px solid #777;background:#eee;font:inherit}</style><button part="base"><x-icon></x-icon><slot></slot></button>';
  }
}
class XNested extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:100%;height:100%}</style><div style="width:100%;height:100%;display:flex;align-items:center;justify-content:center;border:1px solid #777"><x-button><slot></slot></x-button></div>';
  }
}
class XCard extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:100%;height:100%}</style><div style="width:100%;height:100%;display:flex;align-items:center;justify-content:center;border:1px solid #777;background:#fafafa"><slot></slot></div>';
  }
}
class XField extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:100%;height:100%}div,input{width:100%;height:100%;box-sizing:border-box}input{border:1px solid #888;padding:0 6px}</style><div><input id="shadow-input" type="text" value="old"></div>';
  }
}
class XShadowOnly extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:inline-block;width:100%;height:100%}button{width:100%;height:100%}</style><button id="only-btn" type="button">Only</button>';
  }
}
class XOverlay extends HTMLElement {
  constructor() {
    super();
    const root = this.attachShadow({ mode: 'open' });
    root.innerHTML = '<style>:host{display:block;width:100%;height:100%}</style><div style="width:100%;height:100%;background:rgba(0,0,0,.55)"></div>';
  }
}
for (const [name, ctor] of [['x-button', XButton], ['x-icon', XIcon], ['x-icon-button', XIconButton], ['x-nested', XNested], ['x-card', XCard], ['x-field', XField], ['x-shadow-only', XShadowOnly], ['x-overlay', XOverlay]]) {
  if (!customElements.get(name)) customElements.define(name, ctor);
}
for (const name of ['x-button', 'x-icon', 'x-icon-button', 'x-nested', 'x-card', 'x-field', 'x-shadow-only', 'x-overlay']) {
  await customElements.whenDefined(name);
}

for (let index = 0; index < 200; index += 1) {
  if (globalThis.__BB_PAGE__ && typeof globalThis.__BB_PAGE__.handle === 'function') break;
  await sleep(20);
}
if (!globalThis.__BB_PAGE__ || typeof globalThis.__BB_PAGE__.handle !== 'function') fail('page-lib 未加载');

async function call(name, args) {
  const reply = await globalThis.__BB_PAGE__.handle(name, args || {});
  if (!reply || reply.ok !== true) {
    throw new Error(name + ' 失败：' + JSON.stringify((reply && reply.error) || reply));
  }
  return reply.result;
}

const ALLOWED = new Set(['self', 'descendant', 'ancestor']);
const centerOf = (el) => {
  const rect = el.getBoundingClientRect();
  return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
};

async function main() {
  await sleep(60);

  // ---------- 1) 轻 DOM / shadow host / slotted 控件：命中必须归属目标，不能 blocked ----------
  const hitCases = [
    ['#plain-btn', ['self']],
    ['#host-plain', ['self', 'descendant', 'ancestor']],
    ['#slotted-label', ['self']],
    ['#host-icon', ['self', 'descendant', 'ancestor']],
    ['#icon-slotted', ['self']],
    ['#host-icon-only', ['self', 'descendant', 'ancestor']],
    ['#host-nested', ['self', 'descendant', 'ancestor']],
    ['#nested-slotted', ['self']],
    ['#host-card', ['self', 'descendant', 'ancestor']],
    ['#card-button', ['self', 'descendant', 'ancestor']],
    ['#card-label', ['self']],
  ];
  for (const [selector, allowed] of hitCases) {
    const hit = await call('hit-test', { selector });
    expect(allowed.includes(hit.state), selector + ' hit-test=' + hit.state + '（期望 ' + allowed.join('/') + '，occludedBy=' + JSON.stringify(hit.occludedBy || null) + '）');
  }

  // ---------- 2) 真实遮挡仍然 blocked（普通覆盖层 / 自定义组件覆盖 / 覆盖 shadow 控件） ----------
  for (const selector of ['#blocked-btn', '#blocked-by-component', '#host-blocked']) {
    const hit = await call('hit-test', { selector });
    expect(hit.state === 'blocked', selector + ' 应 blocked，实际 ' + hit.state);
  }
  const blockedActionable = await call('actionable', { selector: '#blocked-btn' });
  expect(blockedActionable.ok === false && blockedActionable.reason === 'occluded', 'blocked-btn actionable 应为 occluded，实际 ' + JSON.stringify(blockedActionable));
  const componentActionable = await call('actionable', { selector: '#blocked-by-component' });
  expect(componentActionable.ok === false && componentActionable.reason === 'occluded', 'blocked-by-component actionable 应为 occluded，实际 ' + JSON.stringify(componentActionable));

  // ---------- 3) VOM 给影子树内层 <button> 发 ref：中心被 slotted 文本占据，旧实现误判 blocked ----------
  const hostSpecs = [
    ['host-plain', 'x-button'],
    ['host-icon', 'x-icon-button'],
    ['host-icon-only', 'x-icon-button'],
    ['host-nested', 'x-nested'],
    ['host-card', 'x-card'],
    ['host-blocked', 'x-button'],
  ];
  const innerTargets = [];
  for (const [hostId, kind] of hostSpecs) {
    const host = document.getElementById(hostId);
    let inner = null;
    if (kind === 'x-nested') {
      const innerHost = host.shadowRoot.querySelector('x-button');
      inner = innerHost && innerHost.shadowRoot ? innerHost.shadowRoot.querySelector('button') : null;
    } else if (kind === 'x-card') {
      const innerHost = host.querySelector('x-button');
      inner = innerHost && innerHost.shadowRoot ? innerHost.shadowRoot.querySelector('button') : null;
    } else {
      inner = host.shadowRoot ? host.shadowRoot.querySelector('button') : null;
    }
    if (!inner) fail(hostId + ' 缺少影子树内层 button');
    innerTargets.push({ hostId, el: inner, blocked: hostId === 'host-blocked', label: (host.textContent || '').trim() });
  }

  // 挂事件监听：验证原生/合成 click、hover 真的作用到影子树内层按钮。
  const events = new Map();
  for (const target of innerTargets) {
    const record = { click: 0, mouseover: 0 };
    events.set(target.el, record);
    target.el.addEventListener('click', () => { record.click += 1; });
    target.el.addEventListener('mouseover', () => { record.mouseover += 1; });
  }

  // 内层 shadow button 的 click 应命中 slotted 子元素（组合树子元素选择）。
  let slottedClicks = 0;
  const slottedLabel = document.getElementById('slotted-label');
  if (slottedLabel) slottedLabel.addEventListener('click', () => { slottedClicks += 1; });

  const observed = await call('observe', { collectNodes: true, vom: true, force: true });
  const nodes = Array.isArray(observed.nodes) ? observed.nodes : [];
  expect(nodes.length > 0, 'observe 没有返回节点');

  const nodeForInner = (inner) => {
    const c = centerOf(inner);
    return nodes.find((node) => node && node.ref && node.tag === 'button' && node.rect
      && Math.abs(node.rect.x + node.rect.w / 2 - c.x) <= 2
      && Math.abs(node.rect.y + node.rect.h / 2 - c.y) <= 2);
  };

  for (const target of innerTargets) {
    const node = nodeForInner(target.el);
    expect(Boolean(node), target.hostId + ' 影子树内层 button 未在 observe 节点里出现（VOM 应遍历 open shadow）');
    const c = centerOf(target.el);
    const hit = await call('hit-test', { ref: node.ref });
    if (target.blocked) {
      expect(!ALLOWED.has(hit.state), target.hostId + ' 被真实覆盖层挡住，hit-test 不应判可命中，实际 ' + hit.state);
      expect(hit.state === 'blocked', target.hostId + ' 应 blocked，实际 ' + hit.state);
      expect(node.hitTest !== undefined && node.hitTest !== 'self' && node.hitTest !== 'descendant' && node.hitTest !== 'ancestor', target.hostId + ' VOM 节点不应可命中，hitTest=' + node.hitTest);
      expect(node.clickable !== true, target.hostId + ' 被遮挡的内层 button 不应 clickable');
      const act = await call('actionable', { ref: node.ref });
      expect(act.ok === false, target.hostId + ' actionable 应拒绝被遮挡控件，实际 ' + JSON.stringify(act));
      continue;
    }
    expect(ALLOWED.has(hit.state), target.hostId + ' 内层 button（中心为 slotted 内容）被误判遮挡：hit-test=' + hit.state + ' occludedBy=' + JSON.stringify(hit.occludedBy || null));
    expect(node.hitTest !== 'blocked', target.hostId + ' VOM 节点 hitTest 误判 blocked（ref ' + node.ref + '，中心 ' + Math.round(c.x) + ',' + Math.round(c.y) + '）');
    expect(node.clickable === true, target.hostId + ' 内层 button 应 clickable，实际 ' + node.clickable + ' hitTest=' + node.hitTest);
    const act = await call('actionable', { ref: node.ref });
    expect(act.ok === true, target.hostId + ' actionable 应可操作，实际 ' + JSON.stringify(act));

    const hovered = await call('hover', { ref: node.ref });
    expect(hovered && hovered.ok === true, target.hostId + ' hover 失败：' + JSON.stringify(hovered));
    expect(events.get(target.el).mouseover >= 1, target.hostId + ' hover 没有落到影子树内层 button');
    const clicked = await call('click', { ref: node.ref });
    expect(clicked && clicked.ok === true, target.hostId + ' click 失败：' + JSON.stringify(clicked));
    expect(events.get(target.el).click >= 1, target.hostId + ' click 没有落到影子树内层 button');
  }

  // ---------- 4) actionClick 组合树子元素选择 / shadow fill-focus 遮挡 / 坐标命中 ----------
  expect(slottedClicks >= 1, '内层 shadow button 点击未选中 slotted 子元素（组合树子元素选择失效）');
  const onlyHost = document.getElementById('host-shadow-only');
  const onlyBtn = onlyHost.shadowRoot.querySelector('button');
  let onlyBtnClicks = 0;
  let onlyHostClicks = 0;
  onlyBtn.addEventListener('click', () => { onlyBtnClicks += 1; });
  onlyHost.addEventListener('click', () => { onlyHostClicks += 1; });
  const onlyClick = await call('click', { selector: '#host-shadow-only' });
  expect(onlyClick && onlyClick.ok === true, 'host-shadow-only click 失败：' + JSON.stringify(onlyClick));
  expect(onlyBtnClicks >= 1, 'host-shadow-only 点击未落到影子树内层 button（actionClick 未穿透 shadow）');
  expect(onlyHostClicks >= 1, 'host-shadow-only 点击未冒泡到 host');
  const cOnly = centerOf(onlyBtn);
  const hitAtOnly = await call('hit-at', { x: cOnly.x, y: cOnly.y });
  expect(hitAtOnly && hitAtOnly.tag === 'button', 'hit-at 未取到影子树最深层命中：' + JSON.stringify({ tag: hitAtOnly && hitAtOnly.tag, id: hitAtOnly && hitAtOnly.id }));
  const beforePoint = onlyBtnClicks;
  const pointClick = await call('click-point', { x: cOnly.x, y: cOnly.y, waitScroll: false });
  expect(pointClick && pointClick.ok === true, 'click-point 失败：' + JSON.stringify(pointClick));
  expect(onlyBtnClicks > beforePoint, 'click-point 未落到影子树内层 button');
  const fieldHost = document.getElementById('host-field');
  const shadowInput = fieldHost.shadowRoot.querySelector('input');
  const cInput = centerOf(shadowInput);
  const inputNode = nodes.find((node) => node && node.ref && node.tag === 'input' && node.rect
    && Math.abs(node.rect.x + node.rect.w / 2 - cInput.x) <= 2
    && Math.abs(node.rect.y + node.rect.h / 2 - cInput.y) <= 2);
  expect(Boolean(inputNode), '影子树内层 input 未在 observe 节点里出现');
  const fieldFocus = await call('fill-focus', { ref: inputNode.ref });
  expect(fieldFocus && fieldFocus.ok === true && fieldFocus.occluded !== true, '影子树内层 input 被误判遮挡：' + JSON.stringify(fieldFocus));
  expect(fieldFocus.hadValue === true, '影子树内层 input 的初始值未识别：' + JSON.stringify(fieldFocus));

  return passed;
}

main().then((count) => {
  document.title = 'SHADOW_HIT_OK:' + count;
}).catch((error) => {
  const message = String((error && error.message) || error).replace(/\s+/g, ' ').slice(0, 300);
  document.title = 'SHADOW_HIT_FAIL:' + message;
});
