// src/tools/keyboard.js —— 键盘事务与 CDP 按键映射。
import { bridgeError } from '../errors.js';
import { send as cdpSend } from '../debugger.js';
import { inputTransactions } from '../lib/input-transaction.js';
import { isCommandCancelled } from '../command-cancel.js';
import { currentCommand } from '../command-context.js';

export function beginInput(tabId, kind) {
  const result = inputTransactions.begin(tabId, kind);
  if (!result.ok) {
    throw bridgeError('E_INPUT_BUSY', '标签页已有输入事务进行中（' + (result.active && result.active.kind) + '），请稍后再试');
  }
  return () => inputTransactions.end(tabId, kind);
}

// 具名键（对齐 0.7 基线 SPECIAL_KEYMAP；Esc 作为兼容别名保留）。
const KEY_CODES = {
  Enter: { key: 'Enter', code: 'Enter', vk: 13, text: '\r' },
  Tab: { key: 'Tab', code: 'Tab', vk: 9 },
  Escape: { key: 'Escape', code: 'Escape', vk: 27 },
  Esc: { key: 'Escape', code: 'Escape', vk: 27 },
  Backspace: { key: 'Backspace', code: 'Backspace', vk: 8 },
  Delete: { key: 'Delete', code: 'Delete', vk: 46 },
  ArrowUp: { key: 'ArrowUp', code: 'ArrowUp', vk: 38 },
  ArrowDown: { key: 'ArrowDown', code: 'ArrowDown', vk: 40 },
  ArrowLeft: { key: 'ArrowLeft', code: 'ArrowLeft', vk: 37 },
  ArrowRight: { key: 'ArrowRight', code: 'ArrowRight', vk: 39 },
  Home: { key: 'Home', code: 'Home', vk: 36 },
  End: { key: 'End', code: 'End', vk: 35 },
  PageUp: { key: 'PageUp', code: 'PageUp', vk: 33 },
  PageDown: { key: 'PageDown', code: 'PageDown', vk: 34 },
  Space: { key: ' ', code: 'Space', vk: 32, text: ' ' },
};
for (let index = 1; index <= 12; index += 1) {
  KEY_CODES['F' + index] = { key: 'F' + index, code: 'F' + index, vk: 111 + index };
}

// 具名键大小写不敏感查找（对齐 0.7 的 SPECIAL_KEYMAP 匹配；Esc 别名一起进表）。
const NAMED_KEYS = new Map();
for (const [name, info] of Object.entries(KEY_CODES)) NAMED_KEYS.set(name.toLowerCase(), info);

// US 布局物理键码（与 0.7 基线 PUNCTUATION_KEYMAP 同表，含 Shift 后符号）。
// 快捷键处理器常检查 event.code（Ctrl+/、Ctrl+[ 等），只给 key 不够。
const PUNCTUATION_KEYMAP = {
  '`': ['Backquote', 192], '~': ['Backquote', 192],
  '-': ['Minus', 189], '_': ['Minus', 189],
  '=': ['Equal', 187], '+': ['Equal', 187],
  '[': ['BracketLeft', 219], '{': ['BracketLeft', 219],
  ']': ['BracketRight', 221], '}': ['BracketRight', 221],
  '\\': ['Backslash', 220], '|': ['Backslash', 220],
  ';': ['Semicolon', 186], ':': ['Semicolon', 186],
  "'": ['Quote', 222], '"': ['Quote', 222],
  ',': ['Comma', 188], '<': ['Comma', 188],
  '.': ['Period', 190], '>': ['Period', 190],
  '/': ['Slash', 191], '?': ['Slash', 191],
};

/**
 * Shift 按住时 US 布局每个基础键产生的字符（对齐 0.7 基线 SHIFTED_CHARACTER）。
 * 字母由 toUpperCase 处理；本身即 Shift 结果的符号（!@#…、:~_+…）不在表里，按字面输出。
 */
export const SHIFTED_CHARACTER = {
  '1': '!', '2': '@', '3': '#', '4': '$', '5': '%', '6': '^', '7': '&', '8': '*', '9': '(', '0': ')',
  '`': '~', '-': '_', '=': '+', '[': '{', ']': '}', '\\': '|', ';': ':', "'": '"', ',': '<', '.': '>', '/': '?',
};

const MODIFIER_BITS = { alt: 1, ctrl: 2, meta: 4, shift: 8 };

/** 规范化修饰键别名（对齐 0.7 normaliseModifier；win 作为兼容别名保留）。 */
function normaliseModifier(token) {
  const lower = String(token == null ? '' : token).trim().toLowerCase();
  if (lower === 'ctrl' || lower === 'control') return 'ctrl';
  if (lower === 'alt' || lower === 'option' || lower === 'opt') return 'alt';
  if (lower === 'shift') return 'shift';
  if (lower === 'meta' || lower === 'cmd' || lower === 'command' || lower === 'win' || lower === 'super') return 'meta';
  return null;
}

/** 显式 modifiers（名称数组或位掩码）→ 规范名称数组（保持输入顺序）。 */
function explicitModifierNames(value) {
  const out = [];
  if (Array.isArray(value)) {
    for (const item of value) {
      if (typeof item === 'number') {
        for (const name of ['alt', 'ctrl', 'meta', 'shift']) {
          if ((item & MODIFIER_BITS[name]) !== 0 && !out.includes(name)) out.push(name);
        }
        continue;
      }
      const mod = normaliseModifier(item);
      if (mod && !out.includes(mod)) out.push(mod);
    }
    return out;
  }
  if (typeof value === 'number' && Number.isFinite(value)) {
    for (const name of ['alt', 'ctrl', 'meta', 'shift']) {
      if ((value & MODIFIER_BITS[name]) !== 0 && !out.includes(name)) out.push(name);
    }
  }
  return out;
}

/**
 * 拆分组合键规格：`Ctrl+Shift+P` → `{ key: 'P', modifiers: ['ctrl','shift'] }`。
 * - 修饰键大小写不敏感、顺序无关；
 * - 末尾的 `+` 只在前面全是修饰键时视为基础键（`Shift++` / `Ctrl+Shift++`）；
 * - `explicitModifiers`（press.modifiers）按 0.7 语义并进修饰键集合。
 */
export function parseKeySpec(spec, explicitModifiers = []) {
  const raw = String(spec == null ? '' : spec);
  const parts = raw.split('+').map((item) => item.trim()).filter((item) => item.length > 0);
  // 最后一个 '+' 是基础键：仅当前面每个 token 都是修饰键（对齐 0.7 parseKeySpec）。
  if (/\+\s*\+\s*$/.test(raw) && parts.length > 0 && parts.every((part) => normaliseModifier(part))) parts.push('+');
  const modifiers = [];
  let key = '';
  if (parts.length <= 1) {
    key = parts.length === 1 ? parts[0] : raw.trim();
  } else {
    let baseKey = null;
    for (const part of parts) {
      const mod = normaliseModifier(part);
      if (mod) {
        if (!modifiers.includes(mod)) modifiers.push(mod);
      } else {
        baseKey = part;
      }
    }
    key = baseKey == null ? parts[parts.length - 1] : baseKey;
  }
  for (const mod of explicitModifierNames(explicitModifiers)) {
    if (!modifiers.includes(mod)) modifiers.push(mod);
  }
  return { key, modifiers };
}

/**
 * 逻辑键名 → CDP 按键描述（对齐 0.7 基线 resolveKeyDescriptor）。
 * 返回 null 表示不认识的键（调用方报 E_BAD_ARG）。
 * 关键：Chromium 不会自己按 Shift 换算 text/key —— `Shift+a` 必须显式发 `A`，`Shift+1` 发 `!`，
 * 且物理键位仍是 KeyA / Digit1（同一物理键）。
 */
export function resolveKeyDescriptor(key, shift = false) {
  const raw = String(key == null ? '' : key);
  if (!raw.length) return null;
  const named = NAMED_KEYS.get(raw.toLowerCase());
  if (named) return { ...named };
  if (raw.length > 1) return null;
  const ch = raw;
  const upper = ch.toUpperCase();
  if (upper >= 'A' && upper <= 'Z') {
    const typed = shift === true ? upper : ch;
    return { key: typed, code: 'Key' + upper, vk: upper.charCodeAt(0), text: typed };
  }
  const typed = shift === true ? (SHIFTED_CHARACTER[ch] ?? ch) : ch;
  if (ch >= '0' && ch <= '9') {
    return { key: typed, code: 'Digit' + ch, vk: ch.charCodeAt(0), text: typed };
  }
  const punct = PUNCTUATION_KEYMAP[ch];
  if (punct) return { key: typed, code: punct[0], vk: punct[1], text: typed };
  // 没有物理键位的字符（非 ASCII 等）仍按 text 输出；不伪造 code/vk。
  return { key: ch, code: '', vk: 0, text: ch };
}

/**
 * 组合键解析 + 描述符 + 修饰键位掩码（press 的校验入口）。
 * @returns {{key:string, code:string, vk:number, text:(string|undefined), modifiers:number, modifierNames:string[]}}
 */
export function resolvePressKey(spec, explicitModifiers = []) {
  const parsed = parseKeySpec(spec, explicitModifiers);
  if (!parsed.key) throw bridgeError('E_BAD_ARG', 'press 需要 key');
  const descriptor = resolveKeyDescriptor(parsed.key, parsed.modifiers.includes('shift'));
  if (!descriptor) throw bridgeError('E_BAD_ARG', '不支持的按键：' + String(spec == null ? '' : spec));
  let modifiers = 0;
  for (const name of parsed.modifiers) modifiers |= MODIFIER_BITS[name] || 0;
  return {
    key: descriptor.key,
    code: descriptor.code || '',
    vk: descriptor.vk || 0,
    text: descriptor.text,
    modifiers,
    modifierNames: parsed.modifiers.slice(),
  };
}

// press.holdMs 的协议上限：与 lib/schemas.mjs press.holdMs 的 maximum(60000) 一致。
// 这里只做协议边界保护，不再按 5000ms 硬夹——旧行为会把 “按住 8s” 静默截成 5s 还回成功。
export const MAX_PRESS_HOLD_MS = 60000;
// hold 等待期间轮询取消/deadline 的间隔：命令超时/取消后最迟这么久就松键。
const HOLD_POLL_MS = 25;

/** hold 入参收敛到 [0, MAX_PRESS_HOLD_MS]；NaN/负数按 0。 */
export function clampPressHoldMs(value) {
  const hold = Math.round(Number(value) || 0);
  return Math.max(0, Math.min(MAX_PRESS_HOLD_MS, hold));
}

/**
 * 解析命令 deadline（epoch ms）。0 表示调用方没有给 deadline：
 * bridge.js 的命令超时会触发 cancelCommand，hold 轮询仍能感知并立即松键。
 */
function resolveDeadlineAt(options = {}) {
  const explicit = Number(options.deadlineAt);
  if (Number.isFinite(explicit) && explicit > 0) return explicit;
  const timeout = Number(options.timeoutMs);
  if (Number.isFinite(timeout) && timeout > 0) return Date.now() + Math.round(timeout);
  return 0;
}

/**
 * 有界 hold：到 hold 结束或命令 deadline 先到者为止，等待中按 HOLD_POLL_MS 轮询
 * abort/deadline 检查点，超时/取消立刻返回，让 finally 尽快补 keyUp。
 */
async function waitHold(holdMs, deadlineAt, check) {
  const until = deadlineAt > 0 ? Math.min(Date.now() + holdMs, deadlineAt) : Date.now() + holdMs;
  for (;;) {
    check();
    const left = until - Date.now();
    if (left <= 0) return;
    await new Promise((resolve) => setTimeout(resolve, Math.min(HOLD_POLL_MS, left)));
  }
}

/**
 * 可信按键事务：返回实际派发的 `{ key, code, modifiers }`（对齐 0.7 回包）。
 * options.modifiers 支持名称数组或位掩码，与组合键规格里的修饰键合并。
 */
export async function trustedKey(tabId, spec, holdMs = 0, options = {}) {
  const endInput = beginInput(tabId, 'key');
  // keyDown 已派发但 keyUp 未派发时，finally 必须补一次 keyUp，避免页面认为按键一直按下。
  let keyDownSent = false;
  let keyUpSent = false;
  const keyUp = () => pipeCdp(tabId, [
    ['Input.dispatchKeyEvent', { type: 'keyUp', ...baseParams }],
  ]);
  let baseParams = null;
  let pressed = null;
  try {
    const info = resolvePressKey(spec, options.modifiers);
    pressed = { key: info.key, code: info.code || '', modifiers: info.modifierNames.slice() };
    baseParams = {
      modifiers: info.modifiers,
      key: info.key,
      code: info.code || '',
      windowsVirtualKeyCode: info.vk || 0,
      nativeVirtualKeyCode: info.vk || 0,
    };
    const hold = clampPressHoldMs(holdMs);
    const commandId = options.commandId !== undefined ? options.commandId : currentCommand(tabId);
    const deadlineAt = resolveDeadlineAt(options);
    // 每步派发前的 abort/deadline 检查点：命令超时→E_TIMEOUT，命令取消→E_CANCELLED（复用现有错误码）。
    const check = (step) => {
      let error = null;
      if (commandId && isCommandCancelled(commandId)) {
        error = bridgeError('E_CANCELLED', 'press 已被取消：不再派发后续按键事件');
      } else if (deadlineAt > 0 && Date.now() >= deadlineAt) {
        error = bridgeError('E_TIMEOUT', 'press 超过命令 deadline（已停止 hold 并松键）');
      }
      if (error) {
        error.data = {
          ...(error.data || {}),
          phase: step,
          dispatched: keyDownSent ? 'partial' : 'none',
          holdMs: hold,
        };
        throw error;
      }
    };
    // 与 0.6 基线一致：Enter 把 text 合进 keyDown（keypress 会触发导航/提交）；其它可输入字符走 rawKeyDown + char。
    // 0.7 对齐：ctrl/meta/alt 抑制文本，Shift 不抑制（Shift 后的字符已换算进 text）。
    const withText = info.text !== undefined && info.text.length > 0 && (info.modifiers & (1 | 2 | 4)) === 0;
    const enterText = info.key === 'Enter' && withText;

    check('keyDown');
    await pipeCdp(tabId, [
      ['Input.dispatchKeyEvent', { type: enterText ? 'keyDown' : 'rawKeyDown', ...baseParams, ...(enterText ? { text: info.text } : {}) }],
    ]);
    keyDownSent = true;

    if (withText && !enterText) {
      check('char');
      await pipeCdp(tabId, [
        ['Input.dispatchKeyEvent', { type: 'char', key: info.key, code: info.code || '', text: info.text, modifiers: info.modifiers }],
      ]);
    }

    if (hold > 0) await waitHold(hold, deadlineAt, () => check('hold'));

    check('keyUp');
    await keyUp();
    keyUpSent = true;
    return pressed;
  } finally {
    // 超时/取消/异常路径也要 best-effort 松键；错误不能盖住原始结果。
    if (keyDownSent && !keyUpSent && baseParams) {
      await keyUp().catch(() => {});
    }
    endInput();
  }
}


export function pipeCdp(tabId, commands) {
  return Promise.all(commands.map(([method, params]) => cdpSend(tabId, method, params)));
}
