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

// US 布局标点的物理键码：快捷键处理器常检查 event.code（Ctrl+/、Ctrl+[ 等），
// 只给 key 不够。Shifted 符号映射到基础键位并自动补 shift 修饰。
const PUNCTUATION = {
  '`': ['Backquote', 192], '~': ['Backquote', 192, true],
  '-': ['Minus', 189], '_': ['Minus', 189, true],
  '=': ['Equal', 187], '+': ['Equal', 187, true],
  '[': ['BracketLeft', 219], '{': ['BracketLeft', 219, true],
  ']': ['BracketRight', 221], '}': ['BracketRight', 221, true],
  '\\': ['Backslash', 220], '|': ['Backslash', 220, true],
  ';': ['Semicolon', 186], ':': ['Semicolon', 186, true],
  "'": ['Quote', 222], '"': ['Quote', 222, true],
  ',': ['Comma', 188], '<': ['Comma', 188, true],
  '.': ['Period', 190], '>': ['Period', 190, true],
  '/': ['Slash', 191], '?': ['Slash', 191, true],
};

function punctuationInfo(ch) {
  const entry = PUNCTUATION[ch];
  if (!entry) return null;
  return { key: ch, code: entry[0], vk: entry[1], shift: entry[2] === true };
}

function parseKeySpec(spec) {
  const parts = String(spec || '').split('+').map((item) => item.trim()).filter(Boolean);
  if (!parts.length) throw bridgeError('E_BAD_ARG', 'press 需要 key');
  const keyName = parts.pop();
  let modifiers = 0;
  for (const part of parts) {
    const token = part.toLowerCase();
    if (token === 'ctrl' || token === 'control') modifiers |= 2;
    else if (token === 'alt' || token === 'option') modifiers |= 1;
    else if (token === 'shift') modifiers |= 8;
    else if (token === 'meta' || token === 'cmd' || token === 'win') modifiers |= 4;
  }
  let info = KEY_CODES[keyName] || KEY_CODES[keyName.charAt(0).toUpperCase() + keyName.slice(1)];
  if (!info && keyName.length === 1) {
    const ch = keyName;
    const upper = ch.toUpperCase();
    const isDigit = /[0-9]/.test(ch);
    const punct = punctuationInfo(ch);
    info = punct
      ? { key: punct.key, code: punct.code, vk: punct.vk, text: punct.shift ? undefined : ch }
      : {
        key: ch,
        code: isDigit ? 'Digit' + ch : (/[a-zA-Z]/.test(ch) ? 'Key' + upper : ''),
        vk: isDigit ? ch.charCodeAt(0) : (upper.charCodeAt(0) || 0),
        text: ch,
      };
    if (punct && punct.shift) modifiers |= 8;
  }
  if (!info) throw bridgeError('E_BAD_ARG', '不支持的按键：' + spec);
  return { ...info, modifiers };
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

export async function trustedKey(tabId, spec, holdMs = 0, options = {}) {
  const endInput = beginInput(tabId, 'key');
  // keyDown 已派发但 keyUp 未派发时，finally 必须补一次 keyUp，避免页面认为按键一直按下。
  let keyDownSent = false;
  let keyUpSent = false;
  const keyUp = () => pipeCdp(tabId, [
    ['Input.dispatchKeyEvent', { type: 'keyUp', ...baseParams }],
  ]);
  let baseParams = null;
  try {
    const info = parseKeySpec(spec);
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
    const withText = info.text !== undefined && (info.modifiers & (2 | 4)) === 0;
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

