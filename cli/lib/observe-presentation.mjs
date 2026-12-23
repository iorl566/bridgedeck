// cli/lib/observe-presentation.mjs —— 0.7.1 对齐（C1/C2/C3）：observe/open 的人类输出策略。
//
// 口径（适配我们只有“全文 VOM”的现状，不照搬 0.7.1 的 Rust presentation.rs）：
//   - 小页面（≤ soft 4KiB）：原样输出，不改变现有体验；
//   - 中等/大页面（默认 auto）：输出“紧凑预览”。优先保留可交互元素 [@eN]、dialog/alert/menu、
//     <main> 内容；折叠导航/页脚/侧栏等 chrome 与主内容外的独立文本；预览硬上限 6KiB；
//     折叠处给 `…（已折叠 N 行）` 标记与 `--full/--find/--start-line/--save-full` 提示；
//   - `--full`（人类）：展开；页面 > 8KiB 时改出“行索引”（优先可交互/标题/对话框行，带 L 行号），
//     上限 12KiB，提示用 --start-line/--json 读全文；
//   - `--json`：默认保留完整 observation（机器契约）；`--compact --json` 才压缩并附 presentation；
//   - `--find/--start-line` 走专门的检索/切片路径（见 observe-filter），不经过本模块。
import { cutUtf8, formatBytesShort, utf8Bytes } from './output-budget.mjs';

const CHROME_ROLES = new Set(['navigation', 'banner', 'contentinfo', 'complementary']);
const DIALOG_ROLES = new Set(['dialog', 'alert', 'alertdialog', 'menu', 'menubar', 'listbox', 'tooltip']);
const PLAIN_ROLES = new Set(['paragraph', 'listitem', 'cell', 'row', 'text', 'note', 'article', 'figure', 'separator', 'progressbar']);

function indentOf(line) {
  const match = /^ */.exec(line);
  return match ? match[0].length : 0;
}

function analyseLines(lines) {
  const stack = [];
  const items = [];
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    const indent = indentOf(line);
    while (stack.length && stack[stack.length - 1].indent >= indent) stack.pop();
    const match = /^\s*- ([A-Za-z][A-Za-z0-9_-]*)/.exec(line);
    const role = match ? match[1].toLowerCase() : null;
    const ancestors = stack.map((entry) => entry.role).filter(Boolean);
    const inMain = ancestors.includes('main');
    const inChrome = !inMain && ancestors.some((name) => CHROME_ROLES.has(name));
    const inDialog = ancestors.some((name) => DIALOG_ROLES.has(name));
    const interactive = /\[@e\d+\]/.test(line);
    let priority;
    const plain = !role || PLAIN_ROLES.has(role);
    if (role === 'document' || inDialog || (role && DIALOG_ROLES.has(role))) priority = 0;
    else if (inChrome || (role && CHROME_ROLES.has(role))) priority = 3;
    else if (interactive) priority = 0;
    else if (inMain || role === 'main') priority = plain ? 2 : 1;
    else priority = plain ? 3 : 2;
    items.push({ index, line, indent, role, priority, interactive });
    if (role) stack.push({ indent, role });
  }
  return items;
}

function foldedLine(indent, count) {
  return ' '.repeat(Math.min(indent, 8)) + '…（已折叠 ' + count + ' 行）';
}

/** 紧凑预览：按优先级阈值折叠，直到 ≤ hardBytes；返回行文本。 */
function buildCompact(items, threshold) {
  const out = [];
  let folded = 0;
  let runs = 0;
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i];
    if (item.priority <= threshold) {
      out.push(item.line);
      continue;
    }
    let j = i;
    while (j < items.length && items[j].priority > threshold) j += 1;
    const count = j - i;
    folded += count;
    runs += 1;
    out.push(foldedLine(items[i].indent, count));
    i = j - 1;
  }
  return { text: out.join('\n'), folded, runs };
}

/** 展开模式（--full）且页面 > indexFrom：行索引（优先可交互/对话/标题/main 结构）。 */
function buildLineIndex(items, maxBytes) {
  const budget = Math.max(512, maxBytes - 220);
  const shown = [];
  let used = 0;
  let omitted = 0;
  for (const item of items) {
    const wanted = item.priority <= 1 || item.role === 'heading';
    if (!wanted) {
      omitted += 1;
      continue;
    }
    const text = 'L' + (item.index + 1) + ': ' + item.line.trim();
    const size = utf8Bytes(text) + (shown.length ? 1 : 0);
    if (used + size > budget) {
      omitted += 1;
      continue;
    }
    shown.push(text);
    used += size;
  }
  const tail = omitted > 0 ? '\n…（行索引省略 ' + omitted + ' 行；用 --start-line N --line-count K 读区间、--json 取全文）' : '';
  return { text: shown.join('\n') + tail, shown: shown.length, omitted };
}

/**
 * @param {string} text 完整 observation 文本
 * @param {object} [options]
 * @param {'auto'|'compact'|'full'} [options.mode='auto']
 * @param {number} [options.softBytes=4096]
 * @param {number} [options.hardBytes=6144]
 * @param {number} [options.expandedHardBytes=12288]
 * @param {number} [options.indexFromBytes=8192]
 */
export function presentObservation(text, options = {}) {
  const value = String(text == null ? '' : text);
  const mode = options.mode === 'compact' ? 'compact' : (options.mode === 'full' ? 'full' : 'auto');
  const softBytes = options.softBytes ?? 4096;
  const hardBytes = options.hardBytes ?? 6144;
  const expandedHardBytes = options.expandedHardBytes ?? 12288;
  const indexFromBytes = options.indexFromBytes ?? 8192;
  const lines = value.replace(/\r\n?/g, '\n').split('\n');
  const totalLines = lines.length;
  const totalBytes = utf8Bytes(value);
  const base = { mode: 'full', compacted: false, indexed: false, foldedLines: 0, totalLines, totalBytes, shownBytes: totalBytes, truncated: false };
  if (!value) return { ...base, text: '' };

  if (mode === 'full') {
    if (totalBytes <= indexFromBytes) return { ...base, text: value };
    const items = analyseLines(lines);
    const index = buildLineIndex(items, expandedHardBytes);
    const out = index.text;
    const shownBytes = utf8Bytes(out);
    return {
      ...base,
      mode: 'expanded',
      indexed: true,
      text: out,
      shownBytes,
      truncated: index.omitted > 0,
      omittedLines: index.omitted,
      shownLines: index.shown,
    };
  }

  // auto / compact：小页面原样输出
  if (totalBytes <= softBytes) return { ...base, text: value };
  const items = analyseLines(lines);
  let built = null;
  for (const threshold of [2, 1, 0]) {
    built = buildCompact(items, threshold);
    if (utf8Bytes(built.text) <= hardBytes) break;
  }
  let out = built.text;
  let truncated = false;
  if (utf8Bytes(out) > hardBytes) {
    out = cutUtf8(out, hardBytes);
    truncated = true;
  }
  const shownBytes = utf8Bytes(out);
  return {
    ...base,
    mode: 'compact',
    compacted: true,
    text: out,
    shownBytes,
    foldedLines: built.folded,
    foldedRuns: built.runs,
    truncated: truncated || built.folded > 0,
  };
}

/** 人类输出头（仅在发生折叠/索引时返回非空；小页面保持原输出）。 */
export function presentationNotice(presentation, options = {}) {
  if (!presentation || presentation.mode === 'full') return '';
  const total = formatBytesShort(presentation.totalBytes);
  const shown = formatBytesShort(presentation.shownBytes);
  if (presentation.mode === 'compact') {
    return '观察预览：' + presentation.totalLines + ' 行 / ' + total +
      '（显示 ' + shown + '；已折叠 ' + (presentation.foldedLines || 0) + ' 行）' +
      ' —— --full 展开，--find/--start-line 定位，--save-full 落盘，--json 取全文';
  }
  return '观察展开预览（行索引）：显示 ' + (presentation.shownLines || 0) + ' 行 / 共 ' + presentation.totalLines + ' 行' +
    '（' + shown + ' / ' + total + '）—— --start-line N --line-count K 读区间，--json 取全文，--save-full 落盘';
}

/** 供 CLI JSON（--compact）携带的精简元数据。 */
export function presentationMeta(presentation) {
  if (!presentation) return null;
  return {
    mode: presentation.mode,
    compacted: presentation.compacted === true,
    indexed: presentation.indexed === true,
    foldedLines: presentation.foldedLines || 0,
    totalLines: presentation.totalLines,
    totalBytes: presentation.totalBytes,
    shownBytes: presentation.shownBytes,
    truncated: presentation.truncated === true,
  };
}
