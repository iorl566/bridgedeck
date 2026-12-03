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
const FILES = ['install.ps1', 'install-online.ps1', 'install.sh', 'install-online.sh', 'uninstall.sh', 'AGENT_INSTALL.md', 'LICENSE', 'package.json', 'README.md', 'uninstall.ps1'];

try {
  fs.mkdirSync(DIST, { recursive: true });
  for (const dir of DIRS) fs.cpSync(path.join(ROOT, dir), path.join(stage, dir), { recursive: true });
  for (const file of FILES) fs.copyFileSync(path.join(ROOT, file), path.join(stage, file));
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
  for (const required of ['cli/bridge.mjs', 'daemon/server.mjs', 'mcp/server.mjs', 'install.ps1', 'vendor/quickjs/core/dist/index.mjs']) {
    if (!entries.has(required)) throw new Error('CLI bundle 缺少文件：' + required);
  }
  console.log(JSON.stringify({ ok: true, name, bytes: fs.statSync(out).size, entries: entries.size }, null, 2));
} finally {
  fs.rmSync(stage, { recursive: true, force: true });
}
