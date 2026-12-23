// cli/lib/observe-filter.mjs —— `observe --find/--start-line` 的纯函数：
// 0.7.1 对齐（#1/#2）：大页面上按字面量检索观察文本，命中行带祖先链与上下文，
// 默认 4 行上下文、结果封顶 8KiB（--full 取消上限）；--start-line/--line-count 读行区间。
// 与 0.7.1 基线 不同：我们的 observe 默认返回全文、没有 presentation 截断，因此这里是 CLI 侧检索/切片；
// 命中行号始终是完整观察文本的行号（1 起），方便配合 `view <file> --start-line`。

export const OBSERVE_FIND_DEFAULT_CONTEXT = 4;
export const OBSERVE_FIND_MAX_CONTEXT = 20;
export const OBSERVE_FIND_DEFAULT_MAX_BYTES = 8192;
export const OBSERVE_START_LINE_DEFAULT_COUNT = 40;

/** `--find` 可重复：flags.find 可能是 string 或 string[]；去空、去重、保持顺序。 */
export function collectFindNeedles(value) {
  const list = Array.isArray(value) ? value : (value === undefined || value === null ? [] : [value]);
  const out = [];
  const seen = new Set();
  for (const item of list) {
    const text = String(item == null ? '' : item).trim();
    if (!text) continue;
    const key = text.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(text);
  }
  return out;
}

export function splitObservationLines(text) {
  return String(text == null ? '' : text).replace(/\r\n?/g, '\n').split('\n');
}

function indentOf(line) {
  const match = /^ */.exec(line);
  return match ? match[0].length : 0;
}

/** 命中行 → 带上下文与祖先链的行号集合（0 起）。 */
function expandMatchWindow(lines, index, contextLines) {
  const out = new Set();
  const from = Math.max(0, index - contextLines);
  const to = Math.min(lines.length - 1, index + contextLines);
  for (let i = from; i <= to; i += 1) out.add(i);
  // 祖先链：VOM 树用缩进表达层级；沿命中行往上找缩进更小的行，直到根。
  let boundary = indentOf(lines[index]);
  if (boundary > 0) {
    let guard = 0;
    for (let j = index - 1; j >= 0 && guard < 200; j -= 1) {
      guard += 1;
      const indent = indentOf(lines[j]);
      if (indent < boundary) {
        out.add(j);
        boundary = indent;
        if (boundary === 0) break;
      }
    }
  }
  return out;
}

/**
 * @param {string} text 完整观察文本
 * @param {object} options
 * @param {string[]} [options.find] 字面量检索词（大小写不敏感）
 * @param {number} [options.contextLines=4] 命中行前后上下文行数（0..20）
 * @param {number} [options.startLine] 起始行号（1 起）
 * @param {number} [options.lineCount=40] 从 startLine 起最多输出多少行
 * @param {number} [options.maxBytes=8192] 输出字节上限（<=0 表示不封顶）
 * @returns {{text:string, bytes:number, totalLines:number, truncated:boolean, omittedMatches:number,
 *   matchedLines:number[], search:object|null, lineRange:object|null, lines:Array<{line:number,text:string,match:boolean,kind:string}>}}
 */
export function filterObservation(text, options = {}) {
  const lines = splitObservationLines(text);
  const totalLines = lines.length;
  const needles = collectFindNeedles(options.find);
  const hasFind = needles.length > 0;
  const startLine = Number.isInteger(options.startLine) && options.startLine >= 1 ? options.startLine : null;
  const contextLines = Number.isFinite(Number(options.contextLines))
    ? Math.min(OBSERVE_FIND_MAX_CONTEXT, Math.max(0, Math.round(Number(options.contextLines))))
    : OBSERVE_FIND_DEFAULT_CONTEXT;
  const lineCount = Number.isInteger(options.lineCount) && options.lineCount >= 1
    ? options.lineCount
    : OBSERVE_START_LINE_DEFAULT_COUNT;
  const maxBytes = options.maxBytes === undefined ? OBSERVE_FIND_DEFAULT_MAX_BYTES : Number(options.maxBytes);
  const rangeFrom = startLine !== null ? startLine - 1 : 0;
  const rangeTo = startLine !== null ? Math.min(totalLines - 1, rangeFrom + lineCount - 1) : totalLines - 1;
  const inRange = (index) => index >= rangeFrom && index <= rangeTo;

  let matched = [];
  let selected = [];
  if (hasFind) {
    const lowerNeedles = needles.map((needle) => needle.toLowerCase());
    for (let i = 0; i < lines.length; i += 1) {
      const lineLower = lines[i].toLowerCase();
      if (lowerNeedles.some((needle) => lineLower.includes(needle))) matched.push(i);
    }
    const set = new Set();
    for (const index of matched) {
      for (const item of expandMatchWindow(lines, index, contextLines)) {
        if (inRange(item)) set.add(item);
      }
    }
    selected = [...set].sort((a, b) => a - b);
  } else if (startLine !== null) {
    for (let i = rangeFrom; i <= rangeTo; i += 1) selected.push(i);
  }

  const matchedSet = new Set(matched);
  const selectedSet = new Set(selected);
  let bytes = 0;
  const outLines = [];
  const outMeta = [];
  for (let k = 0; k < selected.length; k += 1) {
    const index = selected[k];
    const line = lines[index];
    const isMatch = matchedSet.has(index);
    const kind = isMatch ? 'match' : (selectedSet.has(index) && matched.length && !isMatch ? 'context' : 'line');
    const size = Buffer.byteLength(line, 'utf8') + (outLines.length ? 1 : 0);
    if (maxBytes > 0 && bytes + size > maxBytes) {
      // 至少输出一行（即使单行超限），其余截断。
      if (outLines.length === 0) {
        const truncatedLine = Buffer.from(line, 'utf8').subarray(0, maxBytes).toString('utf8');
        outLines.push(truncatedLine);
        outMeta.push({ line: index + 1, text: truncatedLine, match: isMatch, kind });
        bytes += Buffer.byteLength(truncatedLine, 'utf8');
      }
      break;
    }
    outLines.push(line);
    outMeta.push({ line: index + 1, text: line, match: isMatch, kind });
    bytes += size;
  }
  const shownMatchCount = outMeta.filter((item) => item.match).length;
  const omittedMatches = Math.max(0, matched.length - shownMatchCount);
  const truncated = selected.length > outMeta.length || omittedMatches > 0;
  const search = hasFind ? {
    find: needles,
    contextLines,
    totalMatches: matched.length,
    shownMatches: shownMatchCount,
    omittedMatches,
    capBytes: maxBytes > 0 ? maxBytes : null,
    matches: matched.slice(0, 200).map((index) => ({ line: index + 1, text: lines[index] })),
  } : null;
  const lineRange = startLine !== null ? {
    startLine: rangeFrom + 1,
    endLine: Math.max(rangeFrom + 1, Math.min(totalLines, rangeTo + 1)),
    lineCount: selected.length,
    totalLines,
  } : null;
  return {
    text: outLines.join('\n'),
    bytes,
    totalLines,
    truncated,
    omittedMatches,
    matchedLines: matched.map((index) => index + 1),
    search,
    lineRange,
    lines: outMeta,
  };
}
