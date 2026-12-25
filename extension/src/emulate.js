// src/emulate.js —— 设备/时区/语言/地理仿真（chrome.debugger Emulation 域）
import { bridgeError } from './errors.js';
import { acquire, release, send } from './debugger.js';
import { sleep } from './tabs.js';
import { execPage } from './inject.js';
import { log } from './log.js';
import { bidiSend, findBidiContextForTab, isFirefoxBidiConnected } from './firefox-bidi.js';

const emulated = new Map(); // tabId -> 仿真前的真实视口快照

function requireTabId(params) {
  if (!params || !Number.isInteger(params.tabId)) {
    throw bridgeError('E_BAD_ARG', '缺少 tabId（由 daemon 注入）');
  }
  return params.tabId;
}

async function trySend(tabId, method, params, errors) {
  try {
    return await send(tabId, method, params);
  } catch (error) {
    const message = String((error && error.message) || error);
    log('CDP ' + method + ' 不支持或失败：' + message);
    if (Array.isArray(errors)) errors.push(method + ': ' + message);
    return null;
  }
}

/**
 * Firefox Enhanced Mode 的 locale 页面级兜底：Firefox 162 的 BiDi emulation.setLocaleOverride
 * 返回 invalid argument，因此同时覆盖 navigator.language/languages 与 Intl.DateTimeFormat 默认 locale。
 * 仅影响当前文档的 JS 可见值（非浏览器级 locale）。
 */
function firefoxEmulateLocaleHook(args = {}) {
  if (args.reset === true) {
    const h = globalThis.__BB_EMU_LOCALE__;
    if (h) {
      try {
        if (h.origLanguage !== undefined) Object.defineProperty(navigator, 'language', { get: () => h.origLanguage, configurable: true });
        if (h.origLanguages !== undefined) Object.defineProperty(navigator, 'languages', { get: () => h.origLanguages, configurable: true });
      } catch { /* ignore */ }
      if (h.origDTF) {
        try {
          Intl.DateTimeFormat = h.origDTF;
          if (h.origResolved) h.origDTF.prototype.resolvedOptions = h.origResolved;
        } catch { /* ignore */ }
      }
      delete globalThis.__BB_EMU_LOCALE__;
    }
    return { ok: true };
  }
  const h = globalThis.__BB_EMU_LOCALE__ || (globalThis.__BB_EMU_LOCALE__ = {});
  if (h.origLanguage === undefined) {
    h.origLanguage = navigator.language;
    h.origLanguages = Array.isArray(navigator.languages) ? [...navigator.languages] : [navigator.language];
  }
  h.locale = String(args.locale || 'en-US');
  try {
    Object.defineProperty(navigator, 'language', { get: () => h.locale, configurable: true });
    Object.defineProperty(navigator, 'languages', { get: () => [h.locale], configurable: true });
  } catch { /* ignore */ }
  if (!h.origDTF && typeof Intl !== 'undefined' && Intl.DateTimeFormat) {
    const Original = Intl.DateTimeFormat;
    h.origDTF = Original;
    h.origResolved = Original.prototype.resolvedOptions;
    function Patched(...params) {
      return new Original(...(params.length ? params : [h.locale]));
    }
    Patched.prototype = Original.prototype;
    try { Object.setPrototypeOf(Patched, Original); } catch { /* ignore */ }
    if (typeof Original.supportedLocalesOf === 'function') {
      try { Patched.supportedLocalesOf = Original.supportedLocalesOf.bind(Original); } catch { /* ignore */ }
    }
    Intl.DateTimeFormat = Patched;
    Original.prototype.resolvedOptions = function patchedResolvedOptions() {
      const result = h.origResolved.call(this);
      if (h.locale) result.locale = h.locale;
      return result;
    };
  }
  return { ok: true, locale: h.locale };
}

async function applyLocalePageHook(tabId, locale) {
  if (!Number.isInteger(tabId) || !locale) return false;
  try {
    const rows = await chrome.scripting.executeScript({ target: { tabId, frameIds: [0] }, world: 'MAIN', func: firefoxEmulateLocaleHook, args: [{ locale }] });
    return Boolean(rows && rows[0] && rows[0].result && rows[0].result.ok === true);
  } catch {
    return false;
  }
}

async function resetLocalePageHook(tabId) {
  if (!Number.isInteger(tabId)) return;
  try {
    await chrome.scripting.executeScript({ target: { tabId, frameIds: [0] }, world: 'MAIN', func: firefoxEmulateLocaleHook, args: [{ reset: true }] });
  } catch {
    // ignore
  }
}

/** Firefox Enhanced Mode：经本地 BiDi 代理做真实设备/UA/locale/viewport 等仿真。 */
async function emulateBidi(context, params, tabId) {
  const errors = [];
  const applied = {};
  const bidi = async (method, payload) => {
    try {
      return await bidiSend(method, { context, ...payload });
    } catch (error) {
      errors.push(method + ': ' + String((error && error.message) || error));
      return null;
    }
  };
  if (params.reset === true) {
    await bidi('browsingContext.setViewport', { viewport: null, devicePixelRatio: null });
    await bidi('emulation.setUserAgentOverride', { userAgent: null });
    await bidi('emulation.setLocaleOverride', { locale: null });
    await bidi('emulation.setTimezoneOverride', { timezone: null });
    await bidi('emulation.setGeolocationOverride', { coordinates: null });
    await resetLocalePageHook(tabId);
    return { ok: true, reset: true, applied, errors, mode: 'bidi' };
  }
  if (params.viewport && typeof params.viewport === 'object') {
    const width = Math.round(Number(params.viewport.width));
    const height = Math.round(Number(params.viewport.height));
    if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
      throw bridgeError('E_BAD_ARG', 'viewport 需要正的 width/height');
    }
    const scale = Number(params.viewport.deviceScaleFactor);
    const dpr = Number.isFinite(scale) && scale > 0 ? scale : 1;
    const result = await bidi('browsingContext.setViewport', { viewport: { width, height }, devicePixelRatio: dpr });
    if (result !== null || errors.length === 0) applied.viewport = { width, height, deviceScaleFactor: dpr };
  }
  if (typeof params.userAgent === 'string' && params.userAgent) {
    const result = await bidi('emulation.setUserAgentOverride', { userAgent: params.userAgent });
    if (result !== null) applied.userAgent = params.userAgent;
  }
  const acceptLanguage = typeof params.acceptLanguage === 'string' && params.acceptLanguage ? params.acceptLanguage : '';
  const locale = typeof params.locale === 'string' && params.locale ? params.locale : (acceptLanguage ? acceptLanguage.split(',')[0].trim() : '');
  if (locale) {
    const result = await bidi('emulation.setLocaleOverride', { locale });
    if (result !== null) {
      applied.locale = locale;
      if (acceptLanguage) applied.acceptLanguage = acceptLanguage;
    } else {
      // Firefox 162 BiDi 不支持 locale 覆盖：用页面级 hook 提供可观察的 locale 值。
      const hooked = await applyLocalePageHook(tabId, locale);
      if (hooked) {
        applied.locale = locale;
        applied.locale_via = 'page-hook';
        if (acceptLanguage) applied.acceptLanguage = acceptLanguage;
        for (let i = errors.length - 1; i >= 0; i -= 1) {
          if (String(errors[i]).startsWith('emulation.setLocaleOverride:')) errors.splice(i, 1);
        }
      }
    }
  }
  if (typeof params.timezone === 'string' && params.timezone) {
    const result = await bidi('emulation.setTimezoneOverride', { timezone: params.timezone });
    if (result !== null) applied.timezone = params.timezone;
  }
  if (params.geolocation === null) {
    await bidi('emulation.setGeolocationOverride', { coordinates: null });
    applied.geolocation = null;
  } else if (params.geolocation && typeof params.geolocation === 'object') {
    const latitude = Number(params.geolocation.latitude);
    const longitude = Number(params.geolocation.longitude);
    if (!Number.isFinite(latitude) || !Number.isFinite(longitude)) {
      throw bridgeError('E_BAD_ARG', 'geolocation 需要 latitude/longitude');
    }
    const accuracy = Number(params.geolocation.accuracy);
    const result = await bidi('emulation.setGeolocationOverride', {
      coordinates: { latitude, longitude, accuracy: Number.isFinite(accuracy) && accuracy > 0 ? accuracy : 1 },
    });
    if (result !== null) applied.geolocation = { latitude, longitude };
  }
  if (params.touch === true) {
    // 与外部实现一致：Firefox 不支持 touch 仿真。
    throw bridgeError('E_NOT_SUPPORTED', 'Firefox 不支持 touch 仿真');
  }
  if (params.touch === false) applied.touch = false;
  return { ok: true, applied, errors, mode: 'bidi' };
}

export async function emulate(params = {}) {
  const tabId = requireTabId(params);
  if (isFirefoxBidiConnected()) {
    const tab = await chrome.tabs.get(tabId).catch(() => null);
    const context = tab ? await findBidiContextForTab(tab).catch(() => null) : null;
    if (context) return emulateBidi(context, params, tabId);
  }

  if (params.reset === true) {
    const errors = [];
    const before = await execPage(tabId, 'page-metrics', {}).catch(() => null);
    for (let attempt = 0; attempt < 5; attempt += 1) {
      await trySend(tabId, 'Emulation.clearDeviceMetricsOverride', {}, errors);
      await trySend(tabId, 'Emulation.setDeviceMetricsOverride', {
        width: 0,
        height: 0,
        deviceScaleFactor: 0,
        mobile: false,
      }, errors);
      await trySend(tabId, 'Emulation.clearGeolocationOverride', {}, errors);
      await trySend(tabId, 'Network.setUserAgentOverride', { userAgent: '' }, errors);
      await trySend(tabId, 'Emulation.setTouchEmulationEnabled', { enabled: false }, errors);
      await trySend(tabId, 'Emulation.setTimezoneOverride', { timezoneId: '' }, errors);
      await trySend(tabId, 'Emulation.setLocaleOverride', { locale: '' }, errors);
      await sleep(150);
      const probe = await execPage(tabId, 'page-metrics', {}).catch(() => null);
      if (!before || !probe || probe.innerWidth !== before.innerWidth) break;
    }
    let after = await execPage(tabId, 'page-metrics', {}).catch(() => null);
    const snapshot = emulated.get(tabId);
 // Edge 实测：clearDeviceMetricsOverride 返回成功但渲染进程可能卡在仿真尺寸。
 // 这时用仿真前的真实视口再覆盖一次，保证页面回到原始布局。
    if (snapshot && after && before && after.innerWidth === before.innerWidth && after.innerWidth !== snapshot.innerWidth) {
      await trySend(tabId, 'Emulation.setDeviceMetricsOverride', {
        width: snapshot.innerWidth,
        height: snapshot.innerHeight,
        deviceScaleFactor: snapshot.dpr || 1,
        mobile: false,
      }, errors);
      await sleep(150);
      after = await execPage(tabId, 'page-metrics', {}).catch(() => after);
    }
    emulated.delete(tabId);
    await release(tabId, 'emulate').catch(() => {});
    return {
      ok: true,
      reset: true,
      innerWidthBefore: before ? before.innerWidth : null,
      innerWidthAfter: after ? after.innerWidth : null,
      restoredTo: snapshot ? snapshot.innerWidth : null,
      errors,
    };
  }

  await acquire(tabId, 'emulate');
  if (!emulated.has(tabId)) {
    const snapshot = await execPage(tabId, 'page-metrics', {}).catch(() => null);
    if (snapshot) {
      emulated.set(tabId, {
        innerWidth: snapshot.innerWidth,
        innerHeight: snapshot.innerHeight,
        dpr: snapshot.dpr || 1,
      });
    }
  }
  const applied = {};

  if (params.viewport && typeof params.viewport === 'object') {
    const width = Number(params.viewport.width);
    const height = Number(params.viewport.height);
    if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
      throw bridgeError('E_BAD_ARG', 'viewport 需要正的 width/height');
    }
    const scale = Number(params.viewport.deviceScaleFactor);
    await send(tabId, 'Emulation.setDeviceMetricsOverride', {
      width: Math.round(width),
      height: Math.round(height),
      deviceScaleFactor: Number.isFinite(scale) && scale > 0 ? scale : 1,
      mobile: params.viewport.mobile === true,
    });
    applied.viewport = { width: Math.round(width), height: Math.round(height) };
  }

  if (typeof params.userAgent === 'string' && params.userAgent) {
    await trySend(tabId, 'Network.setUserAgentOverride', {
      userAgent: params.userAgent,
      acceptLanguage: typeof params.acceptLanguage === 'string' && params.acceptLanguage ? params.acceptLanguage : undefined,
      platform: typeof params.platform === 'string' && params.platform ? params.platform : undefined,
    });
    applied.userAgent = params.userAgent;
    if (params.acceptLanguage) applied.acceptLanguage = params.acceptLanguage;
  } else if (typeof params.acceptLanguage === 'string' && params.acceptLanguage) {
    await trySend(tabId, 'Network.setUserAgentOverride', { userAgent: '', acceptLanguage: params.acceptLanguage });
    applied.acceptLanguage = params.acceptLanguage;
  }

  if (params.touch === true) {
    const maxTouchPoints = Number(params.maxTouchPoints);
    const points = Number.isFinite(maxTouchPoints) && maxTouchPoints > 0 ? Math.min(10, Math.round(maxTouchPoints)) : 5;
    await trySend(tabId, 'Emulation.setTouchEmulationEnabled', { enabled: true, maxTouchPoints: points });
    applied.touch = true;
    applied.maxTouchPoints = points;
  } else if (params.touch === false) {
    await trySend(tabId, 'Emulation.setTouchEmulationEnabled', { enabled: false });
    applied.touch = false;
  }

  if (typeof params.timezone === 'string' && params.timezone) {
    await send(tabId, 'Emulation.setTimezoneOverride', { timezoneId: params.timezone });
    applied.timezone = params.timezone;
  }

  if (typeof params.locale === 'string' && params.locale) {
    await trySend(tabId, 'Emulation.setLocaleOverride', { locale: params.locale });
    applied.locale = params.locale;
  }

  if (params.geolocation === null) {
    await trySend(tabId, 'Emulation.clearGeolocationOverride', {});
    applied.geolocation = null;
  } else if (params.geolocation && typeof params.geolocation === 'object') {
    const latitude = Number(params.geolocation.latitude);
    const longitude = Number(params.geolocation.longitude);
    if (!Number.isFinite(latitude) || !Number.isFinite(longitude)) {
      throw bridgeError('E_BAD_ARG', 'geolocation 需要 latitude/longitude');
    }
    const accuracy = Number(params.geolocation.accuracy);
    await send(tabId, 'Emulation.setGeolocationOverride', {
      latitude,
      longitude,
      accuracy: Number.isFinite(accuracy) && accuracy > 0 ? accuracy : 1,
    });
    applied.geolocation = { latitude, longitude };
  }

  return { ok: true, applied };
}

export function forgetEmulateTab(tabId) {
  emulated.delete(tabId);
  release(tabId, 'emulate').catch(() => {});
}
