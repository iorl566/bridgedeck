// cli/lib/output-budget.mjs —— 0.7.1 对齐（C3/C6）：人类可读输出的体积保护（默认上限 / --full / --out）。
// 原则：
//   - 人类可读输出默认有字节上限；`--full` 取消上限（仍受 --max-bytes 等显式参数约束）；
//   - `--json` 是机器契约，默认保留完整结果（除非显式 --max-bytes/--compact）；
//   - `--out <file>` 写完整内容，stdout 只打印保存路径/摘要（由各命令接线）。
export const OUTPUT_LIMITS = Object.freeze({
  readHumanBytes: 8192,       // read 人类输出 8KiB
  extractHumanBytes: 12288,   // extract 人类摘要 12KiB
  getHtmlHumanBytes: 16384,   // get-html 人类输出 16KiB
  evaluateHumanBytes: 24576,  // evaluate 人类输出 24KiB
  consoleDefaultLimit: 25,    // console / network 默认条数
  requestsDefaultLimit: 25,   // debug requests 默认条数
  consoleHumanBytes: 16384,   // console 人类输出 16KiB
  requestsHumanBytes: 16384,  // debug requests 人类输出 16KiB
  observeCompactSoftBytes: 4096, // observe 人类预览软上限
  observeCompactHardBytes: 6144, // observe 人类预览硬上限
  observeExpandedHardBytes: 12288, // observe --full 人类展开上限
  observeExpandedIndexFrom: 8192,  // 超过该大小改出“行索引”
});

export function utf8Bytes(text) {
  return Buffer.byteLength(String(text == null ? '' : text), 'utf8');
}

/** 按 UTF-8 字节数截断（不切坏多字节字符）。 */
export function cutUtf8(text, maxBytes) {
  const value = String(text == null ? '' : text);
  const limit = Math.max(0, Math.floor(Number(maxBytes) || 0));
  if (limit <= 0 || utf8Bytes(value) <= limit) return value;
  let bytes = 0;
  let out = '';
  for (const ch of value) {
    const size = utf8Bytes(ch);
    if (bytes + size > limit) break;
    out += ch;
    bytes += size;
  }
  return out;
}

export function formatBytesShort(bytes) {
  const n = Math.max(0, Number(bytes) || 0);
  if (n < 1024) return n + ' B';
  if (n < 1024 * 1024) return (n / 1024).toFixed(1) + ' KiB';
  return (n / (1024 * 1024)).toFixed(2) + ' MiB';
}

/**
 * 给人类可读文本套字节上限。
 * @param {string} text
 * @param {number} maxBytes <=0 表示不封顶
 * @param {{ hint?: string, label?: string }} [options]
 * @returns {{ text: string, body: string, truncated: boolean, totalBytes: number, shownBytes: number, omittedBytes: number }}
 */
export function capHumanText(text, maxBytes, options = {}) {
  const value = String(text == null ? '' : text);
  const totalBytes = utf8Bytes(value);
  const limit = Math.floor(Number(maxBytes) || 0);
  if (limit <= 0 || totalBytes <= limit) {
    return { text: value, body: value, truncated: false, totalBytes, shownBytes: totalBytes, omittedBytes: 0 };
  }
  const body = cutUtf8(value, limit);
  const shownBytes = utf8Bytes(body);
  const hint = options.hint ? String(options.hint) : '完整内容用 --full、--out <file> 或 --json 获取';
  const label = options.label ? String(options.label) : '输出';
  const notice = `\n…（${label}已截断：显示 ${formatBytesShort(shownBytes)} / 共 ${formatBytesShort(totalBytes)}；${hint}）`;
  return { text: body + notice, body, truncated: true, totalBytes, shownBytes, omittedBytes: totalBytes - shownBytes };
}

/** 人类输出上限：`--full` 时返回 0（不封顶）。 */
export function humanBudget(flags, limit, { full } = {}) {
  const isFull = full !== undefined ? full === true : (flags && flags.full === true);
  return isFull ? 0 : limit;
}
