// Builds the trace/record-export oracle corpus under rust/bb-trace/tests/cases.
//
// The corpus is generated from the JavaScript implementation: recordings and
// analysis traces go in as inputs, the expected Trace v3 documents, analysis
// results, HTML viewer output and CLI stdout/stderr/exit codes are recorded as
// they are produced. `--check` runs the same CLI cases through the JavaScript
// CLI and the Rust CLI in one shared temporary working directory (with an
// in-process stub daemon) and compares exit code, stdout, stderr and every
// produced file byte for byte.
//
// Usage:
//   node rust/tools/gen-trace-cases.mjs                 # regenerate fixtures
//   node rust/tools/gen-trace-cases.mjs --check         # compare both CLIs
//   node rust/tools/gen-trace-cases.mjs --check --rust-bin <path>
//   node rust/tools/gen-trace-cases.mjs --only <substr>
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import { buildTraceV3 } from '../../lib/trace-v3.mjs';
import { summarizeTrace, diffTraceSummary } from '../../lib/trace-summary.mjs';
import {
  summarizeTraceStatus,
  summarizeTraceStop,
  summarizeTraceReport,
  summarizeTraceDiff,
  formatTraceStatusLines,
  formatTraceStopLines,
  formatTraceSummaryLines,
  formatTraceDiffLines,
} from '../../cli/lib/diagnostic-summary.mjs';
import { renderTraceReport } from '../../lib/trace-viewer.mjs';
import { normalizeTraceSteps, summarizeReplayPlan } from '../../cli/lib/trace-replay.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..', '..');
const casesDir = path.join(repoRoot, 'rust', 'bb-trace', 'tests', 'cases');
const workDir = path.join(repoRoot, '.tmp', 'trace-record', 'cli-work');
const node = process.execPath;
const args = process.argv.slice(2);
const CHECK = args.includes('--check');
const ONLY = (() => {
  const index = args.indexOf('--only');
  return index >= 0 ? args[index + 1] : '';
})();
const RUST_BIN = (() => {
  const index = args.indexOf('--rust-bin');
  if (index >= 0) return path.resolve(args[index + 1]);
  for (const candidate of [
    path.join(repoRoot, 'rust', 'target', 'debug', 'bb-cli.exe'),
    path.join(repoRoot, 'rust', 'target', 'release', 'bb-cli.exe'),
    path.join(repoRoot, 'rust', 'target', 'release', 'bridge.exe'),
    path.join(repoRoot, 'rust', 'app', 'target', 'release', 'bridge.exe'),
  ]) {
    if (fs.existsSync(candidate)) return candidate;
  }
  return '';
})();

// ---------------------------------------------------------------------------
// Fixtures: recordings
// ---------------------------------------------------------------------------
const T0 = 1_700_000_000_000;

const recordings = {};

recordings.empty = {
  id: 'rec-empty',
  url: 'https://example.test/empty',
  startedAt: T0,
  endedAt: T0 + 1000,
  events: [],
};

recordings.small = {
  id: 'rec-small',
  title: 'Demo <页面>',
  url: 'https://example.test/start',
  startedAt: T0,
  endedAt: T0 + 5000,
  stoppedBy: 'user_finish',
  purpose: '演示导出',
  finalObservation: { text: 'button "Done" [@e3]', url: 'https://example.test/done', at: T0 + 4000 },
  events: [
    { kind: 'click', seq: 1, ts: T0 + 1000, selector: '#go', tag: 'button', text: 'Go', observation: 'button "Go" [@e1]' },
    { kind: 'click', seq: 2, ts: T0 + 1100, tag: 'a', text: 'line1\nline2', observation: 'link "line1\\nline2" [@e2]' },
    { kind: 'input', seq: 3, ts: T0 + 1500, selector: '#kw', tag: 'input', value: 'hello 世界', observation: 'textbox "kw" [@e3]' },
    { kind: 'input', seq: 4, ts: T0 + 1600, selector: '#pw', tag: 'input', value: 's3cret', sensitive: true },
    { kind: 'press', seq: 5, ts: T0 + 1700, key: 'Enter', selector: '#kw', tag: 'input', modifiers: ['shift', 'ctrl', 'bogus'], expects_navigation: true },
    { kind: 'select', seq: 6, ts: T0 + 1800, selector: '#city', tag: 'select', value: 'ny', label: 'New York' },
    { kind: 'tab-switch', seq: 7, ts: T0 + 1900, url: 'https://example.test/next' },
    { kind: 'hover', seq: 8, ts: T0 + 2000, selector: '#x' },
    { kind: 'window-switch', seq: 9, ts: T0 + 2100 },
    { kind: 'scroll', seq: 10, ts: T0 + 2200 },
  ],
  traceEvents: [
    { ph: 'M', name: 'process_name', pid: 1, args: { name: 'Renderer' } },
    { ph: 'M', name: 'thread_name', pid: 1, tid: 1, args: { name: 'CrRendererMain' } },
    { ph: 'X', name: 'Task', cat: 'toplevel', pid: 1, tid: 1, ts: 1_000_000, dur: 30_000, args: { data: { frame: '2', url: 'https://example.test/frame' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_010_000, dur: 2_000 },
    { ph: 'B', name: 'RunTask', cat: 'toplevel', pid: 1, tid: 1, ts: 1_020_000 },
    { ph: 'E', name: 'RunTask', cat: 'toplevel', pid: 1, tid: 1, ts: 1_025_000 },
    { ph: 'S', name: 'AsyncX', cat: 'blink', pid: 1, tid: 1, ts: 1_030_000, id: 'af1' },
    { ph: 'F', name: 'AsyncX', cat: 'blink', pid: 1, tid: 1, ts: 1_034_000, id: 'af1' },
  ],
};

recordings.second = {
  id: 'rec-second',
  title: '第二次录制',
  url: 'https://example.test/second',
  startedAt: T0 + 10_000,
  endedAt: T0 + 12_000,
  stoppedBy: 'user_finish',
  initialObservation: { text: 'link "Second" [@e1]' },
  events: [
    { kind: 'click', seq: 1, ts: T0 + 10_500, selector: '#second', tag: 'a', text: 'Second', observation: 'link "Second" [@e1]' },
    { kind: 'click', seq: 2, ts: T0 + 11_000, selector: '#next', tag: 'button', text: 'Next' },
  ],
};

recordings.frames = {
  id: 'rec-frames',
  title: '跨 frame 与因果',
  url: 'https://app.test/',
  startedAt: T0 + 20_000,
  endedAt: T0 + 29_000,
  stoppedBy: 'user_finish',
  purpose: '跨 frame 与因果',
  initialObservation: { text: 'button "Start" [@e1]' },
  frames: [
    { frameId: 1, url: 'https://app.test/' },
    { frameId: 2, parentFrameId: 1, url: 'https://app.test/frame' },
    { frameId: 3, parentFrameId: 2, url: 'https://app.test/inner' },
  ],
  events: [
    { kind: 'click', seq: 1, ts: T0 + 21_000, selector: '#go', tag: 'button', text: 'Go', frameId: 2, observation: 'button "Go" [@e1]' },
    { kind: 'input', seq: 2, ts: T0 + 22_000, selector: '#q', tag: 'input', value: 'hello', frameId: 3, causedBy: 1, observation: 'textbox "q" [@e2]' },
    { kind: 'press', seq: 3, ts: T0 + 23_000, key: 'Enter', selector: '#q', tag: 'input', modifiers: ['ctrl', 'alt'], frameId: 2, causedBy: [1, 'bad', 2], expects_navigation: true },
    { kind: 'click', seq: 4, ts: T0 + 24_000, selector: '#plain', tag: 'div', text: 'Plain' },
    { kind: 'tab-switch', seq: 5, ts: T0 + 25_000, url: 'https://app.test/other' },
    { kind: 'click', seq: 6, ts: T0 + 26_000, selector: '#after', tag: 'button', text: 'After', frameId: 1, causedBy: 3, observation: 'button "After" [@e3]' },
  ],
  finalObservation: { text: 'link "Done" [@e4]', url: 'https://app.test/done', frameId: 3, at: T0 + 28_000 },
  traceEvents: [
    { ph: 'M', name: 'process_name', pid: 2, args: { name: 'Renderer' } },
    { ph: 'X', name: 'Task', cat: 'toplevel', pid: 2, tid: 1, ts: 2_000_000, dur: 40_000, args: { data: { frame: '2', url: 'https://app.test/frame' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 2, tid: 1, ts: 2_005_000, dur: 8_000 },
    { ph: 'B', name: 'Nested', cat: 'toplevel', pid: 2, tid: 1, ts: 2_010_000 },
    { ph: 'B', name: 'Inner', cat: 'toplevel', pid: 2, tid: 1, ts: 2_012_000 },
    { ph: 'E', name: 'Inner', cat: 'toplevel', pid: 2, tid: 1, ts: 2_016_000 },
    { ph: 'E', name: 'Nested', cat: 'toplevel', pid: 2, tid: 1, ts: 2_020_000 },
    { ph: 'S', name: 'Async', cat: 'blink', pid: 2, tid: 1, ts: 2_030_000, id: 'a1' },
    { ph: 'T', name: 'Async', cat: 'blink', pid: 2, tid: 1, ts: 2_034_000, id: 'a1' },
    { ph: 'F', name: 'Async', cat: 'blink', pid: 2, tid: 1, ts: 2_040_000, id: 'a1' },
    { ph: 'E', name: 'Orphan', cat: 'toplevel', pid: 2, tid: 1, ts: 2_050_000 },
  ],
};

recordings.unicode = {
  id: 'rec-unicode',
  title: '标题 <b>😀</b> "引号"',
  url: 'https://example.test/unicode?q=<script>alert(1)</script>',
  startedAt: T0 + 30_000,
  endedAt: T0 + 36_000,
  stoppedBy: 'cli_stop',
  purpose: 'emoji 😀 与 <script> 文本 & 换行',
  events: [
    {
      kind: 'click',
      seq: 1,
      ts: T0 + 31_000,
      selector: '#emoji',
      tag: 'button',
      text: '提交 😀 <b>bold</b> "' + 'x'.repeat(80) + '😀'.repeat(30),
      observation: 'button "提交 😀" [@e1]\n第二行\u2028第三行',
    },
    {
      kind: 'input',
      seq: 2,
      ts: T0 + 32_000,
      selector: '#note',
      tag: 'textarea',
      value: '多行\n值 😀\u2028结束',
      observation: 'textbox "note" [@e2] with <script>alert(2)</script> and &amp;',
    },
    {
      kind: 'input',
      seq: 3,
      ts: T0 + 33_000,
      selector: '#secret',
      tag: 'input',
      value: '密码 😀',
      sensitive: true,
    },
    { kind: 'press', seq: 4, ts: T0 + 34_000, key: '😀', selector: '#note', tag: 'textarea', modifiers: ['meta', 'shift'] },
  ],
  finalObservation: { text: 'status "完成 😀" [@e3]', url: 'https://example.test/unicode?done=1', at: T0 + 35_000 },
};

// 1200 steps: triggers the "would degrade" notes (steps over the default cap and
// one long state body) without exceeding the byte cap.
recordings.many = (() => {
  const events = [];
  for (let index = 0; index < 1200; index += 1) {
    const event = {
      kind: 'click',
      seq: index + 1,
      ts: T0 + 40_000 + index * 10,
      selector: '#item-' + index,
      tag: 'button',
      text: 'Item ' + index,
    };
    if (index % 10 === 0) event.observation = 'button "Item ' + index + '" [@e' + (index + 1) + ']';
    events.push(event);
  }
  return {
    id: 'rec-many',
    title: 'Long trace',
    url: 'https://example.test/many',
    startedAt: T0 + 40_000,
    endedAt: T0 + 60_000,
    stoppedBy: 'user_finish',
    events,
    initialObservation: { text: 'x'.repeat(5000) },
  };
})();

// Budget-focused recording: 30 fill steps (long values) and six long state
// bodies, used with explicit export-budget options.
recordings.budget = (() => {
  const events = [];
  for (let index = 0; index < 30; index += 1) {
    const event = {
      kind: 'input',
      seq: index + 1,
      ts: T0 + 70_000 + index * 10,
      selector: '#field-' + index,
      tag: 'input',
      value: 'v'.repeat(200) + '-' + index,
    };
    if (index % 5 === 0) event.observation = 's' + (index / 5) + ':' + 'b'.repeat(4500);
    events.push(event);
  }
  return {
    id: 'rec-budget',
    title: 'Budget trace',
    url: 'https://example.test/budget',
    startedAt: T0 + 70_000,
    endedAt: T0 + 80_000,
    stoppedBy: 'user_finish',
    events,
    initialObservation: { text: 'z'.repeat(4500) },
  };
})();

recordings.sampling = {
  id: 'rec-sampling',
  title: 'Sampling',
  url: 'https://example.test/sampling',
  startedAt: T0 + 90_000,
  endedAt: T0 + 95_000,
  events: [
    { kind: 'click', seq: 1, ts: T0 + 91_000, selector: '#a', tag: 'button', text: 'A' },
    { kind: 'click', seq: 2, ts: T0 + 92_000, selector: '#b', tag: 'button', text: 'B' },
  ],
  traceEvents: [
    { ph: 'M', name: 'process_name', pid: 1, args: { name: 'P' } },
    { ph: 'M', name: 'thread_name', pid: 1, tid: 1, args: { name: 'T' } },
    { ph: 'X', name: 'Long', cat: 'toplevel', pid: 1, tid: 1, ts: 1_000_000, dur: 50_000 },
    { ph: 'X', name: 'Short', cat: 'toplevel', pid: 1, tid: 1, ts: 1_010_000, dur: 1_000 },
    { ph: 'B', name: 'Begin', cat: 'toplevel', pid: 1, tid: 1, ts: 1_020_000 },
    { ph: 'E', name: 'Begin', cat: 'toplevel', pid: 1, tid: 1, ts: 1_030_000 },
    { ph: 'S', name: 'Async', cat: 'blink', pid: 1, tid: 1, ts: 1_040_000, id: 'a1' },
    { ph: 'T', name: 'Async', cat: 'blink', pid: 1, tid: 1, ts: 1_044_000, id: 'a1' },
    { ph: 'F', name: 'Async', cat: 'blink', pid: 1, tid: 1, ts: 1_050_000, id: 'a1' },
    { ph: 'I', name: 'Instant', cat: 'blink', pid: 1, tid: 1, ts: 1_060_000 },
    { ph: 'b', name: 'NestedAsync', cat: 'blink', pid: 1, tid: 1, ts: 1_070_000, id: 'b1' },
    { ph: 'e', name: 'NestedAsync', cat: 'blink', pid: 1, tid: 1, ts: 1_075_000, id: 'b1' },
    { ph: 'X', name: 'Long2', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_080_000, dur: 20_000 },
    { ph: 'X', name: 'Long3', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_090_000, dur: 10_000 },
    { ph: 'X', name: 'Long4', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_100_000, dur: 5_000 },
    { ph: 'E', name: 'Orphan', cat: 'toplevel', pid: 1, tid: 1, ts: 1_110_000 },
    { ph: 'T', name: 'OrphanStep', cat: 'blink', pid: 1, tid: 1, ts: 1_110_000, id: 'zz' },
  ],
};

recordings.spans = (() => {
  const traceEvents = [];
  for (let index = 0; index < 30; index += 1) {
    traceEvents.push({
      ph: 'X',
      name: index % 3 === 0 ? 'Task' : 'Paint',
      cat: index % 3 === 0 ? 'toplevel' : 'devtools.timeline',
      pid: 1,
      tid: 1,
      ts: 1_000_000 + index * 10_000,
      dur: 1000 + index * 500,
    });
  }
  traceEvents.push({
    ph: 'X',
    name: 'Parent',
    cat: 'toplevel',
    pid: 1,
    tid: 1,
    ts: 2_000_000,
    dur: 40_000,
    args: { data: { frame: '5', url: 'https://example.test/frame5' } },
  });
  return {
    id: 'rec-spans',
    title: 'Span export',
    url: 'https://example.test/spans',
    startedAt: T0 + 100_000,
    endedAt: T0 + 110_000,
    events: [{ kind: 'click', seq: 1, ts: T0 + 101_000, selector: '#s', tag: 'button', text: 'S' }],
    traceEvents,
  };
})();

// ---------------------------------------------------------------------------
// Analysis traces (traceEvents rooted) and viewer traces (Trace v3)
// ---------------------------------------------------------------------------
const traces = {};

traces['empty'] = {};

traces['events-basic'] = {
  traceEvents: [
    { ph: 'M', name: 'process_name', pid: 1, args: { name: 'Renderer' } },
    { ph: 'M', name: 'thread_name', pid: 1, tid: 1, args: { name: 'CrRendererMain' } },
    { ph: 'X', name: 'Task', cat: 'toplevel', pid: 1, tid: 1, ts: 1_000_000, dur: 120_000, args: { data: { frame: '2', url: 'https://example.test/frame' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_010_000, dur: 30_000 },
    { ph: 'X', name: 'Layout', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_014_000, dur: 12_000 },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_030_000, dur: 80_000 },
    { ph: 'X', name: 'Script', cat: 'v8', pid: 1, tid: 1, ts: 1_060_000, dur: 60_000, args: { data: { frame: '3', url: 'https://example.test/child' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_070_000, dur: 5_000 },
    { ph: 'X', name: 'Tiny', cat: 'v8', pid: 1, tid: 1, ts: 1_080_000, dur: 10 },
    { ph: 'B', name: 'BeginHost', cat: 'toplevel', pid: 1, tid: 1, ts: 1_090_000 },
    { ph: 'B', name: 'Nested', cat: 'toplevel', pid: 1, tid: 1, ts: 1_092_000 },
    { ph: 'E', name: 'Nested', cat: 'toplevel', pid: 1, tid: 1, ts: 1_096_000 },
    { ph: 'E', name: 'BeginHost', cat: 'toplevel', pid: 1, tid: 1, ts: 1_100_000 },
    { ph: 'S', name: 'AsyncFetch', cat: 'blink', pid: 1, tid: 1, ts: 1_102_000, id: 'a1' },
    { ph: 'T', name: 'AsyncFetch', cat: 'blink', pid: 1, tid: 1, ts: 1_106_000, id: 'a1' },
    { ph: 'F', name: 'AsyncFetch', cat: 'blink', pid: 1, tid: 1, ts: 1_112_000, id: 'a1' },
    { ph: 'b', name: 'NestedAsync', cat: 'blink', pid: 1, tid: 1, ts: 1_115_000, id: 'b1' },
    { ph: 'e', name: 'NestedAsync', cat: 'blink', pid: 1, tid: 1, ts: 1_119_000, id: 'b1' },
    { ph: 'I', name: 'Instant', cat: 'blink', pid: 1, tid: 1, ts: 1_120_000 },
    { ph: 'X', name: 'Unfinished', cat: 'toplevel', pid: 1, tid: 2, ts: 1_130_000 },
    { ph: 'E', name: 'OrphanEnd', cat: 'toplevel', pid: 1, tid: 1, ts: 1_140_000 },
    { ph: 'X', name: '任务 😀', cat: '自定义', pid: 2, tid: 7, ts: 1_150_000, dur: 70_000, args: { data: { frame: '2', url: 'https://example.test/frame2' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 2, tid: 7, ts: 1_160_000, dur: 2_500 },
  ],
};

traces['events-nested'] = {
  traceEvents: [
    { ph: 'X', name: 'Task', cat: 'toplevel', pid: 1, tid: 1, ts: 2_000_000, dur: 220_000, args: { data: { frame: '2', url: 'https://example.test/frame' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 2_010_000, dur: 150_000 },
    { ph: 'X', name: 'Layout', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 2_020_000, dur: 20_000 },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 2_060_000, dur: 100_000 },
    { ph: 'X', name: 'Script', cat: 'v8', pid: 1, tid: 1, ts: 2_080_000, dur: 20_000 },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 2_100_000, dur: 5_000 },
    { ph: 'X', name: 'Task', cat: 'toplevel', pid: 1, tid: 1, ts: 2_110_000, dur: 90_000 },
    { ph: 'X', name: 'LongTask', cat: 'toplevel', pid: 1, tid: 1, ts: 2_120_000, dur: 70_000 },
    { ph: 'X', name: 'Script', cat: 'v8', pid: 1, tid: 1, ts: 2_130_000, dur: 55_000 },
    { ph: 'X', name: 'Extra', cat: 'v8', pid: 1, tid: 1, ts: 2_140_000, dur: 10_000 },
    { ph: 'X', name: 'Extra2', cat: 'v8', pid: 1, tid: 1, ts: 2_150_000, dur: 30_000 },
    { ph: 'X', name: 'NewFrame', cat: 'toplevel', pid: 3, tid: 9, ts: 2_200_000, dur: 40_000, args: { data: { frame: '4', url: 'https://example.test/frame4' } } },
    { ph: 'X', name: 'NewFrameChild', cat: 'v8', pid: 3, tid: 9, ts: 2_210_000, dur: 5_000 },
  ],
};

traces['events-large'] = (() => {
  const traceEvents = [];
  for (let index = 0; index < 20_050; index += 1) {
    traceEvents.push({
      ph: 'X',
      name: 'Ev' + (index % 5),
      cat: 'cat' + (index % 2),
      pid: 1,
      tid: 1,
      ts: 1_000_000 + index * 10,
      dur: 100 + (index % 7) * 100,
    });
  }
  return { traceEvents };
})();

// Replay inputs.
traces['replay-method-steps'] = {
  steps: [
    { kind: 'action', method: 'click', params: { selector: '#btn' } },
    { kind: 'observe', method: 'observe', params: {} },
    { kind: 'wait', method: 'wait-ms', params: { ms: 100 } },
    { kind: 'human-gate', method: 'request-help', params: {} },
    { method: 'fill', target: { selector: '#kw' }, params: { value: 'x', ref: '@e1' } },
  ],
};

traces['empty-v3'] = { version: 3, steps: [], states: [] };

traces['view-rich'] = {
  version: 3,
  purpose: '查看器 <演示> 😀',
  started_at: '2023-11-14T22:13:20.000Z',
  recorded_at: '2023-11-14T22:13:30.000Z',
  stopped_by: 'user_finish',
  entry: { start_url: 'https://example.test/?q=<script>alert(1)</script>&x=1' },
  recorder: { cli: '0.4.6', vom: 1 },
  fps: 60,
  states: [
    { id: 's1', at: '2023-11-14T22:13:20.000Z', url: 'https://example.test/', title: 'Home <b>', body: 'hello <script>alert(1)</script>\n第二行 😀' },
    { id: 's2', at: '2023-11-14T22:13:21.000Z', url: 'https://example.test/next?q=<x>', title: 'Next', body: 'world' },
    { id: 's3', at: '2023-11-14T22:13:22.000Z', url: 'https://example.test/missing', body: '' },
  ],
  steps: [
    {
      id: 1,
      at: '2023-11-14T22:13:21.250Z',
      op: 'click',
      state: 's1',
      result: { state: 's2' },
      target: { ref: '@e1', role: 'button', name: '提交 <b>', ctx: 'main' },
      screenshot: 'data:image/jpeg;base64,QUJD',
      causedBy: [2, 3],
    },
    {
      id: 2,
      at: '2023-11-14T22:13:22.500Z',
      op: 'fill',
      state: 's2',
      result: { state: 's2' },
      target: { selector: '#name' },
      value: 'visible-value <x> & "q"',
      commit: 'blur',
    },
    {
      id: 3,
      at: '2023-11-14T22:13:23.750Z',
      op: 'fill',
      state: 's2',
      result: { state: 's2' },
      target: { name: '密码' },
      value: 'secret-value',
      commit: 'enter',
      redacted: true,
    },
    {
      id: 4,
      at: '2023-11-14T22:13:24.000Z',
      op: 'press',
      state: 's2',
      result: { state: 's3' },
      key: 'Enter',
      modifiers: ['ctrl', 'shift'],
      expects_navigation: true,
      target: { role: 'textbox', name: 'City <b>' },
    },
    {
      id: 5,
      at: '2023-11-14T22:13:25.000Z',
      op: 'select',
      state: 's3',
      result: { state: 's3' },
      target: { selector: '#city', role: 'select' },
      selection: [{ value: 'ny', label: 'New York' }, { value: 'la', label: '' }],
    },
    {
      id: 6,
      at: '2023-11-14T22:13:26.000Z',
      op: 'press',
      state: 's3',
      result: { state: 's3' },
      key: 'Escape',
      target: { role: 'body' },
    },
    { id: 7, at: '2023-11-14T22:13:27.000Z', op: 'switch_tab', state: 's3', result: { state: 's3' }, frameId: 2 },
    { id: 8, at: '2023-11-14T22:13:28.000Z', op: 'hover', state: 's3', result: { state: 's3' }, target: { selector: '#x' } },
  ],
  network: [
    { at: '2023-11-14T22:13:21.500Z', method: 'GET', url: 'https://example.test/api?q=<script>', status: 200, type: 'xhr' },
    { at: '2023-11-14T22:13:22.000Z', method: 'POST', url: 'https://example.test/login', status: 401, type: 'fetch' },
    { at: '2023-11-14T22:13:22.100Z', method: 'GET', url: 'https://example.test/slow', status: 0, type: 'document' },
    { at: '2023-11-14T22:13:23.000Z', method: 'DELETE', url: 'https://example.test/thing', status: 204, type: 'xhr' },
  ],
  screenshots: [
    { id: 'shot-1', at: '2023-11-14T22:13:29.000Z', label: '导出时页面 <x>', width: 120, height: 80, dataUrl: 'data:image/png;base64,cG5n' },
    { id: 'bad', label: 'bad', dataUrl: 'javascript:alert(1)' },
    { id: 'no-size', label: '', dataUrl: 'data:image/gif;base64,R0lGOD' },
  ],
  frames: [
    { frameId: 1, url: 'https://example.test/', depth: 0, stepCount: 2 },
    { frameId: 2, parentFrameId: 1, url: 'https://example.test/frame?q=<x>', depth: 1, stepCount: 1 },
    { frameId: 3, parentFrameId: 2, url: '', depth: 2, stepCount: 0 },
  ],
  spans: [
    { id: 's1', name: 'Task', cat: 'toplevel', tsMs: 1000, durMs: 30, selfMs: 20, depth: 0, parentId: null, frame: { frameId: '2', url: 'https://example.test/frame' }, thread: 'Main', process: 'Renderer' },
    { id: 's2', name: 'Paint <x>', cat: 'devtools.timeline', tsMs: 1010, durMs: 10, selfMs: 10, depth: 1, parentId: 's1', frame: { frameId: '2', url: 'https://example.test/frame' }, thread: 'Main', process: 'Renderer' },
    { id: 's3', name: 'Task', cat: 'toplevel', tsMs: 1000, durMs: 30, selfMs: 30, depth: 0, parentId: null, frame: { frameId: '3', url: 'https://example.test/other' } },
    { id: 's4', name: 'Async', cat: 'blink', tsMs: 1030, durMs: 4, selfMs: 4, depth: 0, parentId: 'missing', frame: null },
    { id: 's5', name: 'CycleA', cat: 'x', tsMs: 1040, durMs: 2, selfMs: 2, depth: 0, parentId: 's6' },
    { id: 's6', name: 'CycleB', cat: 'x', tsMs: 1041, durMs: 1, selfMs: 1, depth: 0, parentId: 's5' },
  ],
  spanSummary: {
    spans: 6,
    roots: 2,
    unfinished: 0,
    truncated: false,
    dropped: 1,
    selfTotalMs: 77,
    byFrame: [
      { key: '2', count: 2, totalMs: 40, selfMs: 30 },
      { key: '3', count: 1, totalMs: 30, selfMs: 30 },
      { key: '5', count: 0, totalMs: 0, selfMs: 0 },
    ],
    byPhase: [
      { key: 'X', count: 4, totalMs: 72, selfMs: 62 },
      { key: 'S', count: 1, totalMs: 4, selfMs: 4 },
      { key: 'M', count: 1, totalMs: 0, selfMs: 1 },
    ],
    criticalPath: {
      totalMs: 50,
      spanCount: 2,
      metric: 'self',
      framePath: ['2', '3'],
      path: [
        { name: 'Task', cat: 'toplevel', durMs: 30, selfMs: 30, frame: { frameId: '3', url: 'https://example.test/other' } },
        { name: 'Paint <x>', cat: 'devtools.timeline', durMs: 10, selfMs: 10, frame: { frameId: '2', url: 'https://example.test/frame' } },
      ],
    },
  },
  causalChains: [
    { id: 'c1', steps: [1, 2], inferred: false },
    { id: 'c2', steps: [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21], inferred: false, reason: 'long chain <x>' },
    { id: 'c3', steps: [1, 99], inferred: true, reason: 'no-explicit-causality' },
    { id: 'c4', steps: [], inferred: false },
  ],
  spanExport: { version: 1, strategy: 'none', total: 6, keep: 6, dropped: 0, criticalPathSpans: 2, closureAdded: 0, maxSpans: 2500, notes: [] },
  sampling: { version: 1, strategy: 'none', seed: 'bb-trace', total: 10, kept: 10, dropped: 0, ratio: 1, units: { total: 0, kept: 0, dropped: 0, metadata: 0, unpaired: 0, byKind: {} }, pairing: { intact: true, keptUnits: 0, droppedUnits: 0 }, notes: [], honest: true },
  exportBudget: { version: 1, budget: { maxEvents: 20000, maxSpans: 2500, maxSteps: 1000, maxStateChars: 4000, maxScreenshots: 20, maxScreenshotBytes: 2097152, maxBytes: 4194304 }, level: 'full', degraded: false, wouldDegrade: false, estimatedBytes: 100, actions: [], notes: [] },
};

traces['view-from-events'] = {
  version: 3,
  purpose: 'events only',
  started_at: '2023-11-14T22:13:20.000Z',
  recorded_at: '2023-11-14T22:13:30.000Z',
  states: [{ id: 's1', at: '2023-11-14T22:13:20.000Z', url: 'https://example.test/', body: 'ok' }],
  steps: [
    { id: 1, at: '2023-11-14T22:13:21.000Z', op: 'click', state: 's1', result: { state: 's1' }, target: { name: 'Go' } },
    { id: 2, at: '2023-11-14T22:13:22.000Z', op: 'fill', state: 's1', result: { state: 's1' }, target: { name: 'q' }, value: 'v', causedBy: [1] },
  ],
  traceEvents: [
    { ph: 'X', name: 'Task', cat: 'toplevel', pid: 1, tid: 1, ts: 1_000_000, dur: 30_000, args: { data: { frame: '2', url: 'https://example.test/frame' } } },
    { ph: 'X', name: 'Paint', cat: 'devtools.timeline', pid: 1, tid: 1, ts: 1_010_000, dur: 5_000 },
    { ph: 'S', name: 'Async', cat: 'blink', pid: 1, tid: 1, ts: 1_020_000, id: 'a1' },
    { ph: 'F', name: 'Async', cat: 'blink', pid: 1, tid: 1, ts: 1_026_000, id: 'a1' },
  ],
  causalChains: [{ id: 'chain-1', steps: [1, 2], inferred: false }],
};

traces['view-spans-only'] = {
  version: 3,
  steps: [],
  states: [],
  spans: [
    { id: 's1', name: 'Task', cat: 'toplevel', durMs: 12, selfMs: 12, depth: 0, frame: { frameId: 'frame-1' } },
    { id: 's2', name: 'Child', cat: 'x', durMs: 4, selfMs: 4, depth: 1, parentId: 's1', frame: { frameId: 'frame-1' } },
    { id: 's3', name: 'Other', cat: 'x', durMs: 6, selfMs: 6, depth: 0, frame: { frameId: 'frame-2' } },
  ],
  frames: [{ frameId: 'frame-1', url: 'https://x/?q=<script>alert(1)</script>', depth: 0 }],
  causalChains: [{ id: 'c1', steps: [1, 2], inferred: false }],
};

traces['view-large'] = (() => {
  const steps = [];
  for (let index = 0; index < 120; index += 1) {
    steps.push({
      id: index + 1,
      at: '2023-11-14T22:14:' + String(index % 60).padStart(2, '0') + '.000Z',
      op: index % 3 === 0 ? 'click' : (index % 3 === 1 ? 'fill' : 'press'),
      state: 's' + (index % 12),
      result: { state: 's' + ((index + 1) % 12) },
      target: { name: 'Target ' + index + ' ' + 'y'.repeat(20) },
      ...(index % 3 === 1 ? { value: 'value-' + index + '-' + 'v'.repeat(40), commit: 'blur' } : {}),
      ...(index % 3 === 2 ? { key: 'Enter', modifiers: ['ctrl'] } : {}),
    });
  }
  const states = [];
  for (let index = 0; index < 12; index += 1) {
    states.push({
      id: 's' + index,
      at: '2023-11-14T22:14:' + String(index).padStart(2, '0') + '.000Z',
      url: 'https://example.test/' + index,
      title: 'State ' + index,
      body: 'B'.repeat(4500) + ' 😀 ' + index,
    });
  }
  const network = [];
  for (let index = 0; index < 30; index += 1) {
    network.push({
      at: '2023-11-14T22:14:' + String(index % 60).padStart(2, '0') + '.500Z',
      method: index % 2 === 0 ? 'GET' : 'POST',
      url: 'https://example.test/api/' + index,
      status: 200 + (index % 3),
      type: 'xhr',
    });
  }
  return {
    version: 3,
    purpose: 'large viewer',
    started_at: '2023-11-14T22:14:00.000Z',
    recorded_at: '2023-11-14T22:15:00.000Z',
    states,
    steps,
    network,
    causalChains: [{ id: 'c1', steps: [1, 2, 3], inferred: true, reason: 'no-explicit-causality' }],
  };
})();

const debugArchive = {
  requests: [
    { startedAt: 1_700_000_001_500, method: 'GET', url: 'https://example.test/api', status: 200, type: 'xhr' },
    { startedAt: null, method: 'POST', url: 'https://example.test/login', status: 401, type: 'fetch' },
    { method: 'GET', url: 'https://example.test/unknown', status: null, type: 'document' },
  ],
};

// ---------------------------------------------------------------------------
// Build cases (recording -> Trace v3)
// ---------------------------------------------------------------------------
const buildCases = [
  { name: 'empty', recording: 'empty' },
  { name: 'small', recording: 'small' },
  { name: 'second', recording: 'second' },
  { name: 'frames-causal', recording: 'frames' },
  { name: 'unicode', recording: 'unicode' },
  { name: 'many', recording: 'many' },
  { name: 'budget-default', recording: 'budget' },
  { name: 'sampling-default', recording: 'sampling' },
  { name: 'sampling-duration', recording: 'sampling', options: { maxTraceEvents: 6 } },
  { name: 'sampling-head-tail', recording: 'sampling', options: { maxTraceEvents: 6, samplingStrategy: 'head-tail' } },
  { name: 'sampling-uniform', recording: 'sampling', options: { maxTraceEvents: 6, samplingStrategy: 'uniform', samplingSeed: 'seed-1' } },
  { name: 'sampling-none', recording: 'sampling', options: { maxTraceEvents: 6, samplingStrategy: 'none' } },
  { name: 'span-export', recording: 'spans', options: { maxExportSpans: 8 } },
  { name: 'span-export-tiny', recording: 'spans', options: { maxExportSpans: 2 } },
];

function build(recordingName, options) {
  return buildTraceV3(recordings[recordingName], options || {});
}

function pickMaxBytes(recordingName, extraOptions, level) {
  const base = build(recordingName, { ...(extraOptions || {}), maxExportBytes: 1_000_000_000 });
  const estimate = base.exportBudget ? base.exportBudget.estimatedBytes : 100_000;
  const candidates = [];
  for (let factor = 0.99; factor >= 0.05; factor -= 0.02) candidates.push(Math.max(1024, Math.floor(estimate * factor)));
  candidates.push(1024);
  for (const candidate of candidates) {
    const trace = build(recordingName, { ...(extraOptions || {}), maxExportBytes: candidate });
    if (trace.exportBudget && trace.exportBudget.level === level) return candidate;
  }
  throw new Error('no maxExportBytes found for ' + recordingName + ' level ' + level);
}

const compactBytes = pickMaxBytes('budget', {}, 'compact');
const minimalBytes = pickMaxBytes('budget', {}, 'minimal');
buildCases.push(
  { name: 'budget-compact', recording: 'budget', options: { maxExportBytes: compactBytes } },
  { name: 'budget-minimal', recording: 'budget', options: { maxExportBytes: minimalBytes } },
  { name: 'budget-steps', recording: 'budget', options: { maxExportBytes: compactBytes, maxExportSteps: 10 } },
  { name: 'budget-steps-only', recording: 'budget', options: { maxExportBytes: 1_000_000_000, maxExportSteps: 10 } },
);

// ---------------------------------------------------------------------------
// Summary / diff / view / replay cases
// ---------------------------------------------------------------------------
const summaryCases = [
  { name: 'empty', trace: 'empty' },
  { name: 'events-basic', trace: 'events-basic', top: 20 },
  { name: 'events-basic-top5', trace: 'events-basic', top: 5 },
  { name: 'events-basic-top1', trace: 'events-basic', top: 1 },
  { name: 'events-nested', trace: 'events-nested' },
  { name: 'events-large', trace: 'events-large' },
  { name: 'record-small', trace: 'record-small' },
];

const diffCases = [
  { name: 'empty-vs-basic', base: 'empty', head: 'events-basic', limit: 10 },
  { name: 'basic-vs-nested', base: 'events-basic', head: 'events-nested', limit: 10 },
  { name: 'nested-vs-basic', base: 'events-nested', head: 'events-basic', limit: 2 },
  { name: 'same', base: 'events-basic', head: 'events-basic' },
  { name: 'empty-vs-empty', base: 'empty', head: 'empty' },
  { name: 'record-vs-nested', base: 'record-small', head: 'events-nested' },
];

const viewCases = [
  { name: 'empty', trace: 'empty-v3' },
  { name: 'record-small', trace: 'record-small' },
  { name: 'rich', trace: 'view-rich' },
  { name: 'rich-limit2', trace: 'view-rich', limit: 2 },
  { name: 'rich-maxchars', trace: 'view-rich', maxChars: 20 },
  { name: 'rich-maxbytes-fallback', trace: 'view-rich', maxBytes: 1024 },
  { name: 'from-events', trace: 'view-from-events' },
  { name: 'spans-only', trace: 'view-spans-only' },
];

const replayCases = [
  { name: 'record-small', trace: 'record-small' },
  { name: 'method-steps', trace: 'replay-method-steps' },
  { name: 'empty', trace: 'empty-v3' },
  { name: 'frames', trace: 'frames-causal' },
];

const statusCases = [
  {
    name: 'tracing',
    result: { tracing: true, tabId: 8, events: 4, startedAt: T0, categories: 'devtools.timeline,blink' },
    now: T0 + 500,
  },
  {
    name: 'idle',
    result: { tracing: false, tabId: 8, events: 0, startedAt: null, categories: null },
    now: T0 + 500,
  },
  {
    name: 'no-events-yet',
    result: { tracing: true, tabId: 8, events: 0, startedAt: T0 },
    now: T0 + 1,
  },
  {
    name: 'bad-started-at',
    result: { tracing: true, events: 2, startedAt: 'not-a-number', tabId: null, categories: 5 },
    now: T0,
  },
];

// ---------------------------------------------------------------------------
// Writing fixtures
// ---------------------------------------------------------------------------
function writeJson(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  // Large analysis inputs (the 20k-event trace) are stored compact to keep the
  // corpus small; expected Trace v3 documents stay pretty because their exact
  // formatting is part of what the exporter is tested on.
  const pretty = JSON.stringify(value, null, 2) + '\n';
  const text = pretty.length > 400_000 ? JSON.stringify(value) + '\n' : pretty;
  fs.writeFileSync(file, text);
}

function writeText(file, value) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, value);
}

function prepareDirectories() {
  for (const sub of ['recordings', 'traces', 'expected/build', 'expected/summary', 'expected/diff', 'expected/view', 'expected/replay', 'expected/status']) {
    fs.mkdirSync(path.join(casesDir, sub), { recursive: true });
  }
}

function generate() {
  prepareDirectories();
  for (const [name, recording] of Object.entries(recordings)) {
    writeJson(path.join(casesDir, 'recordings', name + '.json'), recording);
  }

  const manifest = {
    schema: 1,
    source: 'lib/trace-v3.mjs + lib/trace-summary.mjs + cli/lib/diagnostic-summary.mjs + lib/trace-viewer.mjs + cli/lib/trace-replay.mjs',
    build: [],
    summary: [],
    diff: [],
    view: [],
    replay: [],
    status: [],
    cli: [],
  };

  // Build cases.
  for (const item of buildCases) {
    const trace = build(item.recording, item.options);
    const expected = 'expected/build/' + item.name + '.trace.json';
    writeText(path.join(casesDir, expected), JSON.stringify(trace, null, 2) + '\n');
    manifest.build.push({ name: item.name, recording: 'recordings/' + item.recording + '.json', options: item.options || {}, expected });
  }
  // Trace derived from the small recording, used by summary/view/replay/cli cases.
  traces['record-small'] = build('small', {});
  traces['frames-causal'] = build('frames', {});
  for (const [name, trace] of Object.entries(traces)) {
    writeJson(path.join(casesDir, 'traces', name + '.json'), trace);
  }
  writeJson(path.join(casesDir, 'traces', 'debug-archive.json'), debugArchive);

  // Summary cases.
  for (const item of summaryCases) {
    const trace = traces[item.trace];
    const top = item.top === undefined ? 20 : item.top;
    const summary = summarizeTrace(trace, { top });
    const diagnostics = summarizeTraceReport(summary);
    const result = { ...summary, diagnostics };
    const expected = 'expected/summary/' + item.name + '.json';
    const expectedText = 'expected/summary/' + item.name + '.txt';
    writeText(path.join(casesDir, expected), JSON.stringify(result, null, 2) + '\n');
    const lines = [];
    lines.push('events=' + summary.events + ' duration=' + summary.durationMs + 'ms longTasks=' + summary.longTaskCount);
    for (const entry of summary.topNames.slice(0, 10)) lines.push('  ' + entry.key + ' ×' + entry.count);
    if (summary.spanSummary) {
      const spans = summary.spanSummary;
      lines.push('span=' + spans.spans + ' roots=' + spans.roots + ' unfinished=' + spans.unfinished + ' truncated=' + spans.truncated + ' self=' + spans.selfTotalMs + 'ms');
      if (spans.criticalPath) lines.push('关键路径=' + spans.criticalPath.totalMs + 'ms（' + spans.criticalPath.spanCount + ' spans，' + (spans.criticalPath.metric || 'self') + '）');
      for (const frame of (spans.frames || []).slice(0, 5)) lines.push('  frame ' + frame.key + '：' + frame.count + ' spans / ' + frame.selfMs + 'ms');
      for (const span of (spans.topSpans || []).slice(0, 5)) lines.push('  ' + span.name + ' ' + span.durMs + 'ms（self ' + span.selfMs + 'ms）');
    }
    lines.push(...formatTraceSummaryLines(summary));
    writeText(path.join(casesDir, expectedText), lines.join('\n') + '\n');
    manifest.summary.push({ name: item.name, trace: 'traces/' + item.trace + '.json', top, expected, expectedText });
  }

  // Diff cases.
  for (const item of diffCases) {
    const base = traces[item.base];
    const head = traces[item.head];
    const limit = item.limit === undefined ? 10 : item.limit;
    const diff = diffTraceSummary(summarizeTrace(base), summarizeTrace(head), { top: limit });
    const diagnostics = summarizeTraceDiff(diff);
    const result = { ...diff, diagnostics };
    const expected = 'expected/diff/' + item.name + '.json';
    const expectedText = 'expected/diff/' + item.name + '.txt';
    writeText(path.join(casesDir, expected), JSON.stringify(result, null, 2) + '\n');
    const lines = [];
    lines.push('events ' + diff.events.base + ' → ' + diff.events.head + '（' + (diff.events.delta >= 0 ? '+' : '') + diff.events.delta + '）');
    lines.push('duration ' + diff.durationMs.base + 'ms → ' + diff.durationMs.head + 'ms');
    lines.push('longTasks ' + diff.longTaskCount.base + ' → ' + diff.longTaskCount.head);
    for (const change of diff.topChanges) lines.push('  ' + change.key + ' ' + change.base + ' → ' + change.head);
    if (diff.criticalPath) {
      lines.push('关键路径 ' + diff.criticalPath.base + 'ms → ' + diff.criticalPath.head + 'ms（' + (diff.criticalPath.delta >= 0 ? '+' : '') + diff.criticalPath.delta + 'ms）');
      lines.push('  路径 span ' + diff.criticalPath.baseSpans + ' → ' + diff.criticalPath.headSpans);
    }
    if (diff.spanCount) lines.push('span ' + diff.spanCount.base + ' → ' + diff.spanCount.head);
    lines.push(...formatTraceDiffLines(diff));
    writeText(path.join(casesDir, expectedText), lines.join('\n') + '\n');
    manifest.diff.push({ name: item.name, base: 'traces/' + item.base + '.json', head: 'traces/' + item.head + '.json', limit, expected, expectedText });
  }

  // View cases.
  for (const item of viewCases) {
    const trace = traces[item.trace];
    const viewerOptions = {};
    const limits = {};
    if (item.limit) limits.spanPageSize = item.limit;
    if (item.maxChars) limits.stateBodyChars = item.maxChars;
    if (Object.keys(limits).length) viewerOptions.limits = limits;
    if (item.maxBytes) viewerOptions.maxHtmlBytes = item.maxBytes;
    const report = renderTraceReport(trace, viewerOptions);
    const expectedHtml = 'expected/view/' + item.name + '.html';
    const expectedStats = 'expected/view/' + item.name + '.stats.json';
    writeText(path.join(casesDir, expectedHtml), report.html);
    writeText(path.join(casesDir, expectedStats), JSON.stringify(report.stats, null, 2) + '\n');
    manifest.view.push({
      name: item.name,
      trace: 'traces/' + item.trace + '.json',
      limit: item.limit || null,
      maxChars: item.maxChars || null,
      maxBytes: item.maxBytes || null,
      expectedHtml,
      expectedStats,
    });
  }
  // A degraded-only case: threshold sits between the default render and the
  // relaxed render, so the second pass fits but the first does not. The value
  // is computed from the real render sizes so it stays exact.
  {
    const trace = traces['view-large'];
    const defaultReport = renderTraceReport(trace, { maxHtmlBytes: 1_000_000_000 });
    const defaultBytes = defaultReport.stats.bytes;
    const threshold = Math.max(1024, defaultBytes - 1);
    const degradedReport = renderTraceReport(trace, { maxHtmlBytes: threshold });
    if (degradedReport.stats.degraded !== true || degradedReport.stats.fallback !== false) {
      throw new Error('degraded-only threshold did not work: ' + JSON.stringify(degradedReport.stats));
    }
    const expectedHtml = 'expected/view/large-degraded.html';
    const expectedStats = 'expected/view/large-degraded.stats.json';
    writeText(path.join(casesDir, expectedHtml), degradedReport.html);
    writeText(path.join(casesDir, expectedStats), JSON.stringify(degradedReport.stats, null, 2) + '\n');
    manifest.view.push({
      name: 'large-degraded',
      trace: 'traces/view-large.json',
      limit: null,
      maxChars: null,
      maxBytes: threshold,
      expectedHtml,
      expectedStats,
    });
    const fallbackReport = renderTraceReport(trace, { maxHtmlBytes: 1024 });
    writeText(path.join(casesDir, 'expected/view/large-fallback.html'), fallbackReport.html);
    writeText(path.join(casesDir, 'expected/view/large-fallback.stats.json'), JSON.stringify(fallbackReport.stats, null, 2) + '\n');
    manifest.view.push({
      name: 'large-fallback',
      trace: 'traces/view-large.json',
      limit: null,
      maxChars: null,
      maxBytes: 1024,
      expectedHtml: 'expected/view/large-fallback.html',
      expectedStats: 'expected/view/large-fallback.stats.json',
    });
  }

  // Replay cases (source is a placeholder so the fixture is path independent).
  for (const item of replayCases) {
    const trace = traces[item.trace];
    const normalized = normalizeTraceSteps(trace);
    const summary = summarizeReplayPlan(normalized, { source: '<TRACE>' });
    const expected = 'expected/replay/' + item.name + '.json';
    const expectedText = 'expected/replay/' + item.name + '.txt';
    writeText(path.join(casesDir, expected), JSON.stringify(summary, null, 2) + '\n');
    writeText(path.join(casesDir, expectedText), JSON.stringify(summary, null, 2) + '\n');
    manifest.replay.push({ name: item.name, trace: 'traces/' + item.trace + '.json', expected, expectedText });
  }

  // Status summaries use a fixed clock so elapsed time is deterministic.
  for (const item of statusCases) {
    const summary = summarizeTraceStatus(item.result, { now: item.now });
    const expected = 'expected/status/' + item.name + '.json';
    writeText(path.join(casesDir, expected), JSON.stringify(summary, null, 2) + '\n');
    manifest.status.push({ name: item.name, result: item.result, now: item.now, expected });
  }

  // CLI case names are recorded for the audit trail; `--check` defines the
  // arguments itself so no path-dependent expectation is committed.
  manifest.cli = cliCases().map((item) => item.name);
  manifest.counts = {
    recordings: Object.keys(recordings).length,
    traces: Object.keys(traces).length + 1,
    build: manifest.build.length,
    summary: manifest.summary.length,
    diff: manifest.diff.length,
    view: manifest.view.length,
    replay: manifest.replay.length,
    status: manifest.status.length,
    cli: manifest.cli.length,
  };
  writeJson(path.join(casesDir, 'manifest.json'), manifest);
  console.log('wrote fixtures to ' + path.relative(repoRoot, casesDir));
  console.log(JSON.stringify(manifest.counts, null, 2));
}

// ---------------------------------------------------------------------------
// CLI cases and the two-CLI comparison
// ---------------------------------------------------------------------------
function cliCases() {
  const cases = [];
  const add = (name, commandArgs, extra = {}) => cases.push({ name, args: commandArgs, ...extra });
  // subcommand contract
  add('trace-no-sub', ['trace']);
  add('trace-no-sub-json', ['trace', '--json']);
  add('trace-unknown-sub', ['trace', 'nosuch']);
  add('trace-unknown-sub-json', ['trace', 'nosuch', '--json']);
  add('record-no-sub', ['record']);
  add('record-no-sub-json', ['record', '--json']);
  add('record-unknown-sub', ['record', 'nosuch']);
  add('record-unknown-sub-json', ['record', 'nosuch', '--json']);
  // record export
  add('record-export-text', ['record', 'export', '--out', 'out/basic']);
  add('record-export-json', ['record', 'export', '--out', 'out/json', '--json']);
  add('record-export-default-out', ['record', 'export']);
  add('record-export-prefix', ['record', 'export', 'rec-sm', '--out', 'out/prefix']);
  add('record-export-second', ['record', 'export', 'rec-second', '--out', 'out/second']);
  add('record-export-missing-id', ['record', 'export', 'nope', '--out', 'out/missing']);
  add('record-export-missing-id-json', ['record', 'export', 'nope', '--out', 'out/missing', '--json']);
  add('record-export-no-recordings', ['record', 'export', '--session', 'empty', '--out', 'out/none']);
  add('record-export-no-recordings-json', ['record', 'export', '--session', 'empty', '--out', 'out/none', '--json']);
  add('record-export-existing-dir', ['record', 'export', '--out', 'existing-dir']);
  add('record-export-out-file', ['record', 'export', '--out', 'file.txt']);
  add('record-export-out-file-json', ['record', 'export', '--out', 'file.txt', '--json']);
  add('record-export-out-empty', ['record', 'export', '--out=']);
  add('record-export-out-empty-json', ['record', 'export', '--out=', '--json']);
  add('record-export-out-parent-missing', ['record', 'export', '--out', 'no-such-dir/deep']);
  add('record-export-out-parent-missing-json', ['record', 'export', '--out', 'no-such-dir/deep', '--json']);
  add('record-export-out-trailing', ['record', 'export', '--out', 'newdir/']);
  add('record-export-extra-arg', ['record', 'export', 'a', 'b']);
  add('record-export-unknown-flag', ['record', 'export', '--limit', '3']);
  add('record-export-unknown-flag-json', ['record', 'export', '--limit', '3', '--json']);
  add('record-export-empty-session', ['record', 'export', '--session=']);
  add('record-export-dry-run', ['record', 'export', '--out', 'trace-dir', '--screenshot', '--dry-run']);
  add('record-export-dry-run-json', ['record', 'export', '--out', 'trace-dir', '--screenshot', '--dry-run', '--json']);
  add('record-export-dry-run-default', ['record', 'export', '--dry-run', '--json']);
  add('record-export-screenshot', ['record', 'export', '--out', 'out/shot', '--screenshot', '--json'], { maskTrace: true });
  add('record-export-rpc-failure', ['record', 'export', '--session', 'rpcfail', '--out', 'out/fail']);
  add('record-export-rpc-failure-json', ['record', 'export', '--session', 'rpcfail', '--out', 'out/fail', '--json']);
  add('trace-start-rpc-failure', ['trace', 'start', '--session', 'rpcfail']);
  add('trace-start-rpc-failure-json', ['trace', 'start', '--session', 'rpcfail', '--json']);
  add('trace-status-rpc-failure-json', ['trace', 'status', '--session', 'rpcfail', '--json']);
  add('trace-stop-rpc-failure-json', ['trace', 'stop', '--session', 'rpcfail', '--json']);
  // trace summary
  add('summary-text', ['trace', 'summary', 'traces/events-basic.json']);
  add('summary-json', ['trace', 'summary', 'traces/events-basic.json', '--json']);
  add('summary-limit', ['trace', 'summary', 'traces/events-basic.json', '--limit', '3']);
  add('summary-file-flag', ['trace', 'summary', '--file', 'traces/events-nested.json']);
  add('summary-empty', ['trace', 'summary', 'traces/empty.json']);
  add('summary-empty-json', ['trace', 'summary', 'traces/empty.json', '--json']);
  add('summary-large', ['trace', 'summary', 'traces/events-large.json', '--json']);
  add('summary-missing-file', ['trace', 'summary', 'traces/nope.json']);
  add('summary-missing-file-json', ['trace', 'summary', 'traces/nope.json', '--json']);
  add('summary-v3-no-events', ['trace', 'summary', 'traces/record-small.json']);
  add('summary-missing-positional', ['trace', 'summary']);
  add('summary-missing-positional-json', ['trace', 'summary', '--json']);
  add('summary-extra-arg', ['trace', 'summary', 'a.json', 'b.json']);
  add('summary-limit-zero', ['trace', 'summary', 'traces/events-basic.json', '--limit', '0', '--json']);
  add('summary-limit-text', ['trace', 'summary', 'traces/events-basic.json', '--limit', 'abc', '--json']);
  add('summary-dry-run', ['trace', 'summary', 'traces/events-basic.json', '--dry-run']);
  add('summary-dry-run-json', ['trace', 'summary', 'traces/events-basic.json', '--dry-run', '--json']);
  // trace diff
  add('diff-text', ['trace', 'diff', 'traces/events-basic.json', 'traces/events-nested.json']);
  add('diff-json', ['trace', 'diff', 'traces/events-basic.json', 'traces/events-nested.json', '--json']);
  add('diff-limit', ['trace', 'diff', 'traces/events-basic.json', 'traces/events-nested.json', '--limit', '2']);
  add('diff-same', ['trace', 'diff', 'traces/events-basic.json', 'traces/events-basic.json']);
  add('diff-empty', ['trace', 'diff', 'traces/empty.json', 'traces/empty.json', '--json']);
  add('diff-missing-args', ['trace', 'diff']);
  add('diff-one-arg', ['trace', 'diff', 'traces/empty.json']);
  add('diff-one-arg-json', ['trace', 'diff', 'traces/empty.json', '--json']);
  add('diff-extra-arg', ['trace', 'diff', 'a.json', 'b.json', 'c.json']);
  add('diff-missing-base', ['trace', 'diff', 'traces/nope.json', 'traces/empty.json']);
  add('diff-missing-base-json', ['trace', 'diff', 'traces/nope.json', 'traces/empty.json', '--json']);
  add('diff-bad-json', ['trace', 'diff', 'traces/bad.json', 'traces/empty.json'], { compare: 'exit' });
  add('diff-dry-run', ['trace', 'diff', 'traces/events-basic.json', 'traces/events-nested.json', '--dry-run']);
  add('diff-dry-run-json', ['trace', 'diff', 'traces/events-basic.json', 'traces/events-nested.json', '--dry-run', '--json']);
  // trace view
  add('view-text', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/rich.html']);
  add('view-json', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/rich.html', '--json']);
  add('view-default-out', ['trace', 'view', 'traces/empty-v3.json']);
  add('view-empty-json', ['trace', 'view', 'traces/empty-v3.json', '--json']);
  add('view-record-json', ['trace', 'view', 'traces/record-small.json', '--json']);
  add('view-from-events', ['trace', 'view', 'traces/view-from-events.json', '--json']);
  add('view-spans-only', ['trace', 'view', 'traces/view-spans-only.json', '--json']);
  add('view-limit', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/limit.html', '--limit', '2', '--json']);
  add('view-maxchars', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/chars.html', '--max-chars', '20', '--json']);
  add('view-maxbytes-fallback', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/small.html', '--max-bytes', '1024', '--json']);
  add('view-debug', ['trace', 'view', 'traces/view-basic.json', '--debug', 'traces/debug-archive.json', '--out', 'view/debug.html', '--json']);
  add('view-debug-missing', ['trace', 'view', 'traces/view-basic.json', '--debug', 'traces/nope.json', '--json']);
  add('view-file-flag', ['trace', 'view', '--file', 'traces/view-rich.json', '--out', 'view/file.html', '--json']);
  add('view-missing-file', ['trace', 'view', 'traces/nope.json']);
  add('view-missing-file-json', ['trace', 'view', 'traces/nope.json', '--json']);
  add('view-not-v3', ['trace', 'view', 'traces/events-basic.json']);
  add('view-not-v3-json', ['trace', 'view', 'traces/events-basic.json', '--json']);
  add('view-missing-positional', ['trace', 'view']);
  add('view-missing-positional-json', ['trace', 'view', '--json']);
  add('view-extra-arg', ['trace', 'view', 'a.json', 'b.json']);
  add('view-out-dir', ['trace', 'view', 'traces/empty-v3.json', '--out', 'existing-dir']);
  add('view-out-dir-json', ['trace', 'view', 'traces/empty-v3.json', '--out', 'existing-dir', '--json']);
  add('view-out-empty', ['trace', 'view', 'traces/empty-v3.json', '--out=']);
  add('view-out-parent-missing', ['trace', 'view', 'traces/empty-v3.json', '--out', 'nope/viewer.html']);
  add('view-maxbytes-range', ['trace', 'view', 'traces/empty-v3.json', '--max-bytes', '10', '--json']);
  add('view-maxchars-range', ['trace', 'view', 'traces/empty-v3.json', '--max-chars', '3', '--json']);
  add('view-limit-zero', ['trace', 'view', 'traces/empty-v3.json', '--limit', '0', '--json']);
  add('view-unknown-flag', ['trace', 'view', 'traces/empty-v3.json', '--session', 's1', '--json']);
  add('view-dry-run', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/dry.html', '--dry-run']);
  add('view-dry-run-json', ['trace', 'view', 'traces/view-rich.json', '--out', 'view/dry.html', '--dry-run', '--json']);
  add('view-dry-run-default', ['trace', 'view', 'traces/view-rich.json', '--dry-run', '--json']);
  add('view-dry-run-out-ignored', ['trace', 'view', 'traces/view-rich.json', '--out', 'existing-dir', '--dry-run', '--json']);
  // trace start / stop
  add('trace-start', ['trace', 'start']);
  add('trace-start-json', ['trace', 'start', '--json']);
  add('trace-start-dry-run', ['trace', 'start', '--dry-run']);
  add('trace-start-dry-run-json', ['trace', 'start', '--dry-run', '--json']);
  add('trace-status-text', ['trace', 'status'], { maskElapsed: true });
  add('trace-status-json', ['trace', 'status', '--json'], { maskElapsed: true });
  add('trace-status-dry-run', ['trace', 'status', '--dry-run', '--json']);
  add('trace-stop', ['trace', 'stop', '--out', 'out/stop-trace.json']);
  add('trace-stop-json', ['trace', 'stop', '--out', 'out/stop-trace.json', '--json']);
  add('trace-stop-no-out', ['trace', 'stop']);
  add('trace-stop-empty-trace', ['trace', 'stop', '--session', 'empty', '--out', 'out/stop-empty.json', '--json']);
  add('trace-stop-out-file', ['trace', 'stop', '--out', 'file.txt']);
  add('trace-stop-out-dir', ['trace', 'stop', '--out', 'existing-dir', '--json']);
  add('trace-stop-dry-run', ['trace', 'stop', '--out', 'out/stop-trace.json', '--dry-run', '--json']);
  add('trace-stop-dry-run-no-out', ['trace', 'stop', '--dry-run']);
  add('trace-stop-unknown-flag', ['trace', 'stop', '--limit', '3', '--json']);
  add('trace-start-unknown-flag', ['trace', 'start', '--out', 'x', '--json']);
  // replay
  add('replay-none', ['replay']);
  add('replay-none-json', ['replay', '--json']);
  add('replay-extra-arg', ['replay', 'a.json', 'b.json']);
  add('replay-missing-file', ['replay', 'traces/nope.json']);
  add('replay-missing-file-json', ['replay', 'traces/nope.json', '--json']);
  add('replay-dry', ['replay', 'traces/record-small.json', '--dry-run']);
  add('replay-dry-json', ['replay', 'traces/record-small.json', '--dry-run', '--json']);
  add('replay-dry-method', ['replay', 'traces/replay-method-steps.json', '--dry-run', '--json']);
  add('replay-dry-empty', ['replay', 'traces/empty-v3.json', '--dry-run', '--json']);
  add('replay-dry-frames', ['replay', 'traces/frames-causal.json', '--dry-run', '--json']);
  add('replay-run-empty-steps', ['replay', 'traces/empty-v3.json', '--json']);
  add('replay-run-fail', ['replay', 'traces/record-small.json', '--session', 'fail']);
  add('replay-run-fail-json', ['replay', 'traces/record-small.json', '--session', 'fail', '--json']);
  add('replay-run-ok', ['replay', 'traces/record-small.json', '--session', 'ok']);
  add('replay-run-ok-json', ['replay', 'traces/record-small.json', '--session', 'ok', '--json']);
  add('replay-until-visible', ['replay', 'traces/record-small.json', '--session', 'ok', '--until-visible', '#result']);
  add('replay-until-visible-json', ['replay', 'traces/record-small.json', '--session', 'ok', '--until-visible', '#result', '--json']);
  add('replay-until-visible-timeout', ['replay', 'traces/record-small.json', '--session', 'ok', '--until-visible', '#never', '--wait-timeout-ms', '50', '--json']);
  add('replay-save-full', ['replay', 'traces/record-small.json', '--session', 'ok', '--save-full', 'out/observation.txt']);
  add('replay-save-full-json', ['replay', 'traces/record-small.json', '--session', 'ok', '--save-full', 'out/observation.txt', '--json']);
  add('replay-unknown-flag', ['replay', 'traces/record-small.json', '--replay-file', 'x', '--json']);
  add('replay-empty-until-visible', ['replay', 'traces/record-small.json', '--until-visible=', '--json']);
  return cases;
}

function baseFiles() {
  return {
    'file.txt': 'x',
    'traces/bad.json': '{not json',
    'traces/view-basic.json': JSON.stringify({ version: 3, steps: [], states: [], entry: { start_url: 'https://example.test/' } }, null, 2) + '\n',
  };
}

function copyDir(source, target) {
  fs.mkdirSync(target, { recursive: true });
  for (const entry of fs.readdirSync(source, { withFileTypes: true })) {
    const from = path.join(source, entry.name);
    const to = path.join(target, entry.name);
    if (entry.isDirectory()) copyDir(from, to);
    else fs.copyFileSync(from, to);
  }
}

function resetWorkdir() {
  fs.rmSync(workDir, { recursive: true, force: true });
  fs.mkdirSync(path.join(workDir, 'home'), { recursive: true });
  copyDir(path.join(casesDir, 'traces'), path.join(workDir, 'traces'));
  for (const [name, content] of Object.entries(baseFiles())) writeText(path.join(workDir, name), content);
  fs.mkdirSync(path.join(workDir, 'existing-dir'), { recursive: true });
  fs.writeFileSync(path.join(workDir, 'existing-dir', 'keep.txt'), 'keep\n');
  fs.mkdirSync(path.join(workDir, 'out'), { recursive: true });
  fs.mkdirSync(path.join(workDir, 'view'), { recursive: true });
  fs.mkdirSync(path.join(workDir, 'pre'), { recursive: true });
}

function snapshot(root, directory = '') {
  const result = {};
  const base = path.join(root, directory);
  for (const entry of fs.readdirSync(base, { withFileTypes: true })) {
    const relative = directory ? directory + '/' + entry.name : entry.name;
    if (relative === 'home') continue;
    if (relative === 'traces' && directory === '') continue;
    if (entry.isDirectory()) Object.assign(result, snapshot(root, relative));
    else result[relative] = fs.readFileSync(path.join(base, entry.name));
  }
  return result;
}

function maskElapsed(text) {
  return text
    .replace(/"elapsedMs":\d+/g, '"elapsedMs":<ELAPSED>')
    .replace(/已录 \d+ms/g, '已录 <ELAPSED>ms');
}

function maskScreenshotAt(text) {
  return text.replace(/("id": "shot-1",\s*"at": ")[^"]+"/g, '$1<NOW>"');
}

function stubServer(state) {
  const server = http.createServer((request, response) => {
    let body = '';
    request.on('data', (chunk) => { body += chunk; });
    request.on('end', () => {
      const send = (payload) => {
        const text = JSON.stringify(payload);
        response.writeHead(200, {
          'content-type': 'application/json',
          'content-length': Buffer.byteLength(text),
        });
        response.end(text);
      };
      if (request.url === '/health') {
        send({ ok: true, pid: process.pid, port: server.address().port, version: '0.4.6' });
        return;
      }
      let parsed = {};
      try { parsed = JSON.parse(body || '{}'); } catch { /* ignore */ }
      const method = parsed.method;
      const params = parsed.params || {};
      const session = params.session;
      if (session === 'rpcfail') {
        // Exercises both CLIs' daemon-failure envelopes and recovery advice.
        send({ ok: false, error: { code: 'E_SESSION_PAUSED', message: '人工接管中' } });
        return;
      }
      let result;
      if (method === 'record.list') {
        result = { recordings: session === 'empty' ? [] : [recordings.small, recordings.second] };
      } else if (method === 'screenshot') {
        result = { dataUrl: 'data:image/png;base64,QUJD', width: 10, height: 20 };
      } else if (method === 'trace.start') {
        result = { tabId: 8 };
      } else if (method === 'trace.status') {
        // Keys are alphabetical: the Rust CLI parses daemon replies into a sorted map.
        result = { categories: 'devtools.timeline,blink', events: 4, startedAt: T0, tabId: 8, tracing: true };
      } else if (method === 'trace.stop') {
        result = session === 'empty'
          ? { durationMs: 0, events: 0, summary: { categories: [], events: 0, topNames: [] }, tabId: 8, trace: '' }
          : {
            durationMs: 200,
            events: 4,
            summary: {
              categories: [{ category: 'devtools.timeline', count: 3 }, { category: 'blink', count: 1 }],
              events: 4,
              spanMs: 300,
              topNames: [{ count: 3, name: 'Task' }, { count: 1, name: 'Paint' }],
            },
            tabId: 8,
            trace: '{\n  "traceEvents": [\n    {"ph":"X"}\n  ]\n}\n',
          };
      } else if (method === 'plan') {
        if (session === 'ok') {
          result = {
            completed: 2,
            observation: { changed: 3, refs: 5, text: '观察文本 😀\n第二行' },
            steps: [
              { index: 0, method: 'click', ok: true },
              { index: 1, method: 'fill', ok: true },
            ],
          };
        } else if (session === 'fail') {
          result = {
            completed: 1,
            failedAt: 1,
            steps: [
              { index: 0, method: 'click', ok: true },
              { error: { code: 'E_STALE_REF', message: 'stale' }, index: 1, method: 'fill', ok: false },
            ],
          };
        } else {
          result = { completed: 0, steps: [] };
        }
      } else if (method === 'wait-for-element') {
        result = params.selector === '#never' ? undefined : { satisfied: true };
        if (params.selector === '#never') {
          send({ ok: false, error: { code: 'E_TIMEOUT', message: '等待超时' } });
          return;
        }
      } else {
        result = {};
      }
      state.requests.push({ method, params });
      send({ ok: true, result });
    });
  });
  return server;
}

function runCli(binary, cliArgs, env) {
  return new Promise((resolve) => {
    // Inherited session variables would otherwise leak into both CLIs.
    const baseEnv = { ...process.env };
    delete baseEnv.BB_SESSION;
    delete baseEnv.BB_SESSION_SCOPE;
    delete baseEnv.BB_AUTO_START;
    delete baseEnv.BB_HOME;
    // The host may inject a session id that the CLI would turn into an
    // implicit session scope.
    delete baseEnv.DSH_SESSION_ID;
    const child = spawn(binary[0], [...binary.slice(1), ...cliArgs], {
      cwd: workDir,
      env: { ...baseEnv, ...env },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('close', (code) => resolve({ code, stdout, stderr }));
  });
}

function compareRun(expected, actual, extra = {}) {
  const differences = [];
  if (expected.code !== actual.code) differences.push(`exit ${expected.code} != ${actual.code}`);
  let leftStdout = expected.stdout;
  let rightStdout = actual.stdout;
  let leftStderr = expected.stderr;
  let rightStderr = actual.stderr;
  if (extra.maskElapsed) {
    leftStdout = maskElapsed(leftStdout);
    rightStdout = maskElapsed(rightStdout);
  }
  if (extra.compare !== 'exit') {
    if (leftStdout !== rightStdout) {
      differences.push('stdout differs:\n--- node ---\n' + leftStdout + '\n--- rust ---\n' + rightStdout);
    }
    if (leftStderr !== rightStderr) {
      differences.push('stderr differs:\n--- node ---\n' + leftStderr + '\n--- rust ---\n' + rightStderr);
    }
    const leftFiles = Object.keys(expected.files || {});
    const rightFiles = Object.keys(actual.files || {});
    for (const name of new Set([...leftFiles, ...rightFiles])) {
      let left = expected.files[name];
      let right = actual.files[name];
      if (left === undefined) { differences.push(`file missing in node: ${name}`); continue; }
      if (right === undefined) { differences.push(`file missing in rust: ${name}`); continue; }
      if (extra.maskTrace && name.endsWith('trace.json')) {
        left = Buffer.from(maskScreenshotAt(left.toString('utf8')));
        right = Buffer.from(maskScreenshotAt(right.toString('utf8')));
      }
      if (!left.equals(right)) {
        differences.push(`file differs: ${name}\n--- node ---\n${left.toString('utf8')}\n--- rust ---\n${right.toString('utf8')}`);
      }
    }
  }
  return differences;
}

async function check() {
  if (!RUST_BIN || !fs.existsSync(RUST_BIN)) {
    throw new Error('Rust CLI binary not found; build `cargo build -p bb-cli` or pass --rust-bin <path>');
  }
  resetWorkdir();
  const state = { requests: [] };
  const server = stubServer(state);
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const port = server.address().port;
  fs.writeFileSync(path.join(workDir, 'home', 'daemon.json'), JSON.stringify({ pid: process.pid, port, token: 'oracle-token', version: '0.4.6', startedAt: Date.now(), tls: false }));
  const env = {
    BB_HOME: path.join(workDir, 'home'),
    BB_AUTO_START: '0',
  };
  const daemonJson = JSON.stringify({ pid: process.pid, port, token: 'oracle-token', version: '0.4.6', startedAt: Date.now(), tls: false });
  const prepare = () => {
    resetWorkdir();
    fs.writeFileSync(path.join(workDir, 'home', 'daemon.json'), daemonJson);
  };
  const cases = cliCases().filter((item) => !ONLY || item.name.includes(ONLY));
  let passed = 0;
  const failures = [];
  for (const item of cases) {
    prepare();
    const nodeResult = await runCli([node, path.join(repoRoot, 'cli', 'bridge.mjs')], item.args, env);
    const nodeFiles = snapshot(workDir);
    prepare();
    const rustResult = await runCli([RUST_BIN], item.args, env);
    const rustFiles = snapshot(workDir);
    const differences = compareRun(
      { ...nodeResult, files: nodeFiles },
      { ...rustResult, files: rustFiles },
      { maskElapsed: item.maskElapsed, maskTrace: item.maskTrace, compare: item.compare },
    );
    if (differences.length) {
      failures.push({ name: item.name, differences });
      console.log(`FAIL ${item.name}`);
      for (const difference of differences.slice(0, 3)) console.log('  ' + difference.split('\n').slice(0, 24).join('\n  '));
    } else {
      passed += 1;
    }
  }
  server.close();
  const reportPath = path.join(repoRoot, '.tmp', 'trace-record', 'cli-parity.json');
  fs.mkdirSync(path.dirname(reportPath), { recursive: true });
  fs.writeFileSync(
    reportPath,
    JSON.stringify(
      {
        rustBin: path.relative(repoRoot, RUST_BIN),
        node: process.version,
        passed,
        total: cases.length,
        failures: failures.map((item) => item.name),
        passedCases: cases.filter((item) => !failures.some((failure) => failure.name === item.name)).map((item) => item.name),
      },
      null,
      2,
    ) + '\n',
  );
  console.log(`\nCLI parity: ${passed}/${cases.length} passed`);
  console.log('report: ' + path.relative(repoRoot, reportPath));
  if (failures.length) {
    console.log('failures: ' + failures.map((item) => item.name).join(', '));
    process.exitCode = 1;
  }
}

if (CHECK) {
  await check();
} else {
  generate();
}
