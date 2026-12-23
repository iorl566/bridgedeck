// tests/browser/record-autocomplete.fixtures.js —— 录制场景表（autocomplete/combobox 选值与键盘 press）。
//
// 同一份场景同时供：
// - tests/unit/record-autocomplete.test.mjs（纯 Node 假 DOM / 事件 stub，覆盖 content 与注入式 recorder）
// - tests/browser/record-autocomplete.js（真实 Chromium DOM 夹具，覆盖 content recorder）
// 场景覆盖 autocomplete 选项录制与 Enter / Escape 按键步骤（Chrome）。
//
// 约定：`expected` 是录制出的原始步骤（fill 带 commit；press 带 key；click 带目标名）顺序；
// trace 导出保留 fill 的 commit（blur / enter / suggestion）与 press 的 key。

/** 城市输入框 + role=listbox 选项列表 + Search 按钮。 */
const cityList = (attrs) =>
  `<input id="field" aria-label="City" ${attrs}><div role="listbox" id="menu"><div role="option">New York</div><div role="option">New York Mills</div></div><button id="go" type="button">Search</button>`;

/** 点击选项时不抢走输入框焦点（真实 autocomplete 的常见做法）。 */
function keepFocus({ menu }) {
  menu.addEventListener('mousedown', (event) => event.preventDefault());
}

function writeOptionOnClick({ field, menu }) {
  menu.addEventListener('click', (event) => {
    const option = event.target.closest('[role="option"]');
    if (option) field.value = option.textContent;
  });
}

function writeLiTextOnClick({ field, menu }) {
  menu.addEventListener('click', (event) => {
    field.value = event.target.textContent;
  });
}

function writeOptionOnMouseDown({ field, menu }) {
  menu.addEventListener('mousedown', (event) => {
    event.preventDefault();
    const option = event.target.closest('[role="option"]');
    if (option) field.value = option.textContent;
  });
}

function appendChipOnClick({ field, menu, chips }) {
  menu.addEventListener('click', (event) => {
    const option = event.target.closest('[role="option"]');
    if (!option) return;
    chips.append(option.textContent);
    field.value = '';
  });
}

/** ArrowDown 高亮，Enter 选中。 */
function enterPicker({ field, menu }) {
  let active = -1;
  const options = [...menu.children];
  field.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowDown') {
      active = Math.min(active + 1, options.length - 1);
      event.preventDefault();
    } else if (event.key === 'Enter' && active >= 0) {
      field.value = options[active].textContent;
      event.preventDefault();
    }
  });
}

/** ArrowDown 高亮，Tab 选中并写回 field。 */
function tabPicker({ field, menu }) {
  let active = -1;
  const options = [...menu.children];
  field.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowDown') {
      active = Math.min(active + 1, options.length - 1);
      event.preventDefault();
    } else if (event.key === 'Tab' && active >= 0) {
      field.value = options[active].textContent;
    }
  });
}

/** ArrowDown 高亮，Tab 把选项变成 chip 并清空 field。 */
function tabChipPicker({ field, menu, chips }) {
  let active = -1;
  const options = [...menu.children];
  field.addEventListener('keydown', (event) => {
    if (event.key === 'ArrowDown') {
      active = Math.min(active + 1, options.length - 1);
      event.preventDefault();
    } else if (event.key === 'Tab' && active >= 0) {
      chips.append(options[active].textContent);
      field.value = '';
    }
  });
}

/** 浏览器/单测共用的页面元素上下文：根容器里按 id 找控件。 */
export function fixtureContext(root) {
  const field = root.querySelector('#field');
  const menu = root.querySelector('#menu');
  const go = root.querySelector('#go');
  const chips = root.querySelector('#chips');
  return { root, field, menu, go, chips, options: menu ? [...menu.children] : [] };
}

export const RECORD_AUTOCOMPLETE_SCENARIOS = [
  {
    name: '点击列表选项，页面 click handler 把选中值写进 field',
    markup:
      '<input id="field" aria-label="City"><ul class="ui-autocomplete" id="menu"><li>New York</li><li>Newark</li></ul><button id="go" type="button">Search</button>',
    setup: (ctx) => {
      keepFocus(ctx);
      writeLiTextOnClick(ctx);
    },
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'mousedownOption', index: 0 },
      { type: 'clickOption', index: 0 },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'New York', 'suggestion'],
      ['click', 'Search'],
    ],
  },
  {
    name: '选项在 mousedown 时写入 field',
    markup: cityList(''),
    setup: writeOptionOnMouseDown,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'mousedownOption', index: 0 },
      { type: 'clickOption', index: 0 },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'New York', 'suggestion'],
      ['click', 'Search'],
    ],
  },
  {
    name: '未输入直接点选项',
    markup: cityList('role="combobox"'),
    setup: (ctx) => {
      keepFocus(ctx);
      writeOptionOnClick(ctx);
    },
    actions: [
      { type: 'clickField' },
      { type: 'mousedownOption', index: 0 },
      { type: 'clickOption', index: 0 },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'New York', 'suggestion'],
      ['click', 'Search'],
    ],
  },
  {
    name: '选项变成 chip 并清空 field（多选）',
    markup: `<div id="chips"></div>${cityList('role="combobox"')}`,
    setup: (ctx) => {
      keepFocus(ctx);
      appendChipOnClick(ctx);
    },
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new' },
      { type: 'mousedownOption', index: 0 },
      { type: 'clickOption', index: 0 },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'new', 'suggestion'],
      ['click', 'New York'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Enter 选中高亮选项',
    markup: cityList('role="combobox" aria-autocomplete="list"'),
    setup: enterPicker,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'Enter' },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'New York Mills', 'enter'],
      ['press', 'Enter'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Tab 选中高亮选项',
    markup: cityList('role="combobox" aria-autocomplete="list"'),
    setup: tabPicker,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'tab', changed: true },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'New York Mills', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Tab 选中但只有 focusout（没有 change 事件）时也能读到最终值',
    markup: cityList('role="combobox" aria-autocomplete="list"'),
    setup: tabPicker,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'tab', changed: false },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'New York Mills', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Tab 没选中任何选项时保留输入值',
    markup: cityList('role="combobox" aria-autocomplete="list"'),
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'tab', changed: false },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'new y', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Tab 选中但变成 chip 清空 field 时保留输入值',
    markup: `<div id="chips"></div>${cityList('role="combobox" aria-autocomplete="list"')}`,
    setup: tabChipPicker,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'tab', changed: true },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'new', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: '普通输入后点击按钮：fill 在 click 之前提交',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'hello' },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'hello', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: '停止录制时提交尚未失焦的输入',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'draft' },
    ],
    expected: [
      ['fill', 'draft', 'blur'],
    ],
  },
  {
    name: 'Enter 没有高亮项时保留输入值',
    markup: cityList('role="combobox" aria-autocomplete="list"'),
    setup: enterPicker,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'key', key: 'Enter' },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'new y', 'enter'],
      ['press', 'Enter'],
      ['click', 'Search'],
    ],
  },
  {
    name: '选项没有接住值（field 仍保留输入）时保留输入并补记选项 click',
    markup:
      '<input id="field" aria-label="City"><ul class="ui-autocomplete" id="menu"><li>New York</li><li>Newark</li></ul><button id="go" type="button">Search</button>',
    setup: keepFocus,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'mousedownOption', index: 0 },
      { type: 'clickOption', index: 0 },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'new y', 'suggestion'],
      ['click', 'New York'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Enter 选中后直接停止录制（延迟提交由 stop/定时器落库）',
    markup: cityList('role="combobox" aria-autocomplete="list"'),
    setup: enterPicker,
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'Enter' },
    ],
    expected: [
      ['fill', 'New York Mills', 'enter'],
      ['press', 'Enter'],
    ],
  },
  {
    name: 'Enter 提交后不换焦点继续输入：下一次失焦仍记录新值',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'a' },
      { type: 'key', key: 'Enter' },
      { type: 'type', text: 'b' },
      { type: 'tab', changed: true },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'a', 'enter'],
      ['press', 'Enter'],
      ['fill', 'ab', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: '普通输入框按 Enter：fill 提交在 press 之前',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'hello' },
      { type: 'key', key: 'Enter' },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'hello', 'enter'],
      ['press', 'Enter'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Escape 记录 press，填写会话仍按原有语义提交',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'draft' },
      { type: 'key', key: 'Escape' },
      { type: 'clickGo' },
    ],
    expected: [
      ['press', 'Escape'],
      ['fill', 'draft', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Ctrl+Enter 记录 press 并保留修饰键',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'go' },
      { type: 'key', key: 'Enter', modifiers: ['ctrl'] },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'go', 'enter'],
      ['press', 'Enter'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'Tab、方向键、单字符与剪贴板组合键不产生 press',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'x' },
      { type: 'key', key: 'Tab' },
      { type: 'key', key: 'ArrowDown' },
      { type: 'key', key: 'a' },
      { type: 'key', key: 'c', modifiers: ['ctrl'] },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'x', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: 'overlay/扩展 UI 内的按键与点击被忽略',
    markup: '<div id="__bb_takeover_host" data-bb-overlay><input id="field" aria-label="City"></div><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'key', key: 'Enter' },
      { type: 'clickGo' },
    ],
    expected: [
      ['click', 'Search'],
    ],
  },
  {
    name: 'chip 清空后再次聚焦/失焦不产生空 fill',
    markup: `<div id="chips"></div>${cityList('role="combobox"')}`,
    setup: (ctx) => {
      keepFocus(ctx);
      appendChipOnClick(ctx);
    },
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new' },
      { type: 'mousedownOption', index: 0 },
      { type: 'clickOption', index: 0 },
      { type: 'clickField' },
      { type: 'tab', changed: false },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'new', 'suggestion'],
      ['click', 'New York'],
      ['click', 'Search'],
    ],
  },
  {
    name: '页面 input handler 改写 field.value 后点击别处：fill 取页面最终值',
    markup: '<input id="field" aria-label="City"><button id="go" type="button">Search</button>',
    setup: ({ field }) => {
      field.addEventListener('input', () => {
        field.value = String(field.value || '').toUpperCase();
      });
    },
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'new y' },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', 'NEW Y', 'blur'],
      ['click', 'Search'],
    ],
  },
  {
    name: '密码字段仍然脱敏（单条 fill 值为 ********）',
    markup: '<input id="field" type="password" aria-label="Password"><button id="go" type="button">Search</button>',
    setup: () => {},
    actions: [
      { type: 'clickField' },
      { type: 'type', text: 'secret' },
      { type: 'clickGo' },
    ],
    expected: [
      ['fill', '********', 'blur'],
      ['click', 'Search'],
    ],
  },
];

/** 原始录制事件 → 可比较的步骤列表（fill 带 commit，press 带 key，click 带目标名）。 */
export function recordedSteps(events) {
  const list = Array.isArray(events) ? events : [];
  const out = [];
  for (const event of list) {
    if (!event || typeof event !== 'object') continue;
    if (event.kind === 'click') {
      out.push(['click', event.name || event.text || event.selector || '']);
    } else if (event.kind === 'input') {
      out.push(['fill', event.value, event.commit || 'blur']);
    } else if (event.kind === 'press') {
      out.push(['press', event.key]);
    }
  }
  return out;
}

/**
 * 期望步骤 → trace-v3 步骤：只比较 op + 值/目标名。
 * trace-v3 保留 fill 的 commit（blur / enter / suggestion），
 * 因此 commit 由原始事件/recordStep 的断言锁定，trace 侧不锁 commit，避免 lead 后续放开 suggestion 时误报。
 */
export function traceStepsFromExpected(expected) {
  return expected.map((step) => (step[0] === 'fill' ? ['fill', step[1]] : step));
}

/** 生成“可读的步骤差异”，失败信息里直接看到 actual/expected。 */
export function describeSteps(actual, expected) {
  return 'actual=' + JSON.stringify(actual) + ' expected=' + JSON.stringify(expected);
}
