// tests/unit/observe-presentation.test.mjs —— 0.7.1 C1/C2/C3：observe/open 人类输出策略。
import test from 'node:test';
import assert from 'node:assert/strict';
import { presentObservation, presentationMeta, presentationNotice } from '../../cli/lib/observe-presentation.mjs';
import { capHumanText, humanBudget, cutUtf8, utf8Bytes, OUTPUT_LIMITS } from '../../cli/lib/output-budget.mjs';

const SMALL = '- document "Small"\n  - main\n    - heading "Hello"\n    - button "Go" [@e1]';
const bigParagraph = '这是一段用于撑大体积的正文文本，'.repeat(120);

function largeVom({ refs = 6 } = {}) {
  const nav = Array.from({ length: 24 }, (_, i) => `    - link "导航项 ${i} ${'x'.repeat(40)}" [@n${i}]`).join('\n');
  const footer = Array.from({ length: 16 }, (_, i) => `    - paragraph: 页脚说明 ${i} ${'y'.repeat(40)}`).join('\n');
  const main = Array.from({ length: refs }, (_, i) => `    - paragraph: 主内容段落 ${i} ${'z'.repeat(60)}\n    - button "主按钮 ${i}" [@e${i + 1}]`).join('\n');
  return [
    '- document "Big App"',
    '  - navigation "主导航"',
    nav,
    '  - main "主体"',
    `    - paragraph: ${bigParagraph}`,
    main,
    '  - contentinfo "页脚"',
    footer,
  ].join('\n');
}

test('小页面：auto/compact 都原样返回，不加提示', () => {
  for (const mode of ['auto', 'compact', 'full']) {
    const p = presentObservation(SMALL, { mode });
    assert.equal(p.text, SMALL);
    assert.equal(p.mode, 'full');
    assert.equal(presentationNotice(p), '');
    assert.equal(presentationMeta(p).compacted, false);
  }
});

test('大页面 auto：折叠 chrome 与主内容外文本，保留 main/可交互 ref，硬上限 6KiB', () => {
  const text = largeVom();
  assert.ok(utf8Bytes(text) > 6144);
  const p = presentObservation(text, { mode: 'auto' });
  assert.equal(p.mode, 'compact');
  assert.equal(p.compacted, true);
  assert.ok(Buffer.byteLength(p.text, 'utf8') <= 6144, '紧凑预览不应超过 6KiB：' + Buffer.byteLength(p.text, 'utf8'));
  assert.match(p.text, /- document "Big App"/);
  assert.match(p.text, /- main "主体"/);
  assert.match(p.text, /\[@e1\]/, '应保留 main 内可交互 ref');
  assert.match(p.text, /- button "主按钮 5" \[@e6\]/);
  assert.match(p.text, /…（已折叠 \d+ 行）/, '应给出折叠标记');
  assert.ok(!p.text.includes('导航项 0'), '导航 chrome 应被折叠');
  assert.ok(!p.text.includes('页脚说明 0'), '页脚 chrome 应被折叠');
  assert.ok(p.foldedLines > 0);
  const notice = presentationNotice(p);
  assert.match(notice, /观察预览/);
  assert.match(notice, /--full/);
  assert.match(notice, /--find/);
  const meta = presentationMeta(p);
  assert.deepEqual(meta, { mode: 'compact', compacted: true, indexed: false, foldedLines: p.foldedLines, totalLines: p.totalLines, totalBytes: p.totalBytes, shownBytes: p.shownBytes, truncated: true });
});

test('大页面 --full：页面 > 8KiB 时改出“行索引”，带 L 行号、保留 ref/标题/对话，上限 12KiB', () => {
  const text = largeVom();
  const p = presentObservation(text, { mode: 'full' });
  assert.equal(p.mode, 'expanded');
  assert.equal(p.indexed, true);
  assert.match(p.text, /^L1: - document "Big App"/m);
  assert.match(p.text, /L\d+: .*\[@e1\]/);
  assert.match(p.text, /行索引省略 \d+ 行/);
  assert.ok(Buffer.byteLength(p.text, 'utf8') <= 12288);
  assert.match(presentationNotice(p), /观察展开预览（行索引）/);
});

test('大页面但 ≤ 8KiB：--full 原样全文', () => {
  const medium = `- document "Mid"\n  - main\n${Array.from({ length: 60 }, (_, i) => `    - paragraph: 中等长度文本 ${i} ${'q'.repeat(80)}`).join('\n')}\n    - button "Go" [@e1]`;
  assert.ok(utf8Bytes(medium) > 4096 && utf8Bytes(medium) <= 8192, '夹具应落在 4–8KiB：' + utf8Bytes(medium));
  const p = presentObservation(medium, { mode: 'full' });
  assert.equal(p.mode, 'full');
  assert.equal(p.text, medium);
});

test('dialog/alert 即使在 chrome 外也优先保留', () => {
  const text = [
    '- document "App"',
    '  - dialog "确认"',
    `    - paragraph: ${'弹窗正文 '.repeat(400)}`,
    '    - button "确定" [@e1]',
    `  - main\n    - paragraph: ${bigParagraph}`,
  ].join('\n');
  const p = presentObservation(text, { mode: 'compact' });
  assert.match(p.text, /- dialog "确认"/);
  assert.match(p.text, /- button "确定" \[@e1\]/);
});

test('极端大页面：紧凑结果不超过硬上限（截断时标记 truncated）', () => {
  const text = ['- document "Huge"', '  - main', ...Array.from({ length: 400 }, (_, i) => `    - button "按钮 ${i} ${'w'.repeat(50)}" [@e${i + 1}]`)].join('\n');
  const p = presentObservation(text, { mode: 'compact' });
  assert.ok(utf8Bytes(p.text) <= 6144);
  assert.equal(p.truncated, true);
});

test('空文本：返回空与 full 元数据', () => {
  const p = presentObservation('');
  assert.equal(p.text, '');
  assert.equal(p.mode, 'full');
  assert.equal(presentationNotice(p), '');
});

test('output-budget：capHumanText 按 UTF-8 截断并附提示；--full 时 humanBudget=0', () => {
  const text = 'a'.repeat(100) + '汉'.repeat(100);
  const capped = capHumanText(text, 120, { label: '输出', hint: '用 --full' });
  assert.equal(capped.truncated, true);
  assert.ok(utf8Bytes(capped.body) <= 120);
  assert.equal(cutUtf8(text, 120), capped.body);
  assert.match(capped.text, /已截断：显示 .* \/ 共 .*；用 --full/);
  assert.equal(capHumanText('short', 120).truncated, false);
  assert.equal(humanBudget({ full: true }, 100), 0);
  assert.equal(humanBudget({}, 100), 100);
  assert.equal(humanBudget({ full: true }, 100, { full: false }), 100);
  assert.equal(OUTPUT_LIMITS.readHumanBytes, 8192);
  assert.equal(OUTPUT_LIMITS.evaluateHumanBytes, 24576);
  assert.equal(OUTPUT_LIMITS.consoleDefaultLimit, 25);
});
