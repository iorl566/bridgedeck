// Builds rust/bb-format/tests/cases.json from the functions exported by
// cli/lib/format.mjs. Every expected value is computed by running the JS module
// here, so the Rust integration test compares the port with the original
// functions on the same inputs.
//
// Local-time cases are generated and compared under TZ=Asia/Shanghai. The
// script pins that zone itself and fails if the runtime did not switch to it.
// formatTime(0) and formatTime(NaN) fall back to the current clock through
// `Number(ts) || Date.now()`, so they are deliberately not part of the corpus.
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as format from '../../cli/lib/format.mjs';

const TIMEZONE = 'Asia/Shanghai';
process.env.TZ = TIMEZONE;

const zoneProbe = new Date(1704067200000);
if (zoneProbe.getTimezoneOffset() !== -480 || zoneProbe.getHours() !== 8) {
  throw new Error(`cases require ${TIMEZONE} (UTC+08:00), got offset ${zoneProbe.getTimezoneOffset()}`);
}

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..', '..');
const outputPath = path.join(repoRoot, 'rust', 'bb-format', 'tests', 'cases.json');

const FUNCTION_NAMES = [
  'charWidth',
  'textWidth',
  'padEndWidth',
  'truncateText',
  'renderTable',
  'formatUptime',
  'formatTime',
  'formatLease',
  'formatBytes',
];

const cases = [];
const seen = new Set();

function encodeValue(value) {
  if (typeof value === 'number') {
    if (Number.isNaN(value)) return { $f64: 'NaN' };
    if (value === Infinity) return { $f64: 'Infinity' };
    if (value === -Infinity) return { $f64: '-Infinity' };
    if (Object.is(value, -0)) return { $f64: '-0' };
    return value;
  }
  if (typeof value === 'string') return value;
  if (Array.isArray(value)) return value.map(encodeValue);
  throw new TypeError(`unsupported case argument: ${String(value)}`);
}

function hasLoneSurrogate(value) {
  for (let index = 0; index < value.length; index += 1) {
    const unit = value.charCodeAt(index);
    if (unit >= 0xd800 && unit <= 0xdbff) {
      const next = value.charCodeAt(index + 1);
      if (!(next >= 0xdc00 && next <= 0xdfff)) return true;
      index += 1;
    } else if (unit >= 0xdc00 && unit <= 0xdfff) {
      return true;
    }
  }
  return false;
}

function utf16Units(value) {
  const units = [];
  for (let index = 0; index < value.length; index += 1) {
    units.push(value.charCodeAt(index));
  }
  return units;
}

// The runtime's UTF-8 encoder replaces an unpaired surrogate with U+FFFD,
// which is exactly the byte sequence the CLI emits for such a string.
function printable(value) {
  return Buffer.from(value, 'utf8').toString('utf8');
}

function add(fn, args, note) {
  const encodedArgs = args.map(encodeValue);
  const key = `${fn}:${JSON.stringify(encodedArgs)}`;
  if (seen.has(key)) return;
  seen.add(key);

  const raw = format[fn](...args);
  const entry = { fn, args: encodedArgs };
  let loneSurrogate = false;
  if (typeof raw === 'number') {
    if (!Number.isFinite(raw)) throw new Error(`${fn} returned a non-finite width`);
    entry.expected = raw;
  } else if (typeof raw === 'string') {
    if (fn === 'truncateText') {
      const units = utf16Units(raw);
      const display = printable(raw);
      if (hasLoneSurrogate(display)) throw new Error(`${fn} produced an unpaired surrogate`);
      entry.expected = display;
      entry.expectedUtf16 = units;
      loneSurrogate = hasLoneSurrogate(raw);
    } else {
      if (hasLoneSurrogate(raw)) throw new Error(`${fn} returned an unpaired surrogate`);
      entry.expected = raw;
    }
  } else {
    throw new Error(`${fn} returned ${typeof raw}`);
  }
  const notes = [];
  if (note) notes.push(note);
  if (loneSurrogate) notes.push('cut splits a surrogate pair; the display form uses U+FFFD');
  if (notes.length > 0) entry.note = notes.join('; ');
  cases.push(entry);
}

// --- charWidth ------------------------------------------------------------

// Every edge of every wide range plus the code point just outside it.
const widthBoundaries = [
  0x10ff, 0x1100, 0x115f, 0x1160,
  0x2e7f, 0x2e80, 0xa4cf, 0xa4d0,
  0xabff, 0xac00, 0xd7a3, 0xd7a4,
  0xf8ff, 0xf900, 0xfaff, 0xfb00,
  0xfe2f, 0xfe30, 0xfe4f, 0xfe50,
  0xfeff, 0xff00, 0xff60, 0xff61,
  0xffdf, 0xffe0, 0xffe6, 0xffe7,
  0x1f2ff, 0x1f300, 0x1f9ff, 0x1fa00,
];
for (const code of widthBoundaries) {
  const label = `U+${code.toString(16).toUpperCase().padStart(4, '0')}`;
  add('charWidth', [String.fromCodePoint(code)], label);
}

const charSamples = [
  ['', 'empty string'],
  ['a', 'ASCII'],
  ['ab', 'only the first code point is inspected'],
  ['中文', 'CJK: first code point only'],
  ['😀', 'emoji is one code point outside the BMP'],
  ['😀a', 'only the first code point is inspected'],
  ['🇨', 'regional indicator'],
  ['🇨🇳', 'flag sequence: first regional indicator only'],
  ['❤', 'heavy black heart'],
  ['❤️', 'heart + variation selector'],
  ['1️⃣', 'keycap sequence: first code point only'],
  ['\u200d', 'zero-width joiner'],
  ['\u0301', 'combining acute accent'],
  ['ｱ', 'halfwidth katakana'],
  ['Ａ', 'fullwidth Latin letter'],
  ['가', 'Hangul syllable'],
  ['ᄀ', 'Hangul Jamo'],
  ['\u{1f9ff}', 'last code point in the wide emoji range'],
  ['\u{1fa00}', 'first code point past the wide emoji range'],
  ['\u{10ffff}', 'highest Unicode code point'],
  ['\t', 'tab'],
  ['\n', 'newline'],
];
for (const [text, note] of charSamples) {
  add('charWidth', [text], note);
}

// --- textWidth ------------------------------------------------------------

const widthTexts = [
  ['', 'empty string'],
  ['abc', 'ASCII'],
  [' ', 'single space'],
  ['\t\n', 'tab and newline each count as one cell'],
  ['中文', 'CJK'],
  ['中文abc', 'CJK + ASCII'],
  ['😀', 'single emoji'],
  ['😀😀', 'two emoji'],
  ['😀a', 'emoji + ASCII'],
  ['a😀', 'ASCII + emoji'],
  ['👨‍👩‍👧', 'ZWJ family: three emoji code points and two joiners'],
  ['🇨🇳', 'flag: two regional indicators, each width 1'],
  ['❤️', 'heart + variation selector'],
  ['1️⃣', 'keycap sequence: three separate code points'],
  ['e\u0301', 'combining acute accent'],
  ['👍🏽', 'emoji + skin-tone modifier'],
  ['ｱＡ가ᄀ', 'halfwidth, fullwidth, Hangul syllable, Hangul Jamo'],
  ['\u00a0\u3000\ufeff\u200b', 'NBSP, ideographic space, BOM, zero-width space'],
  ['a\u0000b', 'NUL inside text'],
  ['中文😀abc', 'mixed scripts'],
  ['x'.repeat(200), 'long ASCII'],
  ['中'.repeat(100), 'long CJK'],
  ['😀'.repeat(100), 'long emoji'],
];
for (const [text, note] of widthTexts) {
  add('textWidth', [text], note);
}
add(
  'textWidth',
  [widthBoundaries.map((code) => String.fromCodePoint(code)).join('')],
  'all wide-range boundaries in one string',
);

// --- padEndWidth ----------------------------------------------------------

const padTexts = [
  ['', 'empty string'],
  ['abc', 'ASCII'],
  ['中文', 'CJK'],
  ['😀', 'emoji'],
  ['a中😀', 'mixed widths'],
  ['👨‍👩‍👧', 'ZWJ family width 8'],
  ['🇨🇳', 'flag width 2'],
  ['e\u0301', 'combining sequence width 2'],
  ['a\nb', 'newline inside the text'],
];
for (const [text, note] of padTexts) {
  const width = format.textWidth(text);
  const targets = [...new Set([0, width - 1, width, width + 1, width + 2, 8, 20])]
    .filter((target) => target >= 0)
    .sort((left, right) => left - right);
  for (const target of targets) {
    add('padEndWidth', [text, target], note);
  }
}
const longPadText = 'x'.repeat(50);
add('padEndWidth', [longPadText, 40], 'long text is wider than the target width');
add('padEndWidth', [longPadText, 50], 'long text exactly fills the target width');
add('padEndWidth', [longPadText, 60], 'long text is padded to the target width');
add('padEndWidth', ['中'.repeat(30), 62], 'long CJK text is padded by display cells');

// --- truncateText ---------------------------------------------------------

const truncateTexts = [
  ['', 'empty string'],
  ['a', 'single ASCII character'],
  ['abc', 'ASCII'],
  ['中文测试', 'CJK'],
  ['😀', 'single emoji'],
  ['😀abc', 'emoji + ASCII'],
  ['😀😀😀', 'three emoji'],
  ['a中😀b', 'mixed text with a surrogate pair in the middle'],
  ['🇨🇳x', 'flag + ASCII'],
  ['e\u0301x', 'combining sequence + ASCII'],
  ['abcdefghij'.repeat(10), 'long ASCII'],
  ['😀'.repeat(20), 'long emoji'],
];
for (const [text, note] of truncateTexts) {
  const length = text.length;
  const caps = [...new Set([0, 1, 2, 3, 4, 5, 6, length - 1, length, length + 1, 20])]
    .filter((cap) => cap >= 0)
    .sort((left, right) => left - right);
  for (const cap of caps) {
    add('truncateText', [text, cap], note);
  }
}

// --- renderTable ----------------------------------------------------------

const tables = [
  [['name', 'age'], [['alice', '30'], ['bob', '7']], 'ASCII columns'],
  [['名称', '值'], [['中文', '1'], ['a', '值']], 'CJK alignment'],
  [['emoji', 'w'], [['😀', '2'], ['中', '2'], ['🇨🇳', '2']], 'wide cells'],
  [[], [], 'empty headers and empty rows'],
  [['a'], [], 'empty rows return an empty string'],
  [[], [['a', 'b'], ['c']], 'empty header list still renders data rows'],
  [['a', 'b', 'c'], [['x'], ['y', 'z']], 'rows shorter than the header list'],
  [['a'], [['x', 'y', 'zz'], ['q']], 'extra cells beyond headers are not padded'],
  [['a', 'b'], [[], ['x', 'y']], 'empty row in the middle'],
  [['中文'], [['a']], 'wide header, narrow cell'],
  [['h'], [['  x  '], ['y\t']], 'trailing spaces and a tab are trimmed'],
  [
    ['h'],
    [['a\ufeff'], ['b\u0085'], ['c\u00a0'], ['d\u3000'], ['e\u200b']],
    'JavaScript trimEnd whitespace set, including U+FEFF and excluding U+0085',
  ],
  [['h'], [['   ']], 'whitespace-only cell trims to an empty line'],
  [['', ''], [['', '']], 'zero-width columns'],
  [[''], [['abc'], ['x']], 'empty header label with wider data'],
  [['x'], [['😀']], 'emoji cell sets the column width'],
  [['family'], [['👨‍👩‍👧']], 'ZWJ family width 8'],
  [['flag'], [['🇨🇳']], 'flag width 2'],
  [
    ['id', 'title', 'size'],
    [['1', 'short', '10 B'], ['2', '中文标题', '2.0 KB'], ['3', '😀 emoji', '1.0 MB']],
    'mixed widths and rows',
  ],
  [['a'], [['x', '中', '😀']], 'wide extra cells have no column width'],
  [['a'], [['x\ny']], 'newline inside a cell stays in the output'],
  [['h  '], [['x']], 'header with trailing spaces sets the column width'],
  [['name', 'name'], [['a', 'b']], 'duplicate headers'],
  [['a', 'b'], [['x', ''], ['', 'y'], ['x', 'y']], 'empty cells'],
];
for (const [headers, rows, note] of tables) {
  add('renderTable', [headers, rows], note);
}

// --- formatUptime ---------------------------------------------------------

for (const value of [
  0, 1, 999, 1000, 1500, 59999, 59999.9, 60000, 60001, 61000,
  119999, 120000, 3599999, 3600000, 3600001, 86399999, 86400000,
  90000000, 90061000, 1000000000, 1e15, 1e20, 1e300,
]) {
  add('formatUptime', [value]);
}
add('formatUptime', [-1], 'negative values clamp to zero');
add('formatUptime', [-999], 'negative values clamp to zero');
add('formatUptime', [-1000], 'negative values clamp to zero');
add('formatUptime', [-0.0], 'negative zero clamps to positive zero');
add('formatUptime', [-0.5], 'negative fraction clamps to zero');
add('formatUptime', [-Infinity], 'negative infinity clamps to zero');
add('formatUptime', [NaN], 'NaN propagates through the arithmetic');
add('formatUptime', [Infinity], 'infinity propagates, and its remainders are NaN');
add('formatUptime', [999.9], 'fractional seconds are floored');
add('formatUptime', [1000.9], 'fractional seconds are floored');
add('formatUptime', [60000.9], 'fractional seconds are floored');
add('formatUptime', [1e-7], 'tiny value floors to zero');
add('formatUptime', [5e-324], 'smallest positive f64 floors to zero');
add('formatUptime', [0.5], 'sub-second value floors to zero');

// --- formatTime -----------------------------------------------------------

function utcMillis(year, month, day, hour = 0, minute = 0, second = 0) {
  const date = new Date(0);
  date.setUTCFullYear(year, month - 1, day);
  date.setUTCHours(hour, minute, second, 0);
  return date.getTime();
}

const timeCases = [
  [utcMillis(2024, 1, 1, 0, 0, 0), 'new year, UTC+08:00'],
  [utcMillis(2023, 12, 31, 15, 59, 59), 'second before local new year'],
  [utcMillis(2023, 12, 31, 16, 0, 0), 'local new year'],
  [utcMillis(2023, 12, 31, 16, 0, 0) + 1, 'millisecond after local new year'],
  [utcMillis(2024, 2, 28, 15, 59, 59), 'second before leap day'],
  [utcMillis(2024, 2, 28, 16, 0, 0), 'leap day starts in +08:00'],
  [utcMillis(2024, 2, 29, 15, 59, 59), 'leap day ends in +08:00'],
  [utcMillis(2024, 2, 29, 16, 0, 0), 'day after leap day'],
  [utcMillis(2000, 2, 28, 16, 0, 0), 'leap day 2000'],
  [utcMillis(2000, 2, 29, 15, 59, 59), 'leap day 2000 ends'],
  [utcMillis(2100, 2, 28, 15, 59, 59), '2100 is not a leap year'],
  [utcMillis(2100, 2, 28, 16, 0, 0), '2100-03-01 starts in +08:00'],
  [utcMillis(2024, 12, 31, 15, 59, 59), 'second before the next year'],
  [utcMillis(2024, 12, 31, 16, 0, 0), 'next year starts in +08:00'],
  [utcMillis(2025, 1, 1, 0, 0, 0), 'local 2025-01-01 08:00:00'],
  [utcMillis(1970, 1, 1, 0, 0, 0) + 1, 'one millisecond after the epoch, local +08:00'],
  [utcMillis(1970, 1, 1, 0, 0, 0) - 1, 'one millisecond before the epoch'],
  [utcMillis(1988, 7, 1, 3, 0, 0), '1988 China daylight time (UTC+09:00)'],
  [utcMillis(1988, 7, 1, 18, 0, 0), '1988 daylight time crosses local midnight'],
  [utcMillis(1988, 1, 1, 4, 0, 0), '1988 winter (UTC+08:00)'],
  [utcMillis(2038, 1, 19, 4, 0, 0), '2038 boundary'],
  [utcMillis(9999, 12, 31, 15, 59, 59), 'far future'],
  [utcMillis(999, 6, 15, 12, 0, 0), 'year 999 is not zero-padded; local mean time +08:05:43'],
  [utcMillis(1000, 6, 15, 12, 0, 0), 'year 1000'],
  [utcMillis(99, 6, 15, 12, 0, 0), 'two-digit year is not zero-padded'],
  [utcMillis(10000, 1, 1, 0, 0, 0), 'five-digit year'],
  [utcMillis(1900, 1, 1, 0, 0, 0), 'local mean time +08:05:43'],
  [utcMillis(1901, 1, 1, 0, 0, 0), 'zone switches to +08:00'],
  [utcMillis(2024, 1, 1, 0, 0, 0) + 0.9, 'fractional milliseconds truncate toward zero'],
  [utcMillis(2024, 1, 1, 0, 0, 0) + 999.9, 'fractional milliseconds truncate toward zero'],
  [utcMillis(2024, 1, 1, 0, 0, 0) + 1000.9, 'fractional milliseconds truncate toward zero'],
  [0.5, 'positive fraction below one millisecond becomes the epoch'],
  [-0.5, 'negative fraction below one millisecond becomes the epoch'],
  [-1.5, 'negative fraction truncates toward zero'],
  [8_640_000_000_000_001, 'outside the JavaScript Date range'],
  [-8_640_000_000_000_001, 'outside the JavaScript Date range'],
  [Infinity, 'invalid Date'],
  [-Infinity, 'invalid Date'],
];
for (const [timestamp, note] of timeCases) {
  add('formatTime', [timestamp], note);
}

// --- formatLease ----------------------------------------------------------

const leaseNotes = new Map([
  [1150, 'toFixed(1): 1.15 rounds to 1.1'],
  [1250, 'toFixed(1): 1.25 rounds to 1.3'],
  [1350, 'toFixed(1): 1.35 rounds to 1.4'],
  [1450, 'toFixed(1): 1.45 rounds to 1.4'],
  [1550, 'toFixed(1): 1.55 rounds to 1.6'],
  [1650, 'toFixed(1): 1.65 rounds to 1.6'],
  [1750, 'toFixed(1): 1.75 rounds to 1.8'],
  [2050, 'toFixed(1): 2.05 uses the binary value'],
  [2550, 'toFixed(1): 2.55 uses the binary value'],
  [5995, 'toFixed(1): 5.995 uses the binary value'],
  [9994, 'toFixed(1): 9.994 rounds to 10.0'],
  [9995, 'toFixed(1): 9.995 uses the binary value'],
  [59949, 'toFixed(1): 59.949 rounds to 59.9'],
  [59950, 'toFixed(1): 59.95 uses the binary value'],
  [59999, 'toFixed(1): 59.999 rounds to 60.0'],
  [119500, 'rounded seconds reach 60'],
  [119999, 'rounded seconds reach 60'],
  [179999, 'rounded seconds reach 60'],
  [3599999, 'rounded seconds reach 60'],
  [1e-7, 'raw millisecond branch uses JavaScript exponent spelling'],
  [1e20, 'minute branch uses JavaScript number spelling'],
  [NaN, 'NaN becomes 0s'],
  [Infinity, 'infinity becomes Infinitym'],
  [-Infinity, 'negative infinity clamps to 0s'],
]);
for (const value of [
  0, -0.0, 0.5, 0.001, 0.000001, 1e-7, 5e-324,
  999, 999.9, 999.999, 999.9999999999999,
  1000, 1000.1, 1000.5, 1001, 1010, 1024, 1050,
  1150, 1250, 1350, 1450, 1550, 1650, 1750, 2050, 2550,
  5994, 5995, 9994, 9995, 9999, 10000,
  59949, 59950, 59999, 59999.9, 59999.99999999999,
  60000, 60000.5, 60001, 60499, 60500, 60501, 60999, 61000,
  119499, 119500, 119999, 120000, 150000, 179999, 180000,
  3599999, 3600000, 3600001, 86400000, 1000000, 1000000000,
  1e15, 1e20, 1e300,
  -1, -1000, -Infinity, Infinity, NaN,
]) {
  add('formatLease', [value], leaseNotes.get(value));
}

// --- formatBytes ----------------------------------------------------------

const byteNotes = new Map([
  [1177.6, 'toFixed(1): 1.15 KB uses the binary value'],
  [1280, 'toFixed(1): 1.25 KB rounds to 1.3'],
  [1382.4, 'toFixed(1): 1.35 KB rounds to 1.4'],
  [1484.8, 'toFixed(1): 1.45 KB rounds to 1.4'],
  [1587.2, 'toFixed(1): 1.55 KB rounds to 1.6'],
  [1689.6, 'toFixed(1): 1.65 KB rounds to 1.6'],
  [1792, 'toFixed(1): 1.75 KB rounds to 1.8'],
  [2304, 'toFixed(1): 2.25 KB rounds to 2.3'],
  [2611.2, 'toFixed(1): 2.55 KB uses the binary value'],
  [2713.6, 'toFixed(1): 2.65 KB uses the binary value'],
  [2816, 'toFixed(1): 2.75 KB rounds to 2.8'],
  [1205862.4, 'toFixed(1): 1.15 MB uses the binary value'],
  [1310720, 'toFixed(1): 1.25 MB rounds to 1.3'],
  [2673868.8, 'toFixed(1): 2.55 MB uses the binary value'],
  [1048575.9999999999, 'still below one megabyte; rounds to 1024.0 KB'],
  [1e21, 'toFixed(1) on an exact large quotient'],
  [1e100, 'toFixed(1) on a quotient at or above 1e21 uses exponent spelling'],
  [1e300, 'toFixed(1) on a huge quotient uses exponent spelling'],
  [NaN, 'NaN becomes 0 B'],
  [Infinity, 'infinity uses the megabyte branch'],
  [-Infinity, 'negative infinity stays in the byte branch'],
]);
for (const value of [
  0, -0.0, 0.5, 1, 1e-7, 0.000001, 5e-324,
  100, 1023, 1023.5, 1023.9, 1023.9999999999999,
  1024, 1024.1, 1024.999, 1100, 1177.6, 1280, 1382.4, 1484.8, 1587.2, 1689.6, 1792, 2048, 2304, 2611.2, 2713.6, 2816, 10240,
  99999, 100000, 1000000,
  1048575, 1048575.9999999999, 1048576, 1048577,
  1205862.4, 1310720, 2673868.8, 1073741823, 1073741824, 104857600,
  1e9, 1e12, 1e15, 1e18, 1e20, 1e21, 1e22, 1e100, 1e300,
  1.7976931348623157e308,
  -1, -1023, -1024, -1048576, -1e300,
  -Infinity, Infinity, NaN,
]) {
  add('formatBytes', [value], byteNotes.get(value));
}

// --- write ----------------------------------------------------------------

const counts = Object.fromEntries(FUNCTION_NAMES.map((name) => [name, 0]));
for (const entry of cases) {
  if (!(entry.fn in counts)) throw new Error(`case for unexpected function ${entry.fn}`);
  counts[entry.fn] += 1;
}
for (const name of FUNCTION_NAMES) {
  if (counts[name] === 0) throw new Error(`no cases for ${name}`);
}

const model = {
  schema: 1,
  source: 'cli/lib/format.mjs',
  generatedBy: 'rust/tools/gen-format-cases.mjs',
  timezone: TIMEZONE,
  count: cases.length,
  functions: counts,
  cases,
};
mkdirSync(path.dirname(outputPath), { recursive: true });
writeFileSync(outputPath, `${JSON.stringify(model, null, 2)}\n`, 'utf8');
console.log(`wrote ${outputPath}`);
console.log(`${cases.length} cases: ${FUNCTION_NAMES.map((name) => `${name}=${counts[name]}`).join(' ')}`);
