// 程序化输入归因：脚本 click() 默认激活 + 裸 InputEvent 不得被记成人工接管。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SOURCE = fs.readFileSync(path.join(ROOT, 'extension', 'content', 'cooperation.js'), 'utf8');

const sliceBetween = (start, end) => {
  const from = SOURCE.indexOf(start);
  assert.ok(from >= 0, '找不到起点：' + start);
  const to = SOURCE.indexOf(end, from);
  assert.ok(to > from, '找不到终点：' + end);
  return SOURCE.slice(from, to);
};

test('程序化 click：isTrusted=false 在捕获阶段记下目标与时间', () => {
  assert.match(SOURCE, /let programmaticClick = null;/, '缺少 programmaticClick 状态');
  assert.match(
    SOURCE,
    /if \(event\.isTrusted === false\) programmaticClick = \{ at: Date\.now\(\), target: event\.target \};/,
    '捕获阶段的程序化 click 没有记录',
  );
  assert.match(SOURCE, /PROGRAMMATIC_ACTIVATION_MS = 50/, '缺少 50ms 激活窗口常量');
});

test('默认激活：同任务 50ms 内命中 click 目标/label/后代即归 Agent', () => {
  const activation = sliceBetween('const isProgrammaticActivation', 'const isBareProgrammaticInput');
  assert.match(activation, /Date\.now\(\) - Number\(programmaticClick\.at \|\| 0\)/, '没有用 click 时间算窗口');
  assert.match(activation, /age <= PROGRAMMATIC_ACTIVATION_MS/, '没有用 50ms 窗口上限');
  assert.match(activation, /clicked === target/, '缺少 click 目标本身判定');
  assert.match(activation, /clicked\.contains\(target\)/, '缺少 click 目标后代判定');
  assert.match(activation, /clicked\.control/, '缺少 label 默认激活的 control 判定');
  assert.match(activation, /closest\('label'\)/, '缺少 label 归属判定');
  assert.match(activation, /lastEditIntentAt > Number\(programmaticClick\.at \|\| 0\)/, '没有用真实编辑意图否定程序化激活');
});

test('裸 InputEvent：inputType 为空且 500ms 内无编辑意图才算程序化输入', () => {
  assert.match(SOURCE, /EDIT_INTENT_WINDOW_MS = 500/, '缺少 500ms 编辑意图窗口');
  const bare = sliceBetween('const isBareProgrammaticInput', 'const humanEvent');
  assert.match(bare, /instanceof InputEvent/, '没有限定 InputEvent 类型');
  assert.match(bare, /String\(event\.inputType \|\| ''\) !== ''/, '没有排除带 inputType 的真实编辑');
  assert.match(bare, /Date\.now\(\) - lastEditIntentAt <= EDIT_INTENT_WINDOW_MS/, '没有用编辑意图窗口判定');
});

test('真实编辑意图：beforeinput/composition/drop 监听记录 trusted 意图', () => {
  assert.match(SOURCE, /const noteEditIntent = \(event\) => \{\s*if \(!event \|\| event\.isTrusted !== true\) return;\s*lastEditIntentAt = Date\.now\(\);/, 'noteEditIntent 没有只收 trusted 事件');
  assert.match(SOURCE, /'beforeinput', 'keydown', 'pointerdown', 'wheel', 'drop', 'compositionstart', 'compositionupdate'/, '缺少 beforeinput/composition/drop 意图监听');
  assert.match(SOURCE, /window\.addEventListener\(type, noteEditIntent, true\)/, '意图监听没有挂到捕获阶段');
});

test('归因接线：input/change 开头按程序化归因，只记字段事实不 bump human', () => {
  assert.match(
    SOURCE,
    /if \(\(kind === 'input' \|\| kind === 'change'\) && isProgrammaticActivation\(event\)\) \{\s*noteAgentInput\(kind, 'programmatic-click', event\.target\);\s*return;/,
    'input/change 开头没有程序化激活分支',
  );
  assert.match(
    SOURCE,
    /if \(kind === 'input' && isBareProgrammaticInput\(event\)\) \{\s*noteAgentInput\(kind, 'bare-input', event\.target\);\s*return;/,
    '裸 InputEvent 分支位置/内容不对',
  );
  const noteAgent = sliceBetween('const noteAgentInput', 'const isProgrammaticActivation');
  assert.match(noteAgent, /owner: 'agent'/, '程序化输入没有标 Agent 归因');
  assert.match(noteAgent, /frameState\.agentAttributed = \(frameState\.agentAttributed \|\| 0\) \+ 1;/, '没有累计 Agent 归因');
  assert.match(noteAgent, /inputClock \+= 1;/, '没有推进输入时钟');
  assert.doesNotMatch(noteAgent, /noteHuman|frameState\.human\b/, '程序化输入分支不得调用 noteHuman / bump human');
  assert.match(SOURCE, /agentAttributedByProgrammaticClick: frameState\.agentAttributedByProgrammaticClick \|\| 0/, '程序化 click 计数没有透出');
  assert.match(SOURCE, /agentAttributedByBareInput: frameState\.agentAttributedByBareInput \|\| 0/, '裸 InputEvent 计数没有透出');
});

test('负控制：真实 pointerdown/keydown/input/change 人工分支仍在', () => {
  assert.match(SOURCE, /window\.addEventListener\('pointerdown', humanEvent\('pointer'\), true\);/, 'pointerdown 人工分支被移除');
  assert.match(SOURCE, /window\.addEventListener\('keydown', humanEvent\('key'\), true\);/, 'keydown 人工分支被移除');
  assert.match(SOURCE, /window\.addEventListener\('input', humanEvent\('input'\), true\);/, 'input 人工分支被移除');
  assert.match(SOURCE, /window\.addEventListener\('change', humanEvent\('change'\), true\);/, 'change 人工分支被移除');
  // 没有程序化 click 且没有裸 InputEvent 特征时，仍按 deny-by-default 记人工。
  assert.match(SOURCE, /noteHuman\(kind, event\.target\);/, '人工兜底分支被移除');
  assert.match(SOURCE, /if \(event\.isTrusted !== true\) return;/, 'isTrusted 闸门被移除');
  assert.match(SOURCE, /owner: 'human', reason: 'input'/, '人工归因标记被移除');
});
