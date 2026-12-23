/**
 * Recognisers for fields that must never be recorded verbatim.
 *
 * An `autocomplete` value is an ASCII-whitespace separated token list such as
 * `section-login current-password webauthn`. Only individual tokens carry
 * meaning, so matching the raw string would miss hints wrapped in extra tokens
 * and could also produce false positives. Both the JavaScript predicate below
 * and the generated CSS selector are derived from the same token set so a page
 * probe and the recording path agree on what counts as sensitive.
 *
 * 0.7.1 对齐（Fixed #17）：页面点“显示密码”把 `type=password` 改成 `type=text`
 * 后，字段名/`id` 仍可能表明它是密码（`password` / `passwd` / `passcode` /
 * `pwd`，以及 `current_pass`、`userPass`、`new_password2` 这类复合名）。这里
 * 提供与页面内 `10-state-util.part` 完全同口径的纯函数，供 DOMSnapshot 事实
 * 解码等扩展侧路径复用；`passport` / `bypass` / `pass_through` 不匹配。
 */

/** Autocomplete tokens that name a secret field. */
const SECRET_FIELDS = new Set(['current-password', 'new-password', 'one-time-code']);
/** Extra secret tokens the fill/observe paths have always withheld. */
const SECRET_WORDS = new Set(['otp', 'csc', 'cvc', 'cvv']);
/** Additional autocomplete values seen in the wild (kept from the observe path). */
const SECRET_FRAGMENTS = ['password', 'token', 'secret', 'one-time-code'];

/**
 * Marks an input whose type was switched away from "password" during recording,
 * so the recorder can recognise it after the type change and restore it later.
 */
export const RECORD_PASSWORD_ATTRIBUTE = 'data-bb-record-password';

/**
 * True when an autocomplete attribute names a credential, code or card field.
 * The value is an ASCII-whitespace token list, so match each token rather than
 * the whole string. Matching is case-insensitive, `cc-*` card tokens are treated
 * as sensitive, and a missing value is not sensitive.
 *
 * @param {string | null | undefined} value Raw `autocomplete` attribute value.
 * @returns {boolean} True when any token identifies a secret field.
 */
export function sensitiveAutocomplete(value) {
  return (value ?? '')
    .toLowerCase()
    .split(/[\t\n\f\r ]+/)
    .some(
      (token) =>
        token !== '' &&
        (token.startsWith('cc-') ||
          SECRET_FIELDS.has(token) ||
          SECRET_WORDS.has(token) ||
          SECRET_FRAGMENTS.some((fragment) => token.includes(fragment))),
    );
}

const PASSWORD_LIKE_TOKENS = ['password', 'passwd', 'passcode', 'passphrase', 'pwd'];
// `pass` as a final word or before a confirmation/word token: current_pass, userPass,
// db-pass, pass1, pass_confirmation, pass_word. Mirrors the F19 evidence rule
// (extension/src/redact.js `isPasswordFieldName`) so the VOM/record paths agree with it.
const PASS_CONFIRM_WORDS = new Set(['confirm', 'confirmation', 'confirmed', 'check', 'repeat', 'retype', 'verify', 'again']);
const PASS_WORD_PARTS = new Set(['word', 'words', 'phrase']);
// by-pass / by_pass / byPass are bypass variants and stay normal.
const PASS_KEEP_PREFIXES = new Set(['by']);

/** Split a field name/id into words: camelCase, brackets, dots, underscores and separators. */
function fieldNameTokens(value) {
  return String(value == null ? '' : value)
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .map((token) => token.replace(/\d+$/, ''))
    .filter(Boolean);
}

function fieldNamePartSensitive(value) {
  const tokens = fieldNameTokens(value);
  for (let index = 0; index < tokens.length; index += 1) {
    const base = tokens[index];
    // password/passwd/passcode/passphrase/pwd anywhere in a word (0.7.1 #17 matches the
    // substring): new_password2, password_confirmation, login-pwd, mypassword.
    if (PASSWORD_LIKE_TOKENS.some((like) => base.includes(like))) return true;
    if (base !== 'pass') continue;
    const next = tokens[index + 1] || '';
    if (!next) {
      // Final `pass`: current_pass, userPass, db-pass, pass1. `bypass`/`byPass`/`by-pass` stay normal.
      const prev = tokens[index - 1];
      if (prev && PASS_KEEP_PREFIXES.has(prev)) continue;
      return true;
    }
    if (PASS_CONFIRM_WORDS.has(next)) return true;
    if (PASS_WORD_PARTS.has(next)) {
      const after = tokens[index + 2];
      if (!after || PASS_CONFIRM_WORDS.has(after)) return true;
    }
    // `pass` followed by another word (pass_through, pass_port, pass_word_x): not a password field.
  }
  return false;
}

/**
 * True when a field's `name` or `id` looks like a password field. Covers
 * `password` / `passwd` / `passcode` / `passphrase` / `pwd` anywhere in a word
 * (`new_password2`, `password_reset_email`), `pass` as a final word
 * (`current_pass`, `userPass`, `db-pass`, `pass1`) and `pass` before a
 * confirmation/word token (`pass_confirmation`, `pass_word`). `passport`,
 * `bypass`, `byPass`, `pass_through` and `passes` do not match.
 *
 * @param {string | null | undefined} name `name` attribute.
 * @param {string | null | undefined} id `id` attribute.
 * @returns {boolean} True when the field is named like a password.
 */
export function sensitiveFieldName(name, id) {
  return fieldNamePartSensitive(name) || fieldNamePartSensitive(id);
}

/**
 * True for a text input (or textarea) named or id'd like a password: a "show
 * password" toggle switches `type="password"` to `type="text"`, so the type
 * alone stops hiding it. Only text inputs count, so an email or search field
 * that mentions a password keeps its value (`password_reset_email` stays
 * readable). Textareas have no password type, so their name/id is the only hint.
 *
 * @param {string} tag Lowercase or uppercase tag name.
 * @param {Readonly<Record<string, string | undefined>>} attrs Attribute map.
 * @returns {boolean} True when the control's name/id marks it as a password input.
 */
export function revealedPasswordInput(tag, attrs = {}) {
  const tagName = String(tag ?? '').toLowerCase();
  if (tagName !== 'input' && tagName !== 'textarea') return false;
  if (tagName === 'input') {
    const type = String(attrs.type ?? '').trim().toLowerCase();
    if (type !== '' && type !== 'text') return false;
  }
  return sensitiveFieldName(attrs.name, attrs.id);
}

/**
 * True when a control's value must be masked: password inputs, recording-marked
 * fields, sensitive autocomplete tokens and password-like names/ids. Only
 * `input` and `textarea` hold values; contenteditable hosts and other elements
 * are not covered.
 *
 * @param {string} tag Tag name.
 * @param {Readonly<Record<string, string | undefined>>} attrs Attribute map.
 * @returns {boolean} True when the value must be replaced with `********`.
 */
export function isSensitiveValueField(tag, attrs = {}) {
  const tagName = String(tag ?? '').toLowerCase();
  if (tagName !== 'input' && tagName !== 'textarea') return false;
  const type = String(attrs.type ?? '').trim().toLowerCase();
  if (tagName === 'input' && type === 'password') return true;
  const recordMark = attrs[RECORD_PASSWORD_ATTRIBUTE];
  if (recordMark !== undefined && recordMark !== null) return true;
  if (sensitiveAutocomplete(attrs.autocomplete)) return true;
  return revealedPasswordInput(tagName, attrs);
}

/** The same match as CSS, for probes that run in the page and cannot import this module. */
export const SENSITIVE_AUTOCOMPLETE_SELECTOR = [
  ...[...SECRET_FIELDS].map((token) => `[autocomplete~="${token}" i]`),
  ...[...SECRET_WORDS].map((token) => `[autocomplete~="${token}" i]`),
  '[autocomplete^="cc-" i]',
  '[autocomplete*=" cc-" i]',
  '[autocomplete*="password" i]',
  '[autocomplete*="token" i]',
  '[autocomplete*="secret" i]',
].join(',');
