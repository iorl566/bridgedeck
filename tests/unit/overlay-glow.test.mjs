import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

test('控制呼吸框保留高对比外环 + 高亮呼吸层，且呼吸是有限次数（与 0.6 基线一致）', () => {
  const source = fs.readFileSync('extension/src/overlay-ui.js', 'utf8');
  assert.doesNotMatch(source, /\.glow\{[^}]*inset 0 0 0 [0-9]+px/, '不应有包裹线');
  assert.match(source, /\.glow\{[^}]*inset 0 0 28px 8px rgba\(122,167,255,\.55\)/, '缺少柔和外发光');
  assert.match(source, /\.glow::after\{[^}]*inset 0 0 80px 20px rgba\(122,167,255,\.55\)/, '缺少高亮呼吸层');
  // 只呼吸 2 次：无限动画会让全屏阴影层持续合成，0.6 基线的 ControlGlow 明确只脉冲有限次。
  assert.match(source, /animation:bbp 3s ease-in-out 2/, '呼吸动画应为有限次数（2 次），不是无限循环');
  assert.doesNotMatch(source, /animation:bbp 3s ease-in-out infinite/, '不应恢复无限循环');
  assert.match(source, /prefers-reduced-motion/, '缺少 reduced-motion 关闭');
});
