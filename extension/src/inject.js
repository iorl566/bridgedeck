// src/inject.js —— 向页面注入执行代码。
// 注意：下面标了「注入函数」的函数会被 chrome.scripting.executeScript 序列化后在页面里执行，
// 因此它们必须自包含（只能引用自身参数和页面全局对象），不能引用本模块其它变量。
import { bridgeError, mapChromeError } from './errors.js';
import { log } from './log.js';
import { acquire, release, send as cdpSend } from './debugger.js';
import { CdpReadGate, cancelledEffectState, isAbortError } from './browser-driver/command-deadline.js';
import { ensureHooks } from './page-hooks.js';
import { restrictedUrlReason } from './lib/page-policy.js';
import { ensureSessionContentScripts } from './content-inject.js';

const MAIN_FRAME = 0;
/** 页面能力库版本；必须与 injected/page-lib.js 的 LIB_VERSION 同步。 */
const PAGE_LIB_VERSION = 54;

// evaluate 专用的读门：Runtime.evaluate 被调用方取消时只结束等待，
// 不把该 tab 的读门关死（后续 observe/click 必须还能用）。
const evaluationGate = new CdpReadGate();
// bridge 为在途命令登记的取消信号与“已派发”栅栏。
// 取消贯穿：bridge 在 deadline/command.cancel 时 abort，注入层据此立即结束 CDP 等待。
const commandAborts = new Map(); // commandId -> { tabId, signal, onDispatch }
const tabCommandAborts = new Map(); // tabId -> commandId（同一 tab 取最近一次登记）

/**
 * 登记一条在途命令的取消信号（bridge 在派发前调用）。
 *
 * @param {string|number} commandId 命令 id。
 * @param {number} tabId 命令所属标签页。
 * @param {AbortSignal} signal bridge 持有的取消信号。
 * @param {() => void} [onDispatch] 底层命令真正派发前调用，用于精确分类副作用状态。
 * @returns {{ tabId: number, signal: AbortSignal, onDispatch: (() => void) | null } | null}
 */
export function bindCommandAbort(commandId, tabId, signal, onDispatch) {
  const key = commandId == null ? '' : String(commandId);
  if (!key || !signal || typeof signal.addEventListener !== 'function') return null;
  const entry = { commandId: key, tabId, signal, onDispatch: typeof onDispatch === 'function' ? onDispatch : null };
  commandAborts.set(key, entry);
  if (Number.isInteger(tabId)) tabCommandAborts.set(tabId, key);
  return entry;
}

/** 命令结束后解除登记（bridge 在命令收尾时调用）。 */
export function unbindCommandAbort(commandId) {
  const key = commandId == null ? '' : String(commandId);
  const entry = commandAborts.get(key);
  if (!entry) return;
  commandAborts.delete(key);
  if (tabCommandAborts.get(entry.tabId) === key) tabCommandAborts.delete(entry.tabId);
}

/** 当前 tab 在途命令的取消信号；没有登记时返回 null（单测可直接传 signal）。 */
export function commandAbortSignal(tabId) {
  const entry = commandAbortOf(tabId);
  return entry ? entry.signal : null;
}

/** 指定命令的取消信号（download 排队用；避免误取同 tab 其它命令的信号）。 */
export function commandAbortSignalFor(commandId) {
  const key = commandId == null ? '' : String(commandId);
  const entry = commandAborts.get(key);
  return entry ? entry.signal : null;
}

/** 标记当前 tab 的在途命令已经派发（注入式 eval 这类无法做 dispatch 栅栏的路径用）。 */
export function noteCommandDispatched(tabId) {
  const entry = commandAbortOf(tabId);
  if (!entry) return false;
  entry.dispatched = true;
  if (entry.onDispatch) entry.onDispatch();
  return true;
}

/**
 * 标记指定命令已经派发（下载触发点击/导航后调用）。
 * deadline/取消时 bridge 据此把副作用状态判成 unknown 而不是 none。
 */
export function noteCommandDispatchedFor(commandId) {
  const key = commandId == null ? '' : String(commandId);
  const entry = commandAborts.get(key);
  if (!entry) return false;
  entry.dispatched = true;
  if (entry.onDispatch) entry.onDispatch();
  return true;
}

function commandAbortOf(tabId) {
  const key = tabCommandAborts.get(tabId);
  if (key === undefined) return null;
  return commandAborts.get(key) || null;
}

function commandSignalFor(tabId, signal) {
  return signal || (commandAbortOf(tabId)?.signal ?? null);
}

/** 取消错误：未派发 → none；已派发 → unknown（不谎称页面干净）。 */
function cancelledEvalError(dispatched, tabId) {
  const entry = tabId === undefined ? null : commandAbortOf(tabId);
 // read.js 会吞掉 evalByCdp 的失败再退回注入式 eval：复用上一段已分类的派发状态。
  const effect = entry && entry.cancelledState ? entry.cancelledState : cancelledEffectState(dispatched);
  return bridgeError(
    'E_CANCELLED',
    'evaluate 已被取消：' + (effect.dispatched ? 'Runtime.evaluate/eval 已派发，页面副作用未知' : '尚未派发，页面未受影响'),
    effect,
  );
}

/** 注入函数：调用页面侧能力库 __BB_PAGE__。 */
export function pageCallFunc(name, args, requiredVersion) {
  const api = globalThis.__BB_PAGE__;
  if (!api || typeof api.handle !== 'function' || Number(api.version || 0) < Number(requiredVersion || 0)) {
    return { __bbMissing: true };
  }
  try {
    return api.handle(name, args || {});
  } catch (error) {
    return {
      ok: false,
      error: { code: 'E_INTERNAL', message: String((error && error.message) || error) },
    };
  }
}

/** 注入函数：在主世界执行表达式（evaluate 命令）。 */
export function evalMainFunc(expression) {
  try {
    if (typeof expression !== 'string' || !expression.trim()) {
      return { ok: false, error: { code: 'E_BAD_ARG', message: 'expression 不能为空' } };
    }
 // 间接 eval 在页面主世界作用域执行，可访问页面的全局变量
    const value = (0, eval)(expression);
    if (value === undefined) {
      return { ok: true, value: null, note: '表达式结果为 undefined' };
    }
    const seen = new WeakSet();
    const json = JSON.stringify(value, (key, item) => {
      if (typeof item === 'bigint') return `${item}n`;
      if (typeof item === 'function') return undefined;
      if (typeof item === 'symbol') return undefined;
      if (item && typeof item === 'object') {
        if (seen.has(item)) return '[Circular]';
        seen.add(item);
      }
      return item;
    });
    if (json === undefined) {
      return { ok: true, value: null, note: '结果不可 JSON 序列化（function/symbol）' };
    }
    return { ok: true, value: JSON.parse(json) };
  } catch (error) {
    const firstLine = String((error && error.stack) || error).split('\n')[0];
    return { ok: false, error: { code: 'E_JS_ERROR', message: firstLine } };
  }
}

/** 注入函数：读取主世界的 console 缓冲（console 命令）。 */
export function consoleMainFunc(since, limit, maxTextChars) {
  try {
    const entries = globalThis.__BB_MAIN_LOG__;
    if (!Array.isArray(entries)) {
      return { ok: true, result: { entries: [], total: 0, nextCursor: null } };
    }
    const maxChars = Number.isFinite(Number(maxTextChars)) && Number(maxTextChars) > 0 ? Math.floor(Number(maxTextChars)) : 0;
    let list = entries.slice().map((item) => {
      if (!maxChars || !item || typeof item.text !== 'string' || item.text.length <= maxChars) return item;
      return { ...item, text: item.text.slice(0, maxChars) + '…', truncated: true, textLength: item.text.length };
    });
    if (Number.isFinite(since) && since > 0) {
 // since 约定：> 1e11 视为 epoch 毫秒；否则视为「跳过前 N 条」的下标
      list = since > 1e11 ? list.filter((item) => item.ts > since) : list.slice(Math.min(Math.floor(since), list.length));
    }
    const total = list.length;
    let nextCursor = null;
    if (Number.isInteger(limit) && limit > 0 && list.length > limit) {
      list = list.slice(0, limit);
      nextCursor = since > 1e11 ? null : Math.floor(since || 0) + list.length;
    }
    return { ok: true, result: { entries: list, total, nextCursor } };
  } catch (error) {
    return { ok: false, error: { code: 'E_INTERNAL', message: String((error && error.message) || error) } };
  }
}

/** 执行一次注入脚本，返回 InjectionResult.result；注入失败抛协议错误。 */
function mapInjectionError(error, fallback) {
  const mapped = mapChromeError(error, fallback);
  const message = String((mapped && mapped.message) || error || '');
  if (/showing error page|Cannot access contents of url|No frame with given id|Frame with ID/i.test(message)) {
    return bridgeError('E_PAGE_ERROR', '页面不可用（错误页/受限页/帧已失效）：' + message);
  }
  return mapped;
}

async function runInjection(tabId, world, func, args, frameId = 0) {
 // Chrome 的 injection args 不接受顶层 undefined（会报 Value is unserializable），统一换成 null
  const safeArgs = (args || []).map((value) => (value === undefined ? null : value));
  let injections;
  try {
    injections = await chrome.scripting.executeScript({
      target: { tabId, frameIds: [frameId] },
      world,
      func,
      args: safeArgs,
    });
  } catch (error) {
    throw mapInjectionError(error, 'chrome.scripting.executeScript 失败');
  }
  const first = Array.isArray(injections) ? injections[0] : null;
  if (!first) throw bridgeError('E_INTERNAL', '注入脚本没有返回结果');
  if (first.error) {
    const message = String((first.error && first.error.message) || first.error || '注入脚本抛异常');
    throw mapInjectionError(new Error(message), '注入脚本失败');
  }
  return first.result;
}

/** waitForPaint 默认兜底：两帧 rAF 正常几十毫秒内完成；隐藏/冻结页拿不到帧时按此上限放弃。 */
const WAIT_FOR_PAINT_TIMEOUT_MS = 1200;

/**
 * 等页面完成两帧渲染；用于输入前证明渲染器已真正提交输入（0.7.1 F16）。
 * 在扩展 isolated world 里用 rAF：页面暂停自己的 rAF/定时器时仍然能收到帧；
 * 同时带超时兜底，隐藏/冻结页面拿不到帧时返回 false（调用方退回短等待），不会无限挂起。
 * 注入函数必须自包含，因此超时默认值写在函数体内。
 */
export async function waitForPaint(tabId, frameId = 0, timeoutMs = WAIT_FOR_PAINT_TIMEOUT_MS) {
  const requested = Number(timeoutMs);
  const limit = Number.isFinite(requested) && requested > 0 ? Math.floor(requested) : WAIT_FOR_PAINT_TIMEOUT_MS;
  const result = await runInjection(tabId, 'ISOLATED', async (limitMs) => new Promise((resolve) => {
    const timeout = Number(limitMs) > 0 ? Number(limitMs) : 1200;
    let settled = false;
    let frame = 0;
    let timer = 0;
    const finish = (value) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      resolve(value);
    };
    timer = setTimeout(() => {
      if (frame && typeof cancelAnimationFrame === 'function') {
        try { cancelAnimationFrame(frame); } catch { /* 忽略：帧可能已执行 */ }
      }
      finish(false);
    }, timeout);
    try {
      frame = requestAnimationFrame(() => {
        frame = requestAnimationFrame(() => finish(true));
      });
    } catch {
      finish(false);
    }
  }), [limit], frameId);
  return result === true;
}

/** 补注入页面侧能力库（content script 缺失时，例如扩展重载后的旧页面）。 */
export async function injectPageLib(tabId, frameId = 0) {
  await ensureSessionContentScripts(tabId).catch(() => {});
  try {
    await chrome.scripting.executeScript({
      target: { tabId, frameIds: [frameId] },
      world: 'ISOLATED',
      files: ['injected/page-lib.js'],
    });
  } catch (error) {
    throw mapChromeError(error, '注入页面能力库失败');
  }
}

/** 浏览器内部页/扩展页不允许注入或执行页面动作。 */
async function assertInspectableTab(tabId) {
  let tab;
  try {
    tab = await chrome.tabs.get(tabId);
  } catch {
    return; // 让后续 chrome API 给出更准确的错误
  }
  const reason = restrictedUrlReason((tab && (tab.url || tab.pendingUrl)) || '');
  if (reason) {
    throw bridgeError('E_FORBIDDEN', '当前页面受限（' + reason + '）：BridgeDeck 不操作浏览器内部或扩展页面');
  }
}

/** 调用页面侧能力库上的方法；返回 result 或抛协议错误。 */
export async function execPage(tabId, name, args, frameId = 0) {
  await assertInspectableTab(tabId);
  await ensureSessionContentScripts(tabId).catch(() => {});
  let raw = await runInjection(tabId, 'ISOLATED', pageCallFunc, [name, args || {}, PAGE_LIB_VERSION], frameId);
  if (raw && raw.__bbMissing) {
    log(`tab ${tabId} 缺少/过期页面能力库，补注入后重试 ${name}`);
    await injectPageLib(tabId, frameId);
    raw = await runInjection(tabId, 'ISOLATED', pageCallFunc, [name, args || {}, PAGE_LIB_VERSION], frameId);
    if (raw && raw.__bbMissing) {
      throw bridgeError('E_INTERNAL', '页面能力库注入失败（可能是受限页面或扩展刚被重载）');
    }
  }
  if (!raw || typeof raw !== 'object') {
    throw bridgeError('E_INTERNAL', '页面侧返回了非法结果');
  }
  if (raw.ok === false) {
    const code = raw.error && raw.error.code ? raw.error.code : 'E_INTERNAL';
    throw bridgeError(code, (raw.error && raw.error.message) || '页面侧执行失败', raw.error ? raw.error.data : undefined);
  }
  return raw.result;
}

/** 页面 CSP 禁止 eval 时的错误特征（GitHub、Bing 等的 script-src 不含 unsafe-eval）。 */
const CSP_EVAL_HINT = /Content Security Policy|unsafe-eval/i;

function isCspEvalBlocked(error) {
  return Boolean(error) && error.code === 'E_JS_ERROR' && CSP_EVAL_HINT.test(String(error.message || ''));
}

/**
 * 页面主世界执行表达式；CSP 禁止 eval 时回退到 CDP Runtime.evaluate（不经过页面 CSP）。
 *
 * @param {number} tabId 标签页 id。
 * @param {string} expression 表达式。
 * @param {AbortSignal} [signal] 取消信号；省略时用 bridge 登记的在途命令信号。
 * @param {{ awaitPromise?: boolean, returnByValue?: boolean }} [options]
 *   注入式 eval 无法表达这两个开关，只在 CSP 回退到 CDP 时原样交给 evalByCdp。
 */
export async function evalInMain(tabId, expression, signal, options = {}) {
  const effective = commandSignalFor(tabId, signal);
 // 已取消的命令不再派发注入式 eval（注入路径不可取消，会把取消拖成成功）。
  if (effective && effective.aborted) throw cancelledEvalError(false, tabId);
 // 注入不可取消：先记“已派发”，取消时按 unknown 收尾而不是谎报 none。
  noteCommandDispatched(tabId);
  try {
    const raw = await runInjection(tabId, 'MAIN', evalMainFunc, [expression]);
    if (!raw || typeof raw !== 'object') throw bridgeError('E_INTERNAL', '主世界执行无返回');
    if (raw.ok === false) {
      throw bridgeError(raw.error.code, raw.error.message);
    }
 // 注入不可取消：等待期间被取消时页面可能已经执行过，只能按 unknown 收尾。
    if (effective && effective.aborted) throw cancelledEvalError(true, tabId);
    return raw.note ? { value: raw.value, note: raw.note } : { value: raw.value };
  } catch (error) {
    if (error && error.code === 'E_CANCELLED') throw error;
    if (effective && effective.aborted) throw cancelledEvalError(true, tabId);
    if (!isCspEvalBlocked(error)) throw error;
    log('页面 CSP 禁止 eval，改用 CDP Runtime.evaluate tab=' + tabId);
    return evalByCdp(tabId, expression, effective, options);
  }
}

/**
 * 页面侧读 remote object 的注入函数：按值返回可序列化结果，读不出来时给出结构化原因。
 * 只在 CDP 的 Runtime.callFunctionOn 里执行（不走 executeScript），因此可以直接引用 JSON/Node。
 */
const REMOTE_VALUE_FN = 'function(){'
  + 'try{'
  + 'if(typeof this==="function")return{ok:false,reason:"function"};'
  + 'if(typeof Node!=="undefined"&&this instanceof Node)return{ok:false,reason:"DOM 节点",description:String(this.nodeName||"")};'
  + 'var json=JSON.stringify(this);'
  + 'return{ok:true,value:json===undefined?null:JSON.parse(json)};'
  + '}catch(error){return{ok:false,reason:String((error&&error.message)||error)}}'
  + '}';

/**
 * 把 Runtime.evaluate 返回的 remote object（returnByValue:false 时的 objectId）读成可序列化值。
 *
 * 走扩展既有的 remote object 读取路径：`Runtime.callFunctionOn`（returnByValue:true）→
 * `Runtime.releaseObject`；读不出来时抛结构化 E_JS_ERROR（data.phase='remote-object'），
 * 绝不把 objectId 当结果值返回。取消仍走读门，不额外关死该 tab 的后续读。
 *
 * @param {number} tabId 标签页 id。
 * @param {{ objectId?: string, description?: string, className?: string, subtype?: string, type?: string }} remote
 *   Runtime.evaluate 的 result（RemoteObject）。
 * @param {AbortSignal|null} signal 取消信号。
 * @returns {Promise<{ value: unknown }>} 可序列化值。
 */
async function readRemoteObjectValue(tabId, remote, signal) {
  const objectId = remote && remote.objectId;
  const description = String(
    (remote && (remote.description || remote.className || remote.subtype || remote.type)) || 'object',
  );
  if (!objectId) {
    throw bridgeError('E_JS_ERROR', '结果不是可按值读取的对象（' + description + '）', {
      phase: 'remote-object',
      reason: 'no-object-id',
      description,
    });
  }
  try {
    const reply = await evaluationGate.run(
      { tabId },
      'Runtime.callFunctionOn',
      () => cdpSend(tabId, 'Runtime.callFunctionOn', {
        objectId,
        functionDeclaration: REMOTE_VALUE_FN,
        returnByValue: true,
        awaitPromise: false,
      }),
      undefined,
      signal,
      false,
    );
    const result = (reply && reply.result) || {};
    const payload = result.value && typeof result.value === 'object' ? result.value : null;
    if (!payload || typeof payload.ok !== 'boolean') {
      throw bridgeError('E_JS_ERROR', '结果无法按值读取（' + description + '）', {
        phase: 'remote-object',
        reason: 'no-value',
        description,
      });
    }
    if (payload.ok !== true) {
      const reason = String(payload.reason || 'unserializable');
      const label = String(payload.description || description);
      throw bridgeError('E_JS_ERROR', '结果不可按值序列化（' + label + '：' + reason + '）', {
        phase: 'remote-object',
        reason,
        description: label,
      });
    }
    return { value: payload.value === undefined ? null : payload.value };
  } finally {
    cdpSend(tabId, 'Runtime.releaseObject', { objectId }).catch(() => {});
  }
}

/**
 * CDP Runtime.evaluate：绕过页面 CSP，按值返回结果。
 *
 * @param {number} tabId 标签页 id。
 * @param {string} expression 表达式。
 * @param {AbortSignal} [signal] 取消信号；省略时用 bridge 登记的在途命令信号。
 * @param {{ awaitPromise?: boolean, returnByValue?: boolean }} [options]
 *   Runtime.evaluate 的两个协议开关，来自 evaluate 命令的 params（默认 true/true，保持既有行为）。
 *   returnByValue:false 时 CDP 只回 objectId，这里仍按 remote object 读取路径取值，不把 objectId 当值。
 * @returns {Promise<{ value: unknown, note?: string }>} 执行结果。
 */
export async function evalByCdp(tabId, expression, signal, options = {}) {
  const feature = 'evaluate';
  const effective = commandSignalFor(tabId, signal);
  const awaitPromise = options.awaitPromise !== false;
  const returnByValue = options.returnByValue !== false;
  if (effective && effective.aborted) throw cancelledEvalError(false, tabId);
  await acquire(tabId, feature);
  let dispatched = false;
  try {
    const reply = await evaluationGate.run(
      { tabId },
      'Runtime.evaluate',
      () => {
        dispatched = true;
        const registered = commandAbortOf(tabId);
        if (registered && registered.onDispatch) registered.onDispatch();
        return cdpSend(tabId, 'Runtime.evaluate', {
          expression,
          returnByValue,
          awaitPromise,
        });
      },
      undefined,
      effective,
 // awaitPromise 的 evaluate 被取消 ≠ 渲染器失联：不要把后续读关在读门里。
      false,
    );
    if (reply && reply.exceptionDetails) {
      const details = reply.exceptionDetails;
      const text = (details.exception && (details.exception.description || details.exception.value)) || details.text || '页面脚本异常';
      throw bridgeError('E_JS_ERROR', String(text).split('\n')[0]);
    }
    const result = (reply && reply.result) || {};
    if (result.type === 'undefined') return { value: null, note: '表达式结果为 undefined' };
    if (result.type === 'function' || result.type === 'symbol') {
      return { value: null, note: '结果不可 JSON 序列化（function/symbol）' };
    }
    if (result.unserializableValue !== undefined) return { value: result.unserializableValue };
 // returnByValue:false（或对象不可按值返回）时只有 objectId：按 remote object 读取路径取值。
    if (result.objectId) return await readRemoteObjectValue(tabId, result, effective);
    return { value: result.value === undefined ? null : result.value };
  } catch (error) {
    if (effective && effective.aborted && (isAbortError(error) || error === effective.reason)) {
      const entry = commandAbortOf(tabId);
      if (entry) entry.cancelledState = cancelledEffectState(dispatched);
      throw cancelledEvalError(dispatched, tabId);
    }
    throw error;
  } finally {
    await release(tabId, feature);
  }
}

/** 读取主世界 console 缓冲；钩子按需注入（默认不 patch 页面原生函数）。 */
export async function readConsole(tabId, since, limit, maxTextChars) {
 // 首次读取时才注入：注入后只能拿到注入之后的条目，页面加载早期的日志
 // 由 debug 采集的 CDP 管线（Runtime.consoleAPICalled）覆盖。
  const hooked = await ensureHooks(tabId);
  const raw = await runInjection(tabId, 'MAIN', consoleMainFunc, [since, limit, maxTextChars]);
  if (!raw || typeof raw !== 'object') throw bridgeError('E_INTERNAL', '读取 console 无返回');
  if (raw.ok === false) throw bridgeError(raw.error.code, raw.error.message);
  return hooked ? raw.result : { ...raw.result, hooked: false };
}

/** 在所有 frame（含跨源 OOPIF）执行 page-lib 方法。可传 { frameIds } 只扫指定 frame。 */
export async function execPageAllFrames(tabId, name, args, options = {}) {
  await assertInspectableTab(tabId);
  await ensureSessionContentScripts(tabId).catch(() => {});
  const safeArgs = [name, args || {}, PAGE_LIB_VERSION].map((value) => (value === undefined ? null : value));
  const frameIds = options && Array.isArray(options.frameIds) ? options.frameIds.filter((id) => Number.isInteger(id)) : [];
  const target = frameIds.length ? { tabId, frameIds } : { tabId, allFrames: true };
  async function run() {
    try {
      return await chrome.scripting.executeScript({
        target,
        world: 'ISOLATED',
        func: pageCallFunc,
        args: safeArgs,
      });
    } catch (error) {
      throw mapChromeError(error, 'chrome.scripting.executeScript(allFrames) 失败');
    }
  }
  let injections = await run();
  const missing = (injections || []).some((item) => item && item.result && item.result.__bbMissing);
  if (missing) {
    try {
      await chrome.scripting.executeScript({
        target,
        world: 'ISOLATED',
        files: ['injected/page-lib.js'],
      });
    } catch {
 // 某些受限 frame 注入失败，忽略
    }
    injections = await run();
  }
  return (injections || []).map((item) => {
    if (!item) return { frameId: -1, error: 'empty injection' };
    if (item.error) return { frameId: item.frameId, error: String((item.error && item.error.message) || item.error) };
    const raw = item.result;
    if (!raw || typeof raw !== 'object') return { frameId: item.frameId, error: '页面侧返回非法结果' };
    if (raw.__bbMissing) return { frameId: item.frameId, error: '缺少页面能力库' };
    if (raw.ok === false) {
      return { frameId: item.frameId, error: (raw.error && raw.error.message) || '页面侧执行失败', code: raw.error && raw.error.code };
    }
    return { frameId: item.frameId, result: raw.result };
  });
}
