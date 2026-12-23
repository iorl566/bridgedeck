// cli/lib/plan-shorthand.mjs —— 0.7.1 对齐（#10）：`plan -- fill @e1 'Ada' click @e2` 与 `plan --stdin`。
// 纯解析（无 I/O）：把简洁动作 token/脚本文本转成 plan 的 steps 数组（{method, params}）。
// 支持动作：click / hover / focus / scroll-to / fill / select / press / navigate / evaluate /
// wait-for-element（以及别名 goto→navigate）。复杂参数（modifiers、noClear、values…）仍走 JSON。
import { ArgError } from './args.mjs';

const ACTIONS = new Map([
  ['click', 1],
  ['hover', 1],
  ['focus', 1],
  ['scroll-to', 1],
  ['wait-for-element', 1],
  ['fill', 2],
  ['select', 2],
  ['press', 'key+target'],
  ['navigate', 1],
  ['evaluate', 1],
]);
const ALIASES = new Map([['goto', 'navigate'], ['scroll', 'scroll-to'], ['eval', 'evaluate'], ['wait', 'wait-for-element']]);

export const PLAN_SHORTHAND_ACTIONS = [...ACTIONS.keys()];

function isActionToken(token) {
  const text = String(token);
  return ACTIONS.has(text) || ALIASES.has(text);
}

function targetOf(value) {
  const text = String(value);
  if (!text) throw new ArgError('缺少目标（@eN 或 CSS selector）');
  return text.startsWith('@') ? { ref: text } : { selector: text };
}

function validateStep(step, index) {
  if (!step || typeof step !== 'object' || Array.isArray(step)) {
    throw new ArgError('第 ' + (index + 1) + ' 步不是对象');
  }
  const method = step.method !== undefined ? step.method : step.action;
  if (typeof method !== 'string' || !method.trim()) {
    throw new ArgError('第 ' + (index + 1) + ' 步缺少 method');
  }
  return step;
}

/** 把已切分的 token 序列解析成 steps（`plan -- fill @e1 'Ada Lovelace' click @e2`）。 */
export function parsePlanTokens(tokens) {
  const list = Array.isArray(tokens) ? tokens.map((item) => String(item)) : [];
  const steps = [];
  let i = 0;
  const take = (what) => {
    if (i >= list.length) {
      throw new ArgError('动作 ' + what + ' 缺少参数（可用：' + PLAN_SHORTHAND_ACTIONS.join(' ') + '）');
    }
    return list[i++];
  };
  while (i < list.length) {
    const rawAction = list[i++];
    const method = ALIASES.get(rawAction) || rawAction;
    const arity = ACTIONS.get(method);
    if (arity === undefined) {
      throw new ArgError('未知动作 "' + rawAction + '"；可用：' + PLAN_SHORTHAND_ACTIONS.join(' ') +
        '（复杂参数请用 --steps JSON 或 --stdin）');
    }
    const params = {};
    if (method === 'fill' || method === 'select') {
      Object.assign(params, targetOf(take(method)));
      params.value = take(method);
    } else if (method === 'press') {
      params.key = take('press');
      // 可选目标：下一个 token 不是动作名时视为目标（如 `press Enter @e3`）。
      if (i < list.length && !isActionToken(list[i])) Object.assign(params, targetOf(list[i++]));
    } else if (method === 'navigate') {
      params.url = take('navigate');
    } else if (method === 'evaluate') {
      params.expression = take('evaluate');
    } else {
      Object.assign(params, targetOf(take(method)));
    }
    steps.push({ method, params });
  }
  return steps;
}

/** 把一行脚本切成 token：支持单/双引号与双引号内反斜杠转义；行首 `#` 是注释。 */
function tokenizeLine(line) {
  const tokens = [];
  let cur = '';
  let has = false;
  let quote = null;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (quote) {
      if (ch === quote) { quote = null; continue; }
      if (ch === '\\' && quote === '"' && i + 1 < line.length) { cur += line[++i]; continue; }
      cur += ch;
      continue;
    }
    if (ch === '"' || ch === "'") { quote = ch; has = true; continue; }
    if (/\s/.test(ch)) {
      if (has || cur) { tokens.push(cur); cur = ''; has = false; }
      continue;
    }
    cur += ch;
    has = true;
  }
  if (quote) throw new ArgError('引号未闭合：' + line.trim().slice(0, 80));
  if (has || cur) tokens.push(cur);
  return tokens;
}

export function tokenizePlanScript(text) {
  const tokens = [];
  for (const rawLine of String(text == null ? '' : text).replace(/\r\n?/g, '\n').split('\n')) {
    if (/^\s*#/.test(rawLine)) continue; // 整行注释；行内 #（如 #submit）按普通字符保留
    tokens.push(...tokenizeLine(rawLine));
  }
  return tokens;
}

/**
 * 解析 `plan --stdin` 内容：
 * - JSON：`[{"method":"click","params":{...}}]` 或 `{"steps":[...]}`；
 * - 简洁脚本：每行若干动作（`fill @e1 'Ada Lovelace'` / `click @e2`），`#` 注释行。
 */
export function parsePlanScript(text) {
  const trimmed = String(text == null ? '' : text).replace(/^\uFEFF/, '').trim();
  if (!trimmed) throw new ArgError('plan 输入为空（--stdin 没有内容或 -- 后没有动作）');
  if (trimmed.startsWith('[') || trimmed.startsWith('{')) {
    let parsed;
    try {
      parsed = JSON.parse(trimmed);
    } catch (error) {
      throw new ArgError('JSON 解析失败：' + ((error && error.message) || error));
    }
    const steps = Array.isArray(parsed) ? parsed : (parsed && Array.isArray(parsed.steps) ? parsed.steps : null);
    if (!steps) throw new ArgError('JSON 需要是步骤数组，或 {"steps":[...]}');
    if (!steps.length) throw new ArgError('步骤数组不能为空');
    return steps.map((step, index) => validateStep(step, index));
  }
  const tokens = tokenizePlanScript(trimmed);
  if (!tokens.length) throw new ArgError('plan 输入为空（只有注释行？）');
  return parsePlanTokens(tokens);
}
