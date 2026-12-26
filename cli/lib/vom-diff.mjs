// cli/lib/vom-diff.mjs —— target 策略下同文档观察的增量 VOM diff（对齐 外部 0.7.x）。
// 基线（完整 VOM）存 <BB_HOME>/vom-baseline.json，按会话保留最近一份完整观察；
// 仅当同一 URL/title 且策略为 target 时输出 `@vom-diff 1` 紧凑差异，其余情况输出完整观察。
import fs from 'node:fs';
import path from 'node:path';

const BASELINE_FILE = 'vom-baseline.json';
const DEFAULT_CONTEXT_LINES = 3;
const MAX_REMOVED_RUN = 12;

function baselinePath(homeDir) {
  return path.join(homeDir, BASELINE_FILE);
}

function readBaselines(homeDir) {
  try {
    const parsed = JSON.parse(fs.readFileSync(baselinePath(homeDir), 'utf8'));
    return parsed && typeof parsed === 'object' && parsed.sessions && typeof parsed.sessions === 'object'
      ? parsed
      : { version: 1, sessions: {} };
  } catch {
    return { version: 1, sessions: {} };
  }
}

function writeBaselines(homeDir, data) {
  try {
    fs.mkdirSync(homeDir, { recursive: true });
    const target = baselinePath(homeDir);
    const temp = target + '.' + process.pid + '.tmp';
    fs.writeFileSync(temp, JSON.stringify(data, null, 2) + '\n', 'utf8');
    fs.renameSync(temp, target);
  } catch {
    // 基线写失败不影响主流程（退化为每次完整观察）
  }
}

function lineDiff(a, b) {
  let prefix = 0;
  while (prefix < a.length && prefix < b.length && a[prefix] === b[prefix]) prefix += 1;
  let suffix = 0;
  while (suffix < a.length - prefix && suffix < b.length - prefix
    && a[a.length - 1 - suffix] === b[b.length - 1 - suffix]) suffix += 1;
  const midA = a.slice(prefix, a.length - suffix);
  const midB = b.slice(prefix, b.length - suffix);
  const ops = [];
  for (let i = 0; i < prefix; i += 1) ops.push({ type: 'eq', line: a[i] });
  const n = midA.length;
  const m = midB.length;
  if (n * m > 4_000_000) {
    // 超大中间段：退化为整段替换，避免 CLI 卡顿。
    for (const line of midA) ops.push({ type: 'del', line });
    for (const line of midB) ops.push({ type: 'add', line });
  } else if (n === 0) {
    for (const line of midB) ops.push({ type: 'add', line });
  } else if (m === 0) {
    for (const line of midA) ops.push({ type: 'del', line });
  } else {
    const dp = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i -= 1) {
      for (let j = m - 1; j >= 0; j -= 1) {
        dp[i][j] = midA[i] === midB[j] ? dp[i + 1][j + 1] + 1 : Math.max(dp[i + 1][j], dp[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n && j < m) {
      if (midA[i] === midB[j]) {
        ops.push({ type: 'eq', line: midA[i] });
        i += 1;
        j += 1;
      } else if (dp[i + 1][j] >= dp[i][j + 1]) {
        ops.push({ type: 'del', line: midA[i] });
        i += 1;
      } else {
        ops.push({ type: 'add', line: midB[j] });
        j += 1;
      }
    }
    while (i < n) { ops.push({ type: 'del', line: midA[i] }); i += 1; }
    while (j < m) { ops.push({ type: 'add', line: midB[j] }); j += 1; }
  }
  for (let i = a.length - suffix; i < a.length; i += 1) ops.push({ type: 'eq', line: a[i] });
  return ops;
}

function mergeRanges(ops, contextLines) {
  const ranges = [];
  for (let index = 0; index < ops.length; index += 1) {
    if (ops[index].type === 'eq') continue;
    const start = Math.max(0, index - contextLines);
    const end = Math.min(ops.length - 1, index + contextLines);
    const last = ranges[ranges.length - 1];
    if (last && start <= last.end + 1) last.end = Math.max(last.end, end);
    else ranges.push({ start, end });
  }
  return ranges;
}

function renderDiff(ops, ranges, contextLines, stats) {
  const lines = [
    '@vom-diff 1',
    'strategy=incremental_diff',
    `baseline=${stats.baselineId || '-'}`,
    `current=${stats.currentId || '-'}`,
    `@vom-diff-stats added=${stats.added} removed=${stats.removed} context=${contextLines} full_lines=${stats.fullLines}`,
  ];
  let cursor = 0;
  for (const range of ranges) {
    if (range.start > cursor) {
      lines.push(`… 省略 ${range.start - cursor} 行未变化（第 ${cursor + 1}–${range.start} 行）`);
    }
    let index = Math.max(range.start, cursor);
    while (index <= range.end) {
      const op = ops[index];
      if (op.type === 'eq') {
        lines.push(' ' + op.line);
        index += 1;
        continue;
      }
      if (op.type === 'add') {
        lines.push('+' + op.line);
        index += 1;
        continue;
      }
      // 删除段：过长时折叠中间，保留头尾。
      let end = index;
      while (end + 1 <= range.end && ops[end + 1].type === 'del') end += 1;
      const runLength = end - index + 1;
      if (runLength > MAX_REMOVED_RUN) {
        for (let k = index; k < index + 3; k += 1) lines.push('-' + ops[k].line);
        lines.push(`- …（省略 ${runLength - 4} 行删除）`);
        lines.push('-' + ops[end].line);
      } else {
        for (let k = index; k <= end; k += 1) lines.push('-' + ops[k].line);
      }
      index = end + 1;
    }
    cursor = range.end + 1;
  }
  if (cursor < ops.length) {
    lines.push(`… 省略 ${ops.length - cursor} 行未变化（第 ${cursor + 1}–${ops.length} 行）`);
  }
  return lines.join('\n');
}

/** 纯函数：计算两份 VOM 的紧凑差异文本与统计。 */
export function computeVomDiff(previousText, nextText, { baselineId = '', currentId = '', contextLines = DEFAULT_CONTEXT_LINES } = {}) {
  const a = String(previousText == null ? '' : previousText).split(/\r?\n/);
  const b = String(nextText == null ? '' : nextText).split(/\r?\n/);
  if (a[a.length - 1] === '' && b[b.length - 1] === '') { a.pop(); b.pop(); }
  if (a.length === 1 && a[0] === '') a.length = 0;
  if (b.length === 1 && b[0] === '') b.length = 0;
  const ops = lineDiff(a, b);
  const added = ops.filter((op) => op.type === 'add').length;
  const removed = ops.filter((op) => op.type === 'del').length;
  const ranges = mergeRanges(ops, contextLines);
  const text = renderDiff(ops, ranges, contextLines, { added, removed, baselineId, currentId, fullLines: b.length });
  return {
    text,
    stats: {
      strategy: 'incremental_diff',
      baselineObservationId: baselineId || null,
      currentObservationId: currentId || null,
      added,
      removed,
      contextLines,
      unchangedLines: b.length - added,
      fullLines: b.length,
      fullBytes: Buffer.byteLength(String(nextText == null ? '' : nextText), 'utf8'),
      diffBytes: Buffer.byteLength(text, 'utf8'),
    },
  };
}

/**
 * 在 CLI 结果上应用增量 diff（sync/step/plan 共用）。
 * 条件：target 策略、完整 observation 文本、同 URL/title 基线、非 --full/find/start-line/line-count。
 * 不满足时输出完整 observation，并按需刷新基线。
 */
export function applyIncrementalVomDiff({ homeDir, sessionId, result, flags = {}, assumeSameDoc = false }) {
  const obs = result && result.observation;
  if (!homeDir || !obs || typeof obs.text !== 'string' || !obs.text.trim()) return { applied: false };
  const fullText = obs.text;
  const session = String(sessionId || result.sessionId || result.session_id || flags.session || 'default');
  const url = String(result.url || obs.url || result.pageUrl || result.state?.url || '');
  const title = String(result.title || obs.title || result.state?.title || '');
  const currentId = String(result.observation_id || obs.observation_id || obs.id || '');
  const policy = String(result.control_policy || result.policy || flags.policy || 'target');
  const blockedFlags = flags.full === true
    || flags.find !== undefined
    || flags['start-line'] !== undefined
    || flags['line-count'] !== undefined
    || flags['context-lines'] !== undefined;
  const baselines = readBaselines(homeDir);
  const previous = baselines.sessions[session] || null;
  const sameDoc = Boolean(previous && (url
    ? previous.url === url && (!title || previous.title === title)
    : assumeSameDoc));
  let applied = false;
  let diff = null;
  if (!blockedFlags && policy !== 'strict' && sameDoc) {
    diff = computeVomDiff(previous.text, fullText, {
      baselineId: previous.observationId || '',
      currentId,
      contextLines: DEFAULT_CONTEXT_LINES,
    });
    obs.text = diff.text;
    obs.strategy = 'incremental_diff';
    obs.baseline_observation_id = previous.observationId || null;
    obs.current_observation_id = currentId || null;
    obs.vom_diff = diff.stats;
    result.vom_diff = diff.stats;
    applied = true;
    // 基线始终保存完整 VOM（下次 diff 基于完整观察）；step/plan 无 URL 时沿用基线文档信息。
    baselines.sessions[session] = {
      url: url || previous.url,
      title: title || previous.title,
      text: fullText,
      observationId: currentId || null,
      updatedAt: new Date().toISOString(),
    };
  } else if (fullText) {
    // 首次/换文档/非 target/显式完整输出：刷新基线（URL 未知时只清空旧基线以避免跨文档误 diff）。
    if (url) {
      baselines.sessions[session] = {
        url, title, text: fullText, observationId: currentId || null, updatedAt: new Date().toISOString(),
      };
    } else if (assumeSameDoc && previous) {
      baselines.sessions[session] = {
        url: previous.url, title: previous.title, text: fullText, observationId: currentId || null, updatedAt: new Date().toISOString(),
      };
    } else {
      delete baselines.sessions[session];
    }
  }
  // 会话数上限，避免文件无限增长。
  const keys = Object.keys(baselines.sessions);
  if (keys.length > 32) {
    keys.sort((x, y) => String(baselines.sessions[x].updatedAt || '').localeCompare(String(baselines.sessions[y].updatedAt || '')));
    for (const key of keys.slice(0, keys.length - 32)) delete baselines.sessions[key];
  }
  writeBaselines(homeDir, baselines);
  return { applied, diff: diff && diff.stats };
}

/** 给 step/plan 回执补充短别名（外部 0.7.x：obs/ctx）。 */
export function addShortAliases(result) {
  if (!result || typeof result !== 'object') return result;
  if (result.observation_id && result.obs === undefined) result.obs = result.observation_id;
  if (result.context_id && result.ctx === undefined) result.ctx = result.context_id;
  return result;
}
