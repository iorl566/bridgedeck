// Builds the Node-recorded case corpora for rust/bb-jsstr and rust/bb-json.
//
// Every expected value comes from running the same JavaScript operation here:
// String.prototype.slice/charAt/charCodeAt/padStart/padEnd/repeat, the
// truncation expression used by the display helper, JSON.stringify, and
// `String(number)`. Nothing is copied from a fixture.
//
// JSON text cannot carry lone surrogates, NaN, Infinity, -0, bigint, Date,
// RegExp, Map, Set or a typed array, so the input side uses explicit
// descriptions:
//
//   * a string that is not well formed becomes {"$utf16": [units...]};
//   * a non-finite or negative-zero number becomes {"$num": "NaN"},
//     {"$num": "Infinity"}, {"$num": "-Infinity"} or {"$num": "-0"};
//   * JSON values become the runtime marker objects ($undefined, $bigint,
//     $date, $regexp, $bytes, $buffer, $map, $set, $object, $num, $utf16);
//   * raw JSON text is used where the insertion order of integer-like keys or
//     the JSON parser's own rounding is what is being tested;
//   * circular values and other object graphs become a small node/ref graph
//     so the Rust test can build a real cycle.
//
// Run from anywhere with: node rust/tools/gen-jsjson-cases.mjs
import { mkdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(HERE, '..', '..');
const JSSTR_PATH = path.join(REPO_ROOT, 'rust', 'bb-jsstr', 'tests', 'cases.json');
const JSON_PATH = path.join(REPO_ROOT, 'rust', 'bb-json', 'tests', 'cases.json');
const SOURCE = 'rust/tools/gen-jsjson-cases.mjs';

// --- shared encoders -------------------------------------------------------

const MARKERS = [
  '$undefined',
  '$utf16',
  '$num',
  '$bigint',
  '$date',
  '$regexp',
  '$bytes',
  '$buffer',
  '$map',
  '$set',
  '$object',
];

function hasLoneSurrogate(text) {
  for (const character of text) {
    const code = character.codePointAt(0);
    // A well-formed string never yields a surrogate code point from its
    // iterator; a lone surrogate does.
    if (code >= 0xd800 && code <= 0xdfff) return true;
  }
  return false;
}

function utf16Units(text) {
  const units = [];
  for (let index = 0; index < text.length; index += 1) units.push(text.charCodeAt(index));
  return units;
}

function fromUnits(units) {
  let out = '';
  for (let index = 0; index < units.length; index += 8192) {
    out += String.fromCharCode(...units.slice(index, index + 8192));
  }
  return out;
}

function encString(text) {
  return hasLoneSurrogate(text) ? { $utf16: utf16Units(text) } : text;
}

function encNumber(value) {
  if (Number.isNaN(value)) return { $num: 'NaN' };
  if (value === Infinity) return { $num: 'Infinity' };
  if (value === -Infinity) return { $num: '-Infinity' };
  if (Object.is(value, -0)) return { $num: '-0' };
  return value;
}

function single(value, key) {
  return value !== null && typeof value === 'object' && Object.keys(value).length === 1 && key in value;
}

function looksLikeMarker(value) {
  const keys = Object.keys(value);
  return keys.length === 1 && MARKERS.includes(keys[0]);
}

function isPlainObject(value) {
  if (value === null || typeof value !== 'object') return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

// The marker encoding used by the JavaScript bridge. It is repeated here
// rather than imported so the generator depends only on Node built-ins.
function enc(value, key = '', skipToJson = false) {
  if (value === undefined) return { $undefined: true };
  if (typeof value === 'bigint') return { $bigint: String(value) };
  if (typeof value === 'number') return encNumber(value);
  if (typeof value === 'string' && !value.isWellFormed()) return encString(value);
  if (value === null || typeof value !== 'object') return value;
  if (Array.isArray(value)) return value.map((item, index) => enc(item, String(index)));
  if (value instanceof Date) {
    return { $date: Number.isNaN(value.getTime()) ? 'Invalid' : value.toISOString() };
  }
  if (value instanceof RegExp) return { $regexp: { source: value.source, flags: value.flags } };
  if (typeof Buffer !== 'undefined' && Buffer.isBuffer(value)) return { $buffer: Array.from(value) };
  if (value instanceof Uint8Array) return { $bytes: Array.from(value) };
  if (value instanceof Map) return { $map: [...value].map(([k, x]) => [enc(k), enc(x)]) };
  if (value instanceof Set) return { $set: [...value].map((x) => enc(x)) };
  if (!skipToJson && typeof value.toJSON === 'function') return enc(value.toJSON(key), key, true);
  const plain = Object.fromEntries(
    Object.entries(value)
      .filter(([, item]) => typeof item !== 'function')
      .map(([name, item]) => [name, enc(item, name)]),
  );
  return looksLikeMarker(plain) ? { $object: plain } : plain;
}

// Encodes an object graph as flat nodes and references. Objects and arrays are
// nodes; everything else is an ordinary marker-encoded value. The Rust side
// rebuilds the graph and walks it with a cycle stack, so the Node error text
// for a cycle can be compared with the Rust error text.
function encodeGraph(root) {
  const nodes = [];
  const ids = new Map();
  const encodeValue = (value) => {
    if (isPlainObject(value) || Array.isArray(value)) {
      if (ids.has(value)) return { ref: ids.get(value) };
      const id = nodes.length;
      ids.set(value, id);
      nodes.push(null);
      let node;
      if (Array.isArray(value)) {
        node = { array: value.map((item) => encodeValue(item)) };
      } else {
        node = {
          object: Object.entries(value)
            .filter(([, item]) => typeof item !== 'function')
            .map(([name, item]) => [name, encodeValue(item)]),
        };
      }
      nodes[id] = node;
      return { ref: id };
    }
    return { value: enc(value) };
  };
  const rootRef = encodeValue(root);
  return { root: rootRef, nodes };
}

function errorInfo(error) {
  return { name: error?.name ?? 'Error', message: String(error?.message ?? error) };
}

function capture(fn) {
  try {
    return { ok: true, value: fn() };
  } catch (error) {
    return { ok: false, error };
  }
}

// --- bb-jsstr cases --------------------------------------------------------

const jsCases = [];
const jsSeen = new Set();

// Records one string operation. `args` contains only encodable values, and
// `compute` runs the JavaScript operation on the raw (unencoded) values.
function addStringCase(fn, args, compute, note) {
  const key = `${fn}:${JSON.stringify(args)}`;
  if (jsSeen.has(key)) return;
  jsSeen.add(key);
  const entry = { fn, ...args };
  const outcome = capture(compute);
  if (!outcome.ok) {
    entry.throws = errorInfo(outcome.error);
  } else if (fn === 'char_code_at') {
    entry.expected = Number.isNaN(outcome.value) ? { $num: 'NaN' } : outcome.value;
  } else if (fn === 'unit_at' || fn === 'slice_units' || fn === 'utf16_len') {
    entry.expected = outcome.value;
  } else if (fn === 'to_json_string') {
    entry.expected = outcome.value;
  } else {
    entry.expected = encString(outcome.value);
  }
  if (note) entry.note = note;
  jsCases.push(entry);
}

const sampleStrings = [
  ['', 'empty'],
  ['abc', 'ASCII'],
  ['abcdef', 'ASCII'],
  ['中文', 'CJK'],
  ['e\u0301', 'combining mark'],
  ['😀abc', 'non-BMP followed by ASCII'],
  ['a😀中e\u0301', 'mixed planes and combining'],
  ['😀🚀', 'two non-BMP characters'],
  ['\ud83d\ude00', 'explicit surrogate pair'],
  ['\ud800', 'lone high surrogate'],
  ['\udc00', 'lone low surrogate'],
  ['a\ud800b\udc00c', 'lone high and low between ASCII'],
  ['\ud800\ud800', 'two lone high surrogates'],
  ['\udc00\udc00', 'two lone low surrogates'],
  ['\ud800\udc00', 'valid pair written as two escapes'],
  ['\u0000a', 'NUL'],
  ['\u007f\u0080\u2028\u2029\ufeff', 'DEL, C1, line separators and BOM'],
  ['\u0301', 'combining mark alone'],
  ['</script>&<>', 'characters JSON does not escape'],
];

for (const [text] of sampleStrings) {
  addStringCase('utf16_len', { s: encString(text) }, () => text.length);
  addStringCase('to_json_string', { s: encString(text) }, () => JSON.stringify(text));
}

// slice / slice_units: negative, oversized, reversed, fractional, NaN and
// infinite ends, and a cut through a surrogate pair.
const sliceStrings = ['', 'abc', 'abcdef', '中文', '😀abc', 'e\u0301', 'a\ud800b\udc00c', '\ud83d\ude00x'];
const slicePairs = [
  [-3, -1],
  [-100, 100],
  [5, 2],
  [-1, undefined],
  [10, undefined],
  [0, 1],
  [-2, 99],
  [NaN, 2],
  [Infinity, 2],
  [-Infinity, 2],
  [-0, 3],
  [1.9, 2.9],
  [-1.9, -0.1],
  [1e21, -1e21],
  [0, NaN],
];

for (const text of sliceStrings) {
  for (const [start, end] of slicePairs) {
    const args = { s: encString(text), start: encNumber(start) };
    if (end !== undefined) args.end = encNumber(end);
    addStringCase('slice', args, () => (end === undefined ? text.slice(start) : text.slice(start, end)));
  }
}

const sliceUnitPairs = [
  [-3, -1],
  [0, 1],
  [-100, 100],
  [1.9, 2.9],
];
for (const text of sliceStrings) {
  for (const [start, end] of sliceUnitPairs) {
    const args = { s: encString(text), start: encNumber(start), end: encNumber(end) };
    addStringCase('slice_units', args, () => {
      const result = text.slice(start, end);
      return utf16Units(result);
    });
  }
}

// charAt / charCodeAt: indices around both surrogate halves, out of range,
// fractions, NaN and both infinities.
const indexStrings = ['', 'abc', '😀abc', 'a\ud800b\udc00c', '\ud83d\ude00', '中文'];
const indexes = [-1, 0, 1, 2, 3, 1.9, NaN, Infinity, -Infinity, -0.5, 2 ** 53, 1e21, -1e21];
for (const text of indexStrings) {
  for (const index of indexes) {
    addStringCase('char_at', { s: encString(text), index: encNumber(index) }, () => text.charAt(index));
    addStringCase('char_code_at', { s: encString(text), index: encNumber(index) }, () => text.charCodeAt(index));
  }
}

// unit_at is the direct, integer-indexed accessor. Out of range is null.
for (const text of ['😀abc', 'a\ud800b', '中文']) {
  for (const index of [0, 1, 2, 3, 5, 100]) {
    addStringCase('unit_at', { s: encString(text), index }, () =>
      index < text.length ? text.charCodeAt(index) : null,
    );
  }
}

// padStart / padEnd: fill strings of several unit lengths, a fill that is a
// lone surrogate, an empty fill, a cut through a surrogate pair, and targets
// that are negative, fractional, non-finite, or past the Node string limit.
for (const text of ['ab', '😀', 'a', '']) {
  for (const target of [0, 2, 4, 5, 6, 2.9, NaN, -5, -Infinity]) {
    addStringCase('pad_start', { s: encString(text), target: encNumber(target), fill: 'xyz' }, () =>
      text.padStart(target, 'xyz'),
    );
    addStringCase('pad_end', { s: encString(text), target: encNumber(target), fill: 'xyz' }, () =>
      text.padEnd(target, 'xyz'),
    );
  }
}

for (const fill of ['', '😀', '😀x', 'x', '\ud800', '\ud800\udc00']) {
  for (const target of [3, 4, 5, 6]) {
    addStringCase('pad_start', { s: 'a', target: encNumber(target), fill: encString(fill) }, () =>
      'a'.padStart(target, fill),
    );
    addStringCase('pad_end', { s: 'a', target: encNumber(target), fill: encString(fill) }, () =>
      'a'.padEnd(target, fill),
    );
  }
}

for (const fill of ['xyz', '']) {
  for (const target of [1e21, 2 ** 53, 536870889, Infinity, -0]) {
    addStringCase('pad_start', { s: 'ab', target: encNumber(target), fill: encString(fill) }, () =>
      'ab'.padStart(target, fill),
    );
    addStringCase('pad_end', { s: 'ab', target: encNumber(target), fill: encString(fill) }, () =>
      'ab'.padEnd(target, fill),
    );
  }
}

// repeat: negative, fractional, NaN, both infinities, huge finite counts and
// the Node string-length ceiling. Empty strings repeat to empty even for huge
// finite counts; infinite counts still throw.
const repeatStrings = ['ab', '😀', 'a', '', 'x\ud800'];
const repeatCounts = [-1, -1.5, -0.5, -0, 0, 0.9, 2.9, 3, NaN, Infinity, -Infinity, 1e21, -1e21, 2 ** 53, 536870889, 536870912];
for (const text of repeatStrings) {
  for (const count of repeatCounts) {
    addStringCase('repeat', { s: encString(text), count: encNumber(count) }, () => text.repeat(count));
  }
}

// truncate_units: the display helper's expression, including NaN, negative,
// fractional and infinite caps and cuts through a surrogate pair.
const truncateStrings = ['', 'abc', 'abcdef', '😀abc', 'a\ud800b', '中文', 'e\u0301'];
const truncateMaxes = [0, 1, 2, 3, 4, 5, 6, 100, 2.9, 1.9, NaN, -1, Infinity, -Infinity];
for (const text of truncateStrings) {
  for (const max of truncateMaxes) {
    addStringCase('truncate_units', { s: encString(text), max: encNumber(max) }, () =>
      text.length <= max ? text : text.slice(0, Math.max(0, max - 1)) + '…',
    );
  }
}

// from_units: a string built from raw units, well formed or not.
const unitSamples = [
  [65, 66, 67],
  [0xd83d, 0xde00],
  [0xd800],
  [0xdc00],
  [0x61, 0xd800, 0x62],
  [],
  [0x2028, 0x2029],
];
for (const units of unitSamples) {
  addStringCase('from_units', { units }, () => fromUnits(units));
}

// --- bb-json cases ---------------------------------------------------------

const jsonCases = [];
const jsonNames = new Set();

function addJsonCase(entry) {
  if (jsonNames.has(entry.name)) throw new Error(`duplicate JSON case name: ${entry.name}`);
  jsonNames.add(entry.name);
  jsonCases.push({ fn: 'stringify', ...entry });
}

// Records a value that is representable as markers, with the expected output
// taken from JSON.stringify on the actual JavaScript value.
function addStringify(name, value, note) {
  const entry = { name, input: enc(value) };
  const outcome = capture(() => JSON.stringify(value));
  if (!outcome.ok) entry.throws = errorInfo(outcome.error);
  else if (outcome.value === undefined) entry.returnsUndefined = true;
  else entry.expected = outcome.value;
  if (note) entry.note = note;
  addJsonCase(entry);
}

// Records a specific marker input and an explicitly stated expectation. Used
// where the marker contract is deliberately narrower than the value class,
// and for marker shapes that the bridge can produce but a JavaScript value
// cannot (for example a well-formed pair in a $utf16 marker).
function addStringifyInput(name, input, expected, note) {
  const entry = { name, input, expected };
  if (note) entry.note = note;
  addJsonCase(entry);
}

// Records raw JSON text as the input. This is the only way to give the Rust
// map a key insertion order that differs from JavaScript's (integer-like keys
// first), and it also exercises the JSON parser's number rounding.
function addStringifyText(name, text, note) {
  const value = JSON.parse(text);
  const entry = { name, inputText: text, expected: JSON.stringify(value) };
  if (note) entry.note = note;
  addJsonCase(entry);
}

// Records an object graph. The Node side builds the same graph and records
// JSON.stringify's output or TypeError text; the Rust side rebuilds it and
// either stringifies it or reports a real cycle.
function addGraph(name, value, note) {
  const entry = { name, graph: encodeGraph(value) };
  const outcome = capture(() => JSON.stringify(value));
  if (!outcome.ok) entry.throws = errorInfo(outcome.error);
  else if (outcome.value === undefined) entry.returnsUndefined = true;
  else entry.expected = outcome.value;
  if (note) entry.note = note;
  addJsonCase(entry);
}

function addFormatNumber(name, value) {
  jsonNames.add(name);
  jsonCases.push({ fn: 'format_number', name, input: encNumber(value), expected: String(value) });
}

function addQuoteUnits(name, units) {
  jsonNames.add(name);
  jsonCases.push({ fn: 'json_quote_units', name, units, expected: JSON.stringify(fromUnits(units)) });
}

// --- strings and markers ---------------------------------------------------

const stringSamples = [
  '',
  'plain',
  'a"b\\c',
  '\b\t\n\f\r',
  '\u0000\u0001\u001f',
  '\u007f',
  '\u0080',
  '\u2028\u2029',
  '😀',
  '中文',
  'e\u0301',
  '\ufeff',
  '</script>',
  '\ud800',
  '\udc00',
  '\ud800a',
  'a\udc00',
  '\ud800\udc00',
  '\ud83d\ude00',
  '😀\ud800中\udc00',
];

stringSamples.forEach((text, index) => {
  addStringify(`string ${index}`, text);
});

addStringify('string with lone surrogate in object and array', { a: '\ud800', b: ['x\udc00', '\ud83d\ude00'] });
addStringify('string keys and values', {
  'a"b': 'x\\y',
  '中': '😀',
  emoji: '\ud800',
  'line\u2028separator': '\u2029',
  'control\u0001key': 'value',
  '😀key': 'value',
});

// A well-formed string can still arrive in a $utf16 marker; the bridge
// receives exactly those units. The value is the same as the pair.
addStringifyInput(
  'utf16 marker with a valid pair',
  { $utf16: [0xd83d, 0xde00] },
  JSON.stringify('😀'),
  'a $utf16 marker is a string of units, not necessarily ill-formed',
);
addStringifyInput(
  'utf16 marker in an object',
  { a: { $utf16: [0x61, 0xd800, 0x62] } },
  JSON.stringify({ a: 'a\ud800b' }),
);

// --- numbers ---------------------------------------------------------------

const jsonNumbers = [
  0,
  -0,
  1,
  -1,
  1.0,
  0.1,
  0.30000000000000004,
  1e20,
  1e21,
  1e-6,
  1e-7,
  1.5e-7,
  9.999999999999999e-7,
  1e-8,
  1e-5,
  123456789012345680000,
  1e23,
  9007199254740991,
  9007199254740992,
  9007199254740993,
  -9007199254740991,
  1.7976931348623157e308,
  5e-324,
  2.2250738585072014e-308,
  1e300,
  1e-300,
  -1.5,
  1.0000000000000002,
  1.0000000000000004,
  1.2345678901234568e29,
  Number.MAX_SAFE_INTEGER,
  Number.MIN_SAFE_INTEGER,
  Number.MAX_VALUE,
  Number.MIN_VALUE,
  Number.EPSILON,
  NaN,
  Infinity,
  -Infinity,
];

jsonNumbers.forEach((value, index) => {
  addStringify(`number ${index}`, value);
});

addStringify('numbers in object and array', {
  nan: NaN,
  inf: Infinity,
  ninf: -Infinity,
  nz: -0,
  zero: 0,
  one: 1,
  list: [NaN, Infinity, -Infinity, -0, 0, 1.5],
});

// Raw JSON text for the parser's own rounding and for -0.
addStringifyText('raw -0 and -0.0', '{"a":-0,"b":-0.0,"c":[-0,-0.0,0]}');
addStringifyText(
  'raw integers above 2^53',
  '{"a":9007199254740993,"b":18446744073709551615,"c":-9007199254740993,"d":123456789012345678901234567890}',
  'JSON.parse rounds these to the nearest f64, as the JSON model does',
);
addStringifyText('raw large exponent', '{"a":1e21,"b":1e20,"c":1e-7}');
addStringifyText('raw tiny underflow', '{"a":1e-324,"b":1e-325,"c":5e-324}');

// Direct format_number cases expose the same formatter independently of JSON's
// non-finite-to-null rule.
const formatNumbers = [
  0,
  -0,
  1,
  -1,
  0.1,
  0.30000000000000004,
  1e20,
  1e21,
  1e-6,
  1e-7,
  1.5e-7,
  1e-8,
  1e-5,
  1e-324,
  1e-323,
  123456789012345680000,
  1e23,
  9007199254740991,
  9007199254740992,
  9007199254740993,
  1.7976931348623157e308,
  5e-324,
  2.2250738585072014e-308,
  -1.5,
  1.0000000000000002,
  1.0000000000000004,
  1.2345678901234568e29,
  Number.MAX_SAFE_INTEGER,
  Number.MIN_SAFE_INTEGER,
  Number.MAX_VALUE,
  Number.MIN_VALUE,
  Number.EPSILON,
  NaN,
  Infinity,
  -Infinity,
];
formatNumbers.forEach((value, index) => addFormatNumber(`format_number ${index}`, value));

// --- object key order ------------------------------------------------------

addStringify('literal integer-like keys', { b: 1, 2: 2, a: 3, 1: 4 });
addStringify('nested integer-like keys', { z: 1, 10: 2, 2: 3, a: { y: 1, 2: 2, 1: 3, b: 4 } });
addStringify('integer-like keys with markers', { 2: NaN, b: undefined, 10: new Date(0), a: -0, 1: Infinity });

addStringifyText('ordered integer-like keys', '{"b":1,"2":2,"a":3,"1":4}');
addStringifyText(
  'array-index boundaries and near misses',
  '{"01":1,"0":2,"4294967294":3,"4294967295":4,"-1":5,"1.0":6,"1e2":7,"":8," 1":9,"2":10}',
);
addStringifyText('duplicate plain key', '{"a":1,"b":2,"a":3}');
addStringifyText('duplicate integer-like key', '{"2":1,"b":2,"2":3,"1":4}');
addStringifyText(
  'nested key insertion order',
  '{"z":1,"10":2,"2":3,"a":{"y":1,"2":2,"1":3,"b":4}}',
);

// --- undefined -------------------------------------------------------------

addStringify('undefined top level', undefined);
addStringify('object with undefined', { a: undefined, b: 1 });
addStringify('array with undefined', [undefined, 1]);
addStringify('nested undefined', { a: [undefined], b: { c: undefined, d: 1 }, e: 2 });
addStringify('all undefined object', { a: undefined, b: undefined });
addStringify('undefined in array of objects', [{ a: undefined, b: null }, [undefined, null]]);
addStringify('plain object shaped like $undefined', { $undefined: true });

// --- $object unwrapping ----------------------------------------------------

addStringify('plain object shaped like $num with string value', { $num: 'NaN' });
addStringify('plain object shaped like $num with number value', { $num: NaN });
addStringify('plain object shaped like $bigint', { $bigint: '1' });
addStringify('plain object shaped like $date', { $date: '2024-01-01' });
addStringify('plain object shaped like $map', { $map: [] });
addStringify('plain object shaped like $undefined in an array', [{ $undefined: true }, 1]);
addStringify('nested plain marker-shaped object', { a: { $num: 'NaN' }, b: { $bigint: '2' }, c: 3 });
addStringify('plain $object key', { $object: { a: 1 } });
addStringify('plain $object key with marker-shaped value', { $object: { $num: 'NaN' } });
addStringify('nested $object objects', { $object: { $object: { b: 1 } } });
addStringify('plain $object key with $object value', { $object: { $object: { $object: { b: 1 } } } });
addStringify('plain object shaped like $bytes', { $bytes: [1, 2] });
addStringify('plain object shaped like $undefined with false value', { $undefined: false });
addStringify('plain object shaped like $bigint with true value', { $bigint: true });
addStringify('plain marker-shaped object with integer-like keys', { $num: 1, b: 2, 2: 3, 1: 4 });
addStringifyInput(
  'object unwrap keeps inner values',
  { $object: { a: { $num: 'NaN' }, $undefined: true, b: { $undefined: true } } },
  '{"a":null,"$undefined":true}',
  'the wrapper is removed and its property values are revived, so a second value level can still be a marker',
);
addStringifyInput(
  'object unwrap of an undefined value',
  { $object: { a: { $undefined: true } } },
  '{}',
  'an undefined value inside the unwrapped object is omitted',
);
addStringifyInput(
  'object unwrap with integer-like inner keys',
  { $object: { b: 1, 2: 2, a: 3, 1: 4 } },
  '{"1":4,"2":2,"b":1,"a":3}',
);

// --- bigint ----------------------------------------------------------------

addStringify('bigint top level', 1n);
addStringify('bigint negative', -123456789012345678901234567890n);
addStringify('bigint in object', { a: 1n });
addStringify('bigint in array', [1n]);
addStringify('bigint nested', { a: { b: [1, 2n, 3] } });
addJsonCase({
  name: 'bigint marker with a non-numeric value',
  input: { $bigint: 'not-a-number' },
  throws: { name: 'TypeError', message: 'Do not know how to serialize a BigInt' },
  note: 'the marker stands for a bigint, so the serialization error does not depend on its digits',
});
addStringify('bigint inside a map is not visited', { m: new Map([['a', 1n]]) });
addStringify('bigint inside a set is not visited', { s: new Set([1n]) });

// --- dates -----------------------------------------------------------------

const dates = [
  new Date(0),
  new Date(1704164645678),
  new Date(-1),
  new Date(8.64e15),
  new Date(-8.64e15),
  new Date(253402300799999),
  new Date(-62167219200000),
  new Date(253402300800000),
  new Date(-62167219200001),
  new Date(NaN),
];
dates.forEach((value, index) => addStringify(`date ${index}`, value));
addStringify('dates in object and array', { d: new Date(0), list: [new Date(NaN), new Date(1)] });

// --- regular expressions, maps and sets ------------------------------------

addStringify('regexp top level', /ab+c/gi);
addStringify('regexp in object and array', { r: /x/, list: [/a/g, /b/i] });
addStringify('map top level', new Map([['a', 1], [2, 'b']]));
addStringify('set top level', new Set([1, 'x']));
addStringify('map and set in object', { m: new Map(), s: new Set() });
addStringify('map with object keys', new Map([[{ a: 1 }, 'x'], [['y'], 2]]));
addStringify('set with mixed values', new Set([1, 'x', null, true, [1, 2]]));

// --- typed arrays and buffers ---------------------------------------------

addStringify('uint8 top level', new Uint8Array([1, 2, 255]));
addStringify('uint8 empty', new Uint8Array(0));
addStringify('uint8 in object and array', { b: new Uint8Array([1, 2]), list: [new Uint8Array([0, 255])] });
addStringify('int16 in object', { b: new Int16Array([-1, 2, 300]) });
addStringify('float32 with special values', new Float32Array([1.5, -0, NaN, Infinity]));
addStringify('uint8 with several digits', new Uint8Array([0, 1, 9, 10, 99, 100, 200, 255]));

// `$buffer` is a Node Buffer: JSON.stringify goes through Buffer.prototype.toJSON
// and emits {"type":"Buffer","data":[...]}.
addStringifyInput(
  'buffer marker uses Buffer toJSON',
  { $buffer: [1, 2, 255] },
  '{"type":"Buffer","data":[1,2,255]}',
  'Buffer serializes through toJSON as type/data; Uint8Array uses numeric keys',
);
addStringifyInput('buffer marker empty', { $buffer: [] }, '{"type":"Buffer","data":[]}');
addStringifyInput(
  'buffer marker nested',
  { b: { $buffer: [1, 2] }, list: [{ $buffer: [3] }] },
  '{"b":{"type":"Buffer","data":[1,2]},"list":[{"type":"Buffer","data":[3]}]}',
);

// --- nested structures -----------------------------------------------------

addStringify('empty containers', { object: {}, array: [], nested: [[], {}, [[]]] });
addStringify('mixed nested structure', {
  b: 1,
  2: 2,
  a: { z: 1, 10: 10, 2: 2, list: [1, 'two', null, true, { k: 'v' }] },
  arr: [{ y: 1, 1: 0 }, [undefined, NaN, -0]],
});
addStringify('top-level null and booleans', [null, true, false]);
addStringify('top-level empty string', '');
addStringify('top-level array', [1, 2, 3]);
addStringify('top-level empty array', []);
addStringify('top-level empty object', {});

// --- circular and other graphs ---------------------------------------------

{
  const value = {};
  value.self = value;
  addGraph('circular self object', value);
}
{
  const value = { b: {} };
  value.b.a = value;
  addGraph('circular two objects', value);
}
{
  const value = [];
  value.push(value);
  addGraph('circular self array', value);
}
{
  const value = { a: { b: {} } };
  value.a.b.c = value;
  addGraph('circular deep to root', value);
}
{
  const value = { a: { b: { c: {} } } };
  value.a.b.c.d = value.a;
  addGraph('circular to middle object', value);
}
{
  const value = { a: { b: { c: {} } } };
  value.a.b.c.d = value.a.b;
  addGraph('circular to later object', value);
}
{
  const value = { arr: [] };
  value.arr.push(value);
  addGraph('circular object and array', value);
}
{
  const value = [];
  const other = [value];
  value.push(other);
  addGraph('circular two arrays', value);
}
{
  const value = {};
  value[0] = value;
  addGraph('circular numeric object key', value);
}
{
  const value = {};
  value["a'b"] = value;
  addGraph('circular quoted object key', value);
}
{
  const value = { a: {} };
  value.a.self = value.a;
  addGraph('circular nested self', value);
}
{
  const value = { a: [1, 2, {}] };
  value.a[2].back = value.a;
  addGraph('circular array through object', value);
}
{
  const value = {};
  value.arr = [value];
  addGraph('circular object to array', value);
}
{
  const value = { $num: 'NaN' };
  value.self = value;
  addGraph('circular marker-shaped plain object', value);
}
{
  const value = { a: [] };
  value.a.push(value.a);
  addGraph('circular array nested in object', value);
}
{
  const value = [1, 2];
  value.push(value);
  addGraph('circular array at index 2', value);
}
{
  const value = { 2: 1, 10: 2, a: 3 };
  value.self = value;
  addGraph('circular after integer-like keys', value);
}
addGraph('graph with bigint leaf', { a: 1n });
{
  const value = { a: 1n, b: {} };
  value.b.self = value.b;
  addGraph('graph bigint before cycle', value);
}
addGraph('graph with undefined root', undefined);
{
  const shared = { x: 1 };
  addGraph('graph with a shared reference is not circular', { a: shared, b: shared, list: [shared] });
}
addGraph('graph with undefined, special numbers and a date', {
  a: undefined,
  b: NaN,
  c: new Date(0),
  d: [1, undefined, -0, Infinity, 'x\ud800'],
});
addGraph('graph with integer-like keys', { b: 1, 2: 2, a: { z: 3, 1: 4 } });
addGraph('graph with a primitive root', 'just a string');

// --- bb-json format_number and json_quote_units ----------------------------

const quoteUnitSamples = [
  [],
  [0x61, 0x62, 0x63],
  [0x22, 0x5c],
  [0x08, 0x09, 0x0a, 0x0c, 0x0d],
  [0x00, 0x01, 0x1f],
  [0x7f, 0x80, 0x2028, 0x2029, 0xfeff],
  [0xd83d, 0xde00],
  [0xd800],
  [0xdc00],
  [0x61, 0xd800, 0x62, 0xdc00],
  [0xd83d, 0xde00, 0xd800],
  [0x4e2d, 0x6587],
];
quoteUnitSamples.forEach((units, index) => addQuoteUnits(`json_quote_units ${index}`, units));

// --- write the two corpora -------------------------------------------------

function writeCorpus(file, cases) {
  const model = {
    schema: 1,
    source: SOURCE,
    node: process.version,
    count: cases.length,
    cases,
  };
  mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(file, `${JSON.stringify(model, null, 2)}\n`, 'utf8');
  const check = JSON.parse(JSON.stringify(model));
  if (check.count !== check.cases.length) throw new Error(`count mismatch for ${file}`);
}

writeCorpus(JSSTR_PATH, jsCases);
writeCorpus(JSON_PATH, jsonCases);
console.log(`bb-jsstr: ${jsCases.length} cases -> ${path.relative(REPO_ROOT, JSSTR_PATH)}`);
console.log(`bb-json:  ${jsonCases.length} cases -> ${path.relative(REPO_ROOT, JSON_PATH)}`);
