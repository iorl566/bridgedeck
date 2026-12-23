#!/usr/bin/env node
// tools/build-cli-bundle.mjs —— 重新打包 CLI/daemon/lib/mcp/skill 为 dist/BridgeDeck-cli-bundle-<version>.zip
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const DIST = path.join(ROOT, 'dist');
const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const name = `BridgeDeck-cli-bundle-${pkg.version}.zip`;
const out = path.join(DIST, name);
const stage = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-cli-bundle-'));

const DIRS = ['cli', 'daemon', 'lib', 'mcp', 'skill', 'sdk', 'vendor'];
// CLI/daemon/lib 直接复用的扩展侧纯函数（controller-info / debug-coverage / network-waterfall）：
// 它们位于 extension/src/lib，不在 DIRS 里；漏带会让独立 bundle 连 `bridge --help` 都启动失败
// （ERR_MODULE_NOT_FOUND: extension/src/lib/controller-info.js）。由 tests/unit/cli-bundle-closure 守护。
const EXTRA_FILES = [
  'extension/src/lib/controller-info.js',
  'extension/src/lib/debug-coverage.js',
  'extension/src/lib/network-waterfall.js',
];
const FILES = ['install.ps1', 'install-online.ps1', 'install.sh', 'install-online.sh', 'uninstall.sh', 'AGENT_INSTALL.md', 'LICENSE', 'package.json', 'README.md', 'uninstall.ps1'];

try {
  fs.mkdirSync(DIST, { recursive: true });
  for (const dir of DIRS) fs.cpSync(path.join(ROOT, dir), path.join(stage, dir), { recursive: true });
  for (const file of FILES) fs.copyFileSync(path.join(ROOT, file), path.join(stage, file));
  for (const file of EXTRA_FILES) {
    const src = path.join(ROOT, file);
    if (!fs.existsSync(src)) throw new Error('CLI bundle 缺少依赖文件：' + file);
    const dest = path.join(stage, file);
    fs.mkdirSync(path.dirname(dest), { recursive: true });
    fs.copyFileSync(src, dest);
  }
  if (fs.existsSync(path.join(ROOT, 'tools', 'install-update.mjs'))) {
    fs.mkdirSync(path.join(stage, 'tools'), { recursive: true });
    fs.copyFileSync(path.join(ROOT, 'tools', 'install-update.mjs'), path.join(stage, 'tools', 'install-update.mjs'));
  }
  fs.rmSync(out, { force: true });
  // 跨平台：优先 tar -a（Windows 10+/Linux/macOS 自带 bsdtar 可写 zip）；仅在 Windows 且 tar 失败时回退 PowerShell。
  const viaTar = spawnSync('tar', ['-a', '-cf', out, '-C', stage, '.'], { encoding: 'utf8' });
  if (viaTar.status !== 0) {
    if (process.platform === 'win32') {
      const psPath = (value) => String(value).replace(/'/g, "''");
      const script = `Compress-Archive -Path '${psPath(path.join(stage, '*'))}' -DestinationPath '${psPath(out)}' -Force`;
      const packed = spawnSync('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], { encoding: 'utf8' });
      if (packed.status !== 0) throw new Error('创建 zip 失败：' + (packed.error?.message || packed.stderr || packed.stdout || viaTar.error?.message || viaTar.stderr));
    } else {
      throw new Error('创建 zip 失败：' + (viaTar.error?.message || viaTar.stderr || viaTar.stdout));
    }
  }
  const listed = spawnSync('tar', ['-tf', out], { encoding: 'utf8' });
  if (listed.status !== 0) throw new Error('无法读取 zip 列表：' + (listed.stderr || listed.stdout));
  // tar 可能带 './' 前缀，校验前统一归一化。
  const entries = new Set(String(listed.stdout).split(/\r?\n/).map((line) => line.replace(/^\.\//, '')).filter(Boolean));
  for (const required of ['cli/bridge.mjs', 'daemon/server.mjs', 'mcp/server.mjs', 'install.ps1', 'vendor/quickjs/core/dist/index.mjs', 'extension/src/lib/controller-info.js']) {
    if (!entries.has(required)) throw new Error('CLI bundle 缺少文件：' + required);
  }
  // 解包冒烟：独立 bundle 必须在没有仓库其余目录的情况下也能跑 `--version` / `--help`。
  // （0.4.5 产物曾因缺 extension/src/lib/controller-info.js 在 `bridge --help` 直接 ERR_MODULE_NOT_FOUND。）
  const extracted = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-cli-bundle-smoke-'));
  try {
    const un = spawnSync('tar', ['-xf', out, '-C', extracted], { encoding: 'utf8' });
    if (un.status !== 0) throw new Error('无法解包 CLI bundle 冒烟：' + (un.stderr || un.stdout));
    const bridge = path.join(extracted, 'cli', 'bridge.mjs');
    for (const smokeArgs of [['--version'], ['--help']]) {
      const smoke = spawnSync(process.execPath, [bridge, ...smokeArgs], { cwd: extracted, encoding: 'utf8', timeout: 30000 });
      if (smoke.status !== 0) {
        throw new Error('CLI bundle 独立运行失败（bridge ' + smokeArgs.join(' ') + '）：' + (smoke.stderr || smoke.stdout || ('exit ' + smoke.status)));
      }
      if (smokeArgs[0] === '--version' && !String(smoke.stdout || '').includes(pkg.version)) {
        throw new Error('CLI bundle 独立运行 --version 输出异常：' + String(smoke.stdout || '').slice(0, 120));
      }
      if (smokeArgs[0] === '--help' && !String(smoke.stdout || '').includes('bridge')) {
        throw new Error('CLI bundle 独立运行 --help 输出异常：' + String(smoke.stdout || '').slice(0, 120));
      }
    }
  } finally {
    fs.rmSync(extracted, { recursive: true, force: true });
  }
  console.log(JSON.stringify({ ok: true, name, bytes: fs.statSync(out).size, entries: entries.size }, null, 2));
} finally {
  fs.rmSync(stage, { recursive: true, force: true });
}
