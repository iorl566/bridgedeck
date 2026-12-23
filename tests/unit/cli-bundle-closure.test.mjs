// tests/unit/cli-bundle-closure.test.mjs —— 独立 CLI bundle 的运行时依赖闭包必须自包含。
// 背景（2026-12-23 外部实测）：BridgeDeck-cli-bundle-0.4.5.zip 单独解压后 `bridge --help` 直接
// ERR_MODULE_NOT_FOUND: extension/src/lib/controller-info.js —— cli/lib/command-specs.mjs 等
// 复用了 extension/src/lib 的纯函数，而打包清单没有带 extension 文件。
// 本测试从构建脚本解析 DIRS/EXTRA_FILES，从四个入口计算运行时闭包，断言闭包完全落在 bundle 内，
// 并且 build-cli-bundle 自带独立解包冒烟（--version/--help）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const BUILD_SOURCE = fs.readFileSync(path.join(ROOT, 'tools', 'build-cli-bundle.mjs'), 'utf8');

function parseList(name) {
  const match = new RegExp('const ' + name + " = \\[([\\s\\S]*?)\\];").exec(BUILD_SOURCE);
  assert.ok(match, '找不到 build-cli-bundle.mjs 的 ' + name);
  return [...match[1].matchAll(/'([^']+)'/g)].map((m) => m[1]);
}

const DIRS = parseList('DIRS');
const EXTRA_FILES = parseList('EXTRA_FILES');

function walkFiles(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkFiles(full, out);
    else out.push(path.relative(ROOT, full).replaceAll('\\', '/'));
  }
  return out;
}

function bundleSet() {
  const set = new Set();
  for (const dir of DIRS) for (const file of walkFiles(path.join(ROOT, dir))) set.add(file);
  for (const file of EXTRA_FILES) set.add(file);
  return set;
}

function relativeImports(file) {
  const source = fs.readFileSync(path.join(ROOT, file), 'utf8');
  const re = /(?:from\s+|import\s*\(\s*|require\s*\(\s*)['"]([^'"]+)['"]/g;
  const out = [];
  let match;
  while ((match = re.exec(source))) {
    const spec = match[1];
    if (!spec.startsWith('.')) continue;
    const target = path.normalize(path.join(path.dirname(file), spec)).replaceAll('\\', '/');
    if (/\.(mjs|js)$/.test(target)) out.push(target);
  }
  return out;
}

const ENTRYPOINTS = ['cli/bridge.mjs', 'cli/main.mjs', 'mcp/server.mjs', 'daemon/server.mjs'];

test('CLI bundle 包含 extension 纯函数依赖（3 个文件）', () => {
  for (const file of [
    'extension/src/lib/controller-info.js',
    'extension/src/lib/debug-coverage.js',
    'extension/src/lib/network-waterfall.js',
  ]) {
    assert.ok(EXTRA_FILES.includes(file), 'EXTRA_FILES 缺少 ' + file);
    assert.ok(fs.existsSync(path.join(ROOT, file)), '仓库缺少 ' + file);
  }
});

test('从入口可达的运行时闭包完全落在 bundle 内（不依赖 extension/ 之外的仓库目录）', () => {
  const stage = bundleSet();
  const seen = new Set();
  const missing = [];
  const queue = [...ENTRYPOINTS];
  while (queue.length) {
    const file = queue.pop();
    if (seen.has(file)) continue;
    seen.add(file);
    if (!fs.existsSync(path.join(ROOT, file))) {
      missing.push(file + '（文件不存在）');
      continue;
    }
    for (const target of relativeImports(file)) {
      if (!fs.existsSync(path.join(ROOT, target))) {
        missing.push(file + ' -> ' + target + '（目标不存在）');
        continue;
      }
      if (!stage.has(target)) {
        missing.push(file + ' -> ' + target + '（不在 bundle 清单）');
        continue;
      }
      if (!seen.has(target)) queue.push(target);
    }
  }
  assert.deepEqual(missing, [], 'CLI bundle 运行时闭包缺文件：\n' + missing.join('\n'));
  assert.ok(seen.has('extension/src/lib/controller-info.js'), '闭包应包含 controller-info.js');
});

test('build-cli-bundle 自带独立解包冒烟（--version / --help）', () => {
  assert.match(BUILD_SOURCE, /--version/, '缺少 --version 冒烟');
  assert.match(BUILD_SOURCE, /--help/, '缺少 --help 冒烟');
  assert.match(BUILD_SOURCE, /bb-cli-bundle-smoke-/, '缺少独立解包目录');
});
