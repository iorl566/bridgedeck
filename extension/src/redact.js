// src/redact.js —— 网络/调试证据脱敏（独立实现）
//
// 登录表单的密码字段名不只 password/passwd/pwd。部分站点
// 登录/注册表单只写 pass，账户/重置/注册表单还会出现 current_pass、userPass、
// db-pass、pass1、new_password2、pass_confirmation 等组合写法。这里按“字段名分段”
// 精确判定，既覆盖这些写法，也避免把 passport、bypass、pass_through、passes 这类
// 只含 pass 的普通词误判为密码而把证据整段抹掉。
// 判定函数 isSecretKeyName / isPasswordFieldName 同时被 lib/debug-redact.js 复用，
// 保证网络证据与调试持久化两层口径一致。
const SECRET_HEADERS = new Set([
  'authorization', 'proxy-authorization', 'cookie', 'set-cookie',
  'x-api-key', 'x-auth-token', 'x-csrf-token', 'x-xsrf-token',
]);
const SECRET_KEYS = new Set([
  'password', 'passwd', 'pwd', 'token', 'access_token', 'refresh_token',
  'id_token', 'secret', 'client_secret', 'api_key', 'apikey', 'authorization',
  'cookie', 'set-cookie', 'session', 'sessionid', 'otp', 'one-time-code',
]);
const REDACTED = '[redacted]';

// 密码词：作为独立段出现即视为密码字段（password_confirmation、old_pwd、passcode1…）。
const PASSWORD_WORDS = new Set(['password', 'passwd', 'passcode', 'passphrase', 'pwd', 'privatekey']);
// pass 的确认/校验后缀：pass_confirmation、pass_confirm、pass_check、pass_repeat…
const PASS_CONFIRM_WORDS = new Set(['confirm', 'confirmation', 'confirmed', 'check', 'repeat', 'retype', 'verify', 'again']);
// pass_word / pass_words / pass_phrase 与 password / passphrase 同义。
const PASS_WORD_PARTS = new Set(['word', 'words', 'phrase']);
// by-pass / by_pass / byPass 是 bypass 的连字符/驼峰变体，保留。
const PASS_KEEP_PREFIXES = new Set(['by']);

/**
 * 规范化键名：驼峰拆段 + 小写。
 * - userPass → user_pass；DBPass → db_pass；newPassword → new_password
 * - 保留 . [ ] - _ 供后续按路径/段切分
 */
function normalizeKeyText(name) {
  return String(name == null ? '' : name)
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .toLowerCase();
}

/**
 * 把键名切成 token 列表：先按路径（. [ ]）拆，再按 _ - 空白拆，末尾数字剥掉。
 * 例：user[0][newPassword] → user / 0 / new / password；pass1 → pass / "1"。
 */
function keyTokens(name) {
  const tokens = [];
  for (const part of normalizeKeyText(name).split(/[.[\]]+/)) {
    for (const raw of part.split(/[_\-\s]+/)) {
      if (!raw) continue;
      const match = /^([a-z]+)(\d*)$/.exec(raw);
      tokens.push(match ? match[1] : raw);
    }
  }
  return tokens;
}

/**
 * 密码类字段名判定（大小写、下划线、连字符、驼峰、方括号路径均适用）。
 *
 * 脱敏：
 * - 密码词独立成段：password、passwd、pwd、passcode、passphrase（可带数字/后缀，
 *   如 password1、new_password2、password_confirmation、old_pwd、confirmPassword）；
 * - pass 位于末尾（可带确认数字）：pass、current_pass、userPass、db-pass、pass1、pass2；
 * - pass 后接确认/校验词：pass_confirmation、pass_confirm、pass_check、pass_repeat；
 * - pass_word / pass_words / pass_phrase。
 * 不脱敏：
 * - passport、passport_number、passportNo、passes、passive、compass 等；
 * - pass_through、pass-through（pass 后接非确认词）；
 * - bypass、by-pass、byPass（by 前缀）。
 */
export function isPasswordFieldName(name) {
  const tokens = keyTokens(name);
  for (let index = 0; index < tokens.length; index += 1) {
    const base = tokens[index];
    if (PASSWORD_WORDS.has(base)) return true;
    const next = tokens[index + 1] || '';
    // 外部 main Unreleased 对齐：private_key / sshPrivateKey / privateKey 等私钥字段脱敏；
    // public_key / passport / private_message 不在此规则内。
    if (base === 'private' && next === 'key') return true;
    if (PASS_WORD_PARTS.has(base)) {
      // pass_word / pass_word1 / pass_word_confirmation；pass_word_x 保留。
      if (tokens[index - 1] === 'pass') {
        const after = tokens[index + 1];
        if (!after || PASS_CONFIRM_WORDS.has(after) || /^\d+$/.test(after)) return true;
      }
      continue;
    }
    if (base !== 'pass') continue;
    if (!next) {
      // 末尾的 pass：by-pass / by_pass / byPass 视为 bypass，保留。
      const prev = tokens[index - 1];
      if (prev && PASS_KEEP_PREFIXES.has(prev)) continue;
      return true;
    }
    if (PASS_CONFIRM_WORDS.has(next)) return true;
    if (/^\d+$/.test(next)) return true;
    if (PASS_WORD_PARTS.has(next)) {
      const after = tokens[index + 2];
      if (!after || PASS_CONFIRM_WORDS.has(after) || /^\d+$/.test(after)) return true;
    }
    // pass 后接其它词（pass_through、pass_port、pass_word_x 等）：不是密码字段，保留。
  }
  return false;
}

/** 精确敏感键名判定：既有精确键集合 + 密码类字段名规则。 */
export function isSecretKeyName(name) {
  const text = String(name == null ? '' : name);
  if (!text.trim()) return false;
  return SECRET_KEYS.has(text.trim().toLowerCase()) || isPasswordFieldName(text);
}

export function redactHeaders(headers) {
  if (!headers || typeof headers !== 'object') return headers;
  const out = Array.isArray(headers) ? [] : {};
  for (const [key, value] of Object.entries(headers)) {
    out[key] = SECRET_HEADERS.has(String(key).toLowerCase()) || isSecretKeyName(key) ? REDACTED : value;
  }
  return out;
}

function decodeKeyCandidate(rawKey) {
  const text = String(rawKey == null ? '' : rawKey);
  // 只对可能被 URL 编码的表单键名解码；普通键名原样返回，避免误改。
  if (!/%[0-9a-f]{2}|\+/i.test(text)) return text;
  try {
    return decodeURIComponent(text.replace(/\+/g, ' '));
  } catch {
    return text;
  }
}

export function redactUrl(raw) {
  const value = String(raw == null ? '' : raw);
  try {
    const url = new URL(value);
    for (const key of [...url.searchParams.keys()]) {
      if (isSecretKeyName(key)) url.searchParams.set(key, REDACTED);
    }
    return url.toString();
  } catch {
    // 非法 URL（如调试文本里的不完整地址）：逐段检查 query 键名，保留原始编码与顺序。
    return value.replace(/([?&])([^=&#?]+)=([^&#]*)/g, (match, separator, rawKey) => {
      const key = decodeKeyCandidate(rawKey);
      return isSecretKeyName(key) ? separator + rawKey + '=' + REDACTED : match;
    });
  }
}

function redactJsonNode(node) {
  if (Array.isArray(node)) return node.map(redactJsonNode);
  if (node && typeof node === 'object') {
    const out = {};
    for (const [key, item] of Object.entries(node)) {
      out[key] = isSecretKeyName(key) ? REDACTED : redactJsonNode(item);
    }
    return out;
  }
  return node;
}

// 旧版文本回退按“词根结尾”命中：csrf_token / x-auth-token / my_secret / set-cookie 等
// 以固定词根结尾的键都会脱敏（token_count、sessionCount 不结尾，仍保留）。
// 这里保留该后缀行为，避免收窄 pass 时把既有 token/secret/cookie 文本脱敏弄丢。
const LEGACY_TEXT_SECRET_SUFFIX = /(?:password|passwd|pwd|token|secret|api_key|apikey|authorization|cookie|session|otp)$/i;

// 非 JSON 文本里的键值对：裸键（可含路径/编码字符）或带引号的键，后接 : 或 =。
const TEXT_SECRET_PAIR = /(?:"((?:\\.|[^"\\]){1,200})"|'((?:\\.|[^'\\]){1,200})'|([A-Za-z0-9_\-\[\].%+]{1,200}))\s*([:=])\s*/g;
// 紧随其后的值：双引号串 / 单引号串 / 到 & 空白 , } 为止的裸值。
const TEXT_VALUE = /"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[^&\s,}]+/y;

/**
 * 对 form / query / 日志文本逐键替换敏感值。
 * 保留未命中键值对的原始字节、顺序与重复项；仅替换命中键的值。
 */
function redactTextPairs(value) {
  let out = '';
  let cursor = 0;
  TEXT_SECRET_PAIR.lastIndex = 0;
  let match;
  while ((match = TEXT_SECRET_PAIR.exec(value)) !== null) {
    const rawKey = match[1] !== undefined ? match[1] : match[2] !== undefined ? match[2] : match[3];
    const key = decodeKeyCandidate(rawKey);
    if (!isSecretKeyName(key) && !LEGACY_TEXT_SECRET_SUFFIX.test(key)) continue;
    TEXT_VALUE.lastIndex = TEXT_SECRET_PAIR.lastIndex;
    const valueMatch = TEXT_VALUE.exec(value);
    // 空值没有可泄露内容，保持原样（如 pass=&x=1）。
    if (!valueMatch) continue;
    const valueEnd = TEXT_VALUE.lastIndex;
    out += value.slice(cursor, TEXT_SECRET_PAIR.lastIndex) + REDACTED;
    cursor = valueEnd;
    TEXT_SECRET_PAIR.lastIndex = valueEnd;
  }
  out += value.slice(cursor);
  return out;
}

export function redactBody(text) {
  const value = String(text == null ? '' : text);
  if (!value) return value;
  const trimmed = value.trim();
  if (trimmed.startsWith('{') || trimmed.startsWith('[')) {
    try {
      return JSON.stringify(redactJsonNode(JSON.parse(trimmed)));
    } catch {
      // 不是合法 JSON，退回文本规则
    }
  }
  return redactTextPairs(value);
}
