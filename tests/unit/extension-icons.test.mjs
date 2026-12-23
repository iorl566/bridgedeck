// tests/unit/extension-icons.test.mjs —— F24（对齐 BSK 0.7.1 Fixed #24 / #913）：
// 扩展 manifest 提供 64px/96px 图标，资源文件存在且为对应尺寸的 PNG。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const EXT = path.join(ROOT, 'extension');
const manifest = JSON.parse(fs.readFileSync(path.join(EXT, 'manifest.json'), 'utf8'));
const SIZES = [16, 32, 48, 64, 96, 128];
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

function pngInfo(file) {
  const buffer = fs.readFileSync(file);
  assert.ok(buffer.subarray(0, 8).equals(PNG_SIGNATURE), '不是 PNG：' + file);
  return { width: buffer.readUInt32BE(16), height: buffer.readUInt32BE(20) };
}

test('manifest 的 icons 与 action.default_icon 含 64/96 且资源尺寸正确', () => {
  for (const [label, map] of [['icons', manifest.icons], ['action.default_icon', manifest.action && manifest.action.default_icon]]) {
    assert.ok(map && typeof map === 'object', '缺少 ' + label);
    for (const size of SIZES) {
      assert.equal(map[String(size)], 'icons/icon' + size + '.png', label + ' 缺少 ' + size + 'px 图标');
      const file = path.join(EXT, map[String(size)]);
      assert.ok(fs.existsSync(file), '图标文件不存在：' + file);
      const info = pngInfo(file);
      assert.equal(info.width, size, file + ' 宽度不符');
      assert.equal(info.height, size, file + ' 高度不符');
    }
    // 不允许出现 manifest 引用了却缺失的资源。
    for (const [size, rel] of Object.entries(map)) {
      assert.ok(fs.existsSync(path.join(EXT, rel)), label + ' 引用了不存在的资源：' + size + ' -> ' + rel);
    }
  }
});

test('品牌图标生成器覆盖 64/96 尺寸（现有图标由它生成，可重现）', () => {
  const script = 'make-brand-icons.mjs';
  const source = fs.readFileSync(path.join(ROOT, 'tools', script), 'utf8');
  const match = /const SIZES = \[([^\]]+)\]/.exec(source);
  assert.ok(match, script + ' 缺少 SIZES 定义');
  const sizes = match[1].split(',').map((item) => Number(item.trim()));
  for (const size of [16, 32, 48, 64, 96, 128]) {
    assert.ok(sizes.includes(size), script + ' 的 SIZES 缺少 ' + size);
  }
});
