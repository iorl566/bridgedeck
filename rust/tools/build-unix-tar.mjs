#!/usr/bin/env node
// rust/tools/build-unix-tar.mjs —— 构建 Unix 单文件发布包（只含 `bridge`）。
//
// 产物：dist/BridgeDeck-exe-<version>-<platform>-<arch>.tar.gz
//   bridge                       单文件可执行文件（CLI / MCP / daemon / 远程助手）
// 与 Windows 的 build-exe-zip.mjs 对应：只放单文件，不放启动器/安装器/扩展/SDK。
// tar 为固定 USTAR 头（条目固定、顺序固定、mtime 固定为 2000-01-01），gzip level 9；
// 相同输入得到逐字节一致的 tar.gz，便于复现与比对哈希。
//
// 用法：
//   node rust/tools/build-unix-tar.mjs --version <v> --platform linux|darwin --arch x64|arm64
//        [--exe <path>] [--out <tar.gz>] [--json] [--no-verify]
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { exeArtifactName, parseExeArtifactName } from '../../tools/lib/exe-release.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const CARGO_TOML = path.join(ROOT, 'rust', 'app', 'Cargo.toml');
const ENTRY_NAME = 'bridge';
const TAR_MTIME = 946684800; // 2000-01-01T00:00:00Z
const UNIX_PLATFORMS = ['linux-x64', 'linux-arm64', 'darwin-arm64', 'darwin-x64'];

export function parseCargoVersion(text) {
  const source = String(text || '');
  const section = (name) => {
    const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const start = new RegExp('^\\[' + escaped + '\\]\\s*$', 'm').exec(source);
    if (!start) return '';
    const rest = source.slice(start.index).split(/\r?\n/).slice(1);
    const end = rest.findIndex((line) => /^\s*\[/.test(line));
    return (end < 0 ? rest : rest.slice(0, end)).join('\n');
  };
  for (const name of ['package', 'workspace.package']) {
    const match = /^\s*version\s*=\s*"([^"]+)"/m.exec(section(name));
    if (match) return match[1];
  }
  return '';
}

/** USTAR 头（512 B）。name 仅支持 <100 字节的短名；本工具条目固定为 `bridge`。 */
export function tarHeader({ name, size, mode = 0o755, mtime = TAR_MTIME, type = '0' }) {
  const header = Buffer.alloc(512);
  const writeString = (value, offset, length) => {
    const bytes = Buffer.from(String(value), 'utf8');
    if (bytes.length > length) throw new Error(`tar 字段超长：${value}`);
    bytes.copy(header, offset);
  };
  const writeOctal = (value, offset, length) => {
    const text = Number(value).toString(8).padStart(length - 1, '0');
    if (text.length > length - 1) throw new Error(`tar 八进制字段溢出：${value}`);
    header.write(text + '\0', offset, length, 'ascii');
  };
  writeString(name, 0, 100);
  writeOctal(mode, 100, 8);
  writeOctal(0, 108, 8); // uid
  writeOctal(0, 116, 8); // gid
  writeOctal(size, 124, 12);
  writeOctal(mtime, 136, 12);
  header.write('        ', 148, 8, 'ascii'); // checksum placeholder
  writeString(type, 156, 1);
  writeString('ustar\0', 257, 6);
  writeString('00', 263, 2);
  writeString('root', 265, 32);
  writeString('root', 297, 32);
  writeOctal(0, 329, 8); // devmajor
  writeOctal(0, 337, 8); // devminor
  let sum = 0;
  for (let index = 0; index < 512; index += 1) sum += header[index];
  header.write(sum.toString(8).padStart(6, '0') + '\0 ', 148, 8, 'ascii');
  return header;
}

/** 构建 tar（仅固定条目；data 为 Buffer）。 */
export function buildTar(entries) {
  const parts = [];
  for (const entry of entries) {
    parts.push(tarHeader({ name: entry.name, size: entry.data.length, mode: entry.mode ?? 0o755 }));
    parts.push(entry.data);
    const pad = (512 - (entry.data.length % 512)) % 512;
    if (pad) parts.push(Buffer.alloc(pad));
  }
  parts.push(Buffer.alloc(1024)); // end-of-archive
  return Buffer.concat(parts);
}

export function buildTarGz(entries) {
  return zlib.gzipSync(buildTar(entries), { level: 9 });
}

export function exeVersion(file, cwd) {
  const result = spawnSync(file, ['--version'], { cwd, encoding: 'utf8', timeout: 30000, windowsHide: true });
  if (result.error) throw new Error(`无法运行 ${file}: ${result.error.message}`);
  if (result.status !== 0) throw new Error(`${file} --version 退出码 ${result.status}: ${result.stderr || result.stdout}`);
  return String(result.stdout || '').trim().split(/\r?\n/).pop().trim();
}

function option(args, name, fallback = '') {
  const index = args.indexOf(name);
  return index >= 0 && args[index + 1] ? args[index + 1] : fallback;
}

async function main() {
  const args = process.argv.slice(2);
  const jsonMode = args.includes('--json');
  const noVerify = args.includes('--no-verify');
  const stdout = (text) => process.stdout.write(text + '\n');
  const stderr = (text) => process.stderr.write(text + '\n');
  try {
    const version = option(args, '--version') || parseCargoVersion(fs.readFileSync(CARGO_TOML, 'utf8'));
    if (!/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version)) throw new Error(`版本号无效：${version}`);
    const platform = option(args, '--platform');
    const arch = option(args, '--arch');
    const key = `${platform}-${arch}`;
    if (!UNIX_PLATFORMS.includes(key)) throw new Error(`不支持的 Unix 平台：${key}（可选 ${UNIX_PLATFORMS.join(', ')}）`);
    const artifactName = exeArtifactName(version, key);
    if (!parseExeArtifactName(artifactName)) throw new Error(`制品名不符合 exe 规则：${artifactName}`);
    const exe = path.resolve(ROOT, option(args, '--exe', path.join('rust', 'app', 'target', 'release', 'bridge')));
    if (!fs.existsSync(exe)) throw new Error(`找不到可执行文件：${exe}`);
    const out = path.resolve(ROOT, option(args, '--out', path.join('dist', artifactName)));
    const buffer = fs.readFileSync(exe);
    if (buffer.length === 0) throw new Error(`可执行文件为空：${exe}`);
    let builtVersion = '';
    if (!noVerify) builtVersion = exeVersion(exe, path.dirname(exe));
    if (!noVerify && builtVersion !== version) throw new Error(`可执行文件报告 ${builtVersion}，与目标 ${version} 不一致`);

    const archive = buildTarGz([{ name: ENTRY_NAME, data: buffer, mode: 0o755 }]);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.writeFileSync(out, archive);
    const sha256 = crypto.createHash('sha256').update(archive).digest('hex');
    const summary = {
      ok: true,
      version,
      artifact: {
        name: path.basename(out),
        file: path.relative(ROOT, out).replaceAll('\\', '/'),
        bytes: archive.length,
        sha256,
      },
      exe: {
        file: path.relative(ROOT, exe).replaceAll('\\', '/'),
        bytes: buffer.length,
        sha256: crypto.createHash('sha256').update(buffer).digest('hex'),
        version: builtVersion || null,
      },
      entries: [ENTRY_NAME],
      tar: { format: 'ustar', mtime: TAR_MTIME, gzipLevel: 9 },
    };
    if (jsonMode) stdout(JSON.stringify(summary, null, 2));
    else {
      stdout(`unix exe artifact: v${version} (${key})`);
      stdout(`  ${summary.artifact.file}  ${archive.length}B  sha256 ${sha256.slice(0, 16)}…`);
      stdout(`  entries: ${ENTRY_NAME} (${buffer.length}B); version: ${builtVersion || 'skipped'}`);
    }
    return 0;
  } catch (error) {
    if (jsonMode) stdout(JSON.stringify({ ok: false, error: String((error && error.message) || error) }, null, 2));
    else stderr(`build-unix-tar: ${(error && error.message) || error}`);
    return 1;
  }
}

const invokedPath = process.argv[1] ? path.resolve(process.argv[1]) : '';
const isMain = invokedPath.toLowerCase() === fileURLToPath(import.meta.url).toLowerCase();
if (isMain) process.exitCode = await main();
