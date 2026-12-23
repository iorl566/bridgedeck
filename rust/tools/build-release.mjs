#!/usr/bin/env node
// rust/tools/build-release.mjs —— 构建单文件迁移包。
//
// 产物：dist/BridgeDeck-migration-<version>-win32-x64.zip
//   bridge.exe                    单文件可执行文件（CLI / MCP / daemon / 远程助手）
//   cli/bridge.exe                同一份可执行文件的副本：0.4.6 更新器只替换受管目录（cli/ 等），
//                                 不复制根目录文件，因此 cli/ 里的副本才随更新落到安装目录
//   package.json                  版本标记，供旧更新器读取
//   extension/ sdk/ skill/        完整目录，旧更新器按目录替换
//   cli/bridge.mjs                兼容入口：转交 argv 给同目录的 bridge.exe
//   daemon/server.mjs             兼容入口：转交 __daemon 角色
//   mcp/server.mjs                兼容入口：转交 mcp 角色
//   bin/bridge.cmd, bin/bridge    启动器：优先根目录 bridge.exe，否则 cli/bridge.exe
//
// 用法：
//   node rust/tools/build-release.mjs [--version <v>] [--exe <path>] [--out <zip>]
//                                     [--stage-dir <dir>] [--json] [--no-verify]
//
// 只读取仓库与可执行文件，只写入输出路径与临时目录；不启动 daemon，不访问网络，
// 不读写用户主目录。打包后会解开产物并运行 `bridge.exe --version` 核对版本。
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const args = process.argv.slice(2);
const flag = (name) => args.includes(name);
const option = (name, fallback = '') => {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
};
const jsonMode = flag('--json');

const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const version = option('--version', pkg.version);
const exe = path.resolve(ROOT, option('--exe', path.join('rust', 'app', 'target', 'release', 'bridge.exe')));
const out = path.resolve(ROOT, option('--out', path.join('dist', `BridgeDeck-migration-${version}-win32-x64.zip`)));
const stageDirArg = option('--stage-dir', '');
const verify = !flag('--no-verify');

function fail(message) {
  throw new Error(message);
}

function sha256(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function run(command, commandArgs, options = {}) {
  const result = spawnSync(command, commandArgs, { encoding: 'utf8', ...options });
  if (result.error) fail(`${command} 无法启动：${result.error.message}`);
  return result;
}

function ensure(condition, message) {
  if (!condition) fail(message);
}

/** 运行可执行文件的 --version；只读、无副作用。 */
function exeVersion(file, cwd) {
  const env = { ...process.env, BB_AUTO_START: '0' };
  delete env.BB_DAEMON_URL;
  delete env.BB_DAEMON_TOKEN;
  delete env.RUST_ANYTHING_FALLBACK_LOG;
  const result = run(file, ['--version'], { cwd, env, windowsHide: true });
  ensure(result.status === 0, `${file} --version 退出码 ${result.status}：${(result.stderr || '').trim()}`);
  return `${result.stdout || ''}`.trim().split(/\r?\n/)[0].trim();
}

function write(file, text, { crlf = false, executable = false } = {}) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, crlf ? text.replace(/\r?\n/g, '\r\n') : text, 'utf8');
  if (executable) {
    try { fs.chmodSync(file, 0o755); } catch { /* Windows 上无意义 */ }
  }
}

function launcherShim(role, where) {
  const target = role ? `['${role}', ...process.argv.slice(2)]` : 'process.argv.slice(2)';
  const locate = where === 'cli'
    ? `const dir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(dir, '..', 'bridge.exe');
const here = path.resolve(dir, 'bridge.exe');
let exe = fs.existsSync(root) ? root : here;
if (!fs.existsSync(root) && fs.existsSync(here)) {
  // A 0.4.6 updater only installs cli/: move the executable into place on first use.
  try { fs.copyFileSync(here, root); exe = root; } catch { /* keep the nested copy */ }
}`
    : `const dir = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(dir, '..', 'bridge.exe');
const nested = path.resolve(dir, '..', 'cli', 'bridge.exe');
let exe = fs.existsSync(root) ? root : nested;
if (!fs.existsSync(root) && fs.existsSync(nested)) {
  try { fs.copyFileSync(nested, root); exe = root; } catch { /* keep the nested copy */ }
}`;
  return `#!/usr/bin/env node
// Compatibility entry for the single executable shipped with this folder.
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

${locate}
const child = spawn(exe, ${target}, { stdio: 'inherit' });
child.on('error', (error) => {
  process.stderr.write(String(error && error.message ? error.message : error) + '\\n');
  process.exit(1);
});
child.on('close', (code) => process.exit(code === null ? 1 : code));
`;
}

const SHIM_CLI = launcherShim('', 'cli');
const SHIM_DAEMON = launcherShim('__daemon', 'sub');
const SHIM_MCP = launcherShim('mcp', 'sub');
const LAUNCHER_CMD = `@echo off
rem BridgeDeck entry: runs the single executable shipped with this install.
if not exist "%~dp0..\\bridge.exe" if exist "%~dp0..\\cli\\bridge.exe" copy /y "%~dp0..\\cli\\bridge.exe" "%~dp0..\\bridge.exe" >nul 2>nul
if exist "%~dp0..\\bridge.exe" (
  "%~dp0..\\bridge.exe" %*
) else (
  "%~dp0..\\cli\\bridge.exe" %*
)
exit /b %ERRORLEVEL%
`;
const LAUNCHER_SH = `#!/bin/sh
# BridgeDeck entry: runs the single executable shipped with this install.
DIR=$(dirname "$0")/..
if [ ! -x "$DIR/bridge.exe" ] && [ -f "$DIR/cli/bridge.exe" ]; then
  cp "$DIR/cli/bridge.exe" "$DIR/bridge.exe" 2>/dev/null || true
fi
if [ -x "$DIR/bridge.exe" ]; then
  exec "$DIR/bridge.exe" "$@"
fi
exec "$DIR/cli/bridge.exe" "$@"
`;

function copyDir(from, to) {
  ensure(fs.existsSync(from), `缺少目录：${path.relative(ROOT, from)}`);
  fs.cpSync(from, to, { recursive: true });
}

function packZip(stage, destination) {
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  fs.rmSync(destination, { force: true });
  const tar = run('tar', ['-a', '-cf', destination, '-C', stage, '.'], { windowsHide: true });
  if (tar.status === 0 && fs.existsSync(destination)) return 'tar';
  if (process.platform === 'win32') {
    const script = `Compress-Archive -Path '${stage.replace(/'/g, "''")}\\*' -DestinationPath '${destination.replace(/'/g, "''")}' -Force`;
    const packed = run('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], { windowsHide: true });
    if (packed.status === 0 && fs.existsSync(destination)) return 'powershell';
    fail(`创建 zip 失败：${(packed.stderr || packed.stdout || tar.stderr || '').trim()}`);
  }
  const zip = run('zip', ['-q', '-r', destination, '.'], { cwd: stage, windowsHide: true });
  if (zip.status === 0 && fs.existsSync(destination)) return 'zip';
  fail(`创建 zip 失败：${(zip.stderr || tar.stderr || '').trim()}`);
}

function extractZip(archive, destination) {
  fs.mkdirSync(destination, { recursive: true });
  const tar = run('tar', ['-xf', archive, '-C', destination], { windowsHide: true });
  if (tar.status === 0) return 'tar';
  if (process.platform === 'win32') {
    const script = `Expand-Archive -Path '${archive.replace(/'/g, "''")}' -DestinationPath '${destination.replace(/'/g, "''")}' -Force`;
    const unpacked = run('powershell', ['-NoProfile', '-NonInteractive', '-Command', script], { windowsHide: true });
    if (unpacked.status === 0) return 'powershell';
    fail(`解包失败：${(unpacked.stderr || unpacked.stdout || '').trim()}`);
  }
  const unzip = run('unzip', ['-q', archive, '-d', destination], { windowsHide: true });
  if (unzip.status === 0) return 'unzip';
  fail(`解包失败：${(unzip.stderr || tar.stderr || '').trim()}`);
}

try {
  ensure(/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version), `版本号无效：${version}`);
  ensure(pkg.version === version, `package.json 版本 ${pkg.version} 与目标 ${version} 不一致；先完成版本号变更再打包`);
  ensure(fs.existsSync(exe), `找不到可执行文件：${exe}；先在 rust/app 执行 cargo build --release`);
  const builtVersion = exeVersion(exe, ROOT);
  ensure(builtVersion === version, `可执行文件报告版本 ${builtVersion}，与目标 ${version} 不一致`);

  const stage = stageDirArg
    ? path.resolve(ROOT, stageDirArg)
    : fs.mkdtempSync(path.join(os.tmpdir(), 'bridgedeck-migration-'));
  fs.rmSync(stage, { recursive: true, force: true });
  fs.mkdirSync(stage, { recursive: true });

  fs.copyFileSync(exe, path.join(stage, 'bridge.exe'));
  fs.mkdirSync(path.join(stage, 'cli'), { recursive: true });
  // The 0.4.6 updater only replaces its managed directories and files, so the copy under cli/
  // is what reaches an existing install; the root copy serves a plain unzip.
  fs.copyFileSync(exe, path.join(stage, 'cli', 'bridge.exe'));
  write(
    path.join(stage, 'package.json'),
    JSON.stringify({ name: 'browser-bridge', version, type: 'module' }, null, 2) + '\n',
  );
  copyDir(path.join(ROOT, 'extension'), path.join(stage, 'extension'));
  copyDir(path.join(ROOT, 'sdk'), path.join(stage, 'sdk'));
  copyDir(path.join(ROOT, 'skill'), path.join(stage, 'skill'));
  write(path.join(stage, 'cli', 'bridge.mjs'), SHIM_CLI, { executable: true });
  write(path.join(stage, 'daemon', 'server.mjs'), SHIM_DAEMON, { executable: true });
  write(path.join(stage, 'mcp', 'server.mjs'), SHIM_MCP, { executable: true });
  write(path.join(stage, 'bin', 'bridge.cmd'), LAUNCHER_CMD, { crlf: true });
  write(path.join(stage, 'bin', 'bridge'), LAUNCHER_SH, { executable: true });

  for (const shim of ['cli/bridge.mjs', 'daemon/server.mjs', 'mcp/server.mjs']) {
    const checked = run(process.execPath, ['--check', path.join(stage, shim)], { windowsHide: true });
    ensure(checked.status === 0, `兼容入口语法错误 ${shim}：${(checked.stderr || '').trim()}`);
  }

  const required = [
    'bridge.exe',
    'cli/bridge.exe',
    'package.json',
    'cli/bridge.mjs',
    'daemon/server.mjs',
    'mcp/server.mjs',
    'bin/bridge.cmd',
    'bin/bridge',
    'extension/manifest.json',
    'sdk/index.mjs',
    'skill/SKILL.md',
  ];
  for (const rel of required) {
    ensure(fs.existsSync(path.join(stage, rel)), `迁移包缺少文件：${rel}`);
  }

  const packer = packZip(stage, out);
  const bytes = fs.statSync(out).size;
  const digest = sha256(out);

  let extractedVersion = null;
  if (verify) {
    const check = fs.mkdtempSync(path.join(os.tmpdir(), 'bridgedeck-migration-check-'));
    try {
      extractZip(out, check);
      for (const rel of ['bridge.exe', 'cli/bridge.exe', 'package.json', 'cli/bridge.mjs', 'daemon/server.mjs', 'mcp/server.mjs']) {
        ensure(fs.existsSync(path.join(check, rel)), `解包后缺少：${rel}`);
      }
      extractedVersion = exeVersion(path.join(check, 'bridge.exe'), check);
      ensure(extractedVersion === version, `解包后的 bridge.exe 报告 ${extractedVersion}，与目标 ${version} 不一致`);
      const nestedVersion = exeVersion(path.join(check, 'cli', 'bridge.exe'), check);
      ensure(nestedVersion === version, `解包后的 cli/bridge.exe 报告 ${nestedVersion}，与目标 ${version} 不一致`);
    } finally {
      fs.rmSync(check, { recursive: true, force: true });
    }
  }

  if (!stageDirArg && !flag('--keep-stage')) {
    fs.rmSync(stage, { recursive: true, force: true });
  }

  const summary = {
    ok: true,
    version,
    artifact: { name: path.basename(out), file: path.relative(ROOT, out).replaceAll('\\', '/'), bytes, sha256: digest },
    packer,
    extractedVersion,
    entries: ['bridge.exe', 'cli/bridge.exe', 'package.json', 'extension/', 'sdk/', 'skill/', 'cli/bridge.mjs', 'daemon/server.mjs', 'mcp/server.mjs', 'bin/bridge.cmd', 'bin/bridge'],
  };
  if (jsonMode) {
    process.stdout.write(JSON.stringify(summary, null, 2) + '\n');
  } else {
    console.log(`migration artifact: v${version}`);
    console.log(`  ${summary.artifact.file}  ${bytes}B  sha256 ${digest.slice(0, 16)}…`);
    console.log(`  packer: ${packer}; extracted bridge --version: ${extractedVersion ?? 'skipped'}`);
  }
} catch (error) {
  if (jsonMode) {
    process.stdout.write(JSON.stringify({ ok: false, error: String(error.message || error) }, null, 2) + '\n');
  } else {
    console.error(`build-release: ${error.message || error}`);
  }
  process.exitCode = 1;
}
