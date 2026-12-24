#!/usr/bin/env node
// rust/tools/build-exe-zip.mjs —— 构建 exe-only 发布包（只含 bridge.exe）。
//
// 产物：dist/BridgeDeck-exe-<version>-win32-x64.zip
//   bridge.exe                    单文件可执行文件（CLI / MCP / daemon / 远程助手）
//
// exe-only 包只放 bridge.exe：不放兼容入口、扩展目录、SDK、启动器或安装器。旧安装布局的
// 升级仍走 0.5.0 迁移包（见 docs/releases/0.5.0.md 与 docs/UPGRADE.md）。
//
// ZIP 由本脚本直接写出，不依赖 tar / PowerShell / zip 的默认时间戳：
//   - 条目固定只有 bridge.exe，顺序固定；
//   - 修改时间固定为 2000-01-01 00:00:00（DOS 时间），无 extra / comment；
//   - 压缩参数固定（deflate level 9）；同样输入得到逐字节相同的 zip（便于复现与比对哈希）。
//
// 用法：
//   node rust/tools/build-exe-zip.mjs [--version <v>] [--exe <path>] [--out <zip>]
//                                     [--json] [--no-verify]
//
// 默认值：
//   --version  rust/app/Cargo.toml 的 [package].version（必须与 package.json 一致）
//   --exe      rust/app/target/release/bridge.exe
//   --out      dist/BridgeDeck-exe-<version>-win32-x64.zip
//
// 只读取仓库与可执行文件，只写输出文件与临时目录；不启动 daemon、不访问网络。
// 打包前后运行 `bridge.exe --version` 核对版本；--no-verify 只跳过解包后的版本复核。
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import zlib from 'node:zlib';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { exeOnlyArtifactName } from '../../tools/lib/exe-release.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const CARGO_TOML = path.join(ROOT, 'rust', 'app', 'Cargo.toml');
const DEFAULT_EXE = path.join('rust', 'app', 'target', 'release', 'bridge.exe');

export const EXE_ENTRY_NAME = 'bridge.exe';
// 固定 DOS 时间戳：2000-01-01 00:00:00（date = ((2000-1980)<<9) | (1<<5) | 1）。
export const ZIP_FIXED_DOS_TIME = 0x0000;
export const ZIP_FIXED_DOS_DATE = 0x2821;

// ---------------------------------------------------------------------------
// 纯函数：Cargo 版本解析、CRC32、ZIP 写入/读取（可单测）
// ---------------------------------------------------------------------------

/** 解析 Cargo.toml：优先 [package].version，其次 [workspace.package].version。 */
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

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let value = n;
    for (let k = 0; k < 8; k += 1) value = (value & 1) ? (0xedb88320 ^ (value >>> 1)) : (value >>> 1);
    table[n] = value >>> 0;
  }
  return table;
})();

/** 标准 CRC32（ZIP 使用，多项式 0xEDB88320）。 */
export function crc32(buffer) {
  const bytes = Buffer.isBuffer(buffer) ? buffer : Buffer.from(buffer);
  let crc = 0xffffffff;
  for (let index = 0; index < bytes.length; index += 1) {
    crc = CRC_TABLE[(crc ^ bytes[index]) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

/**
 * 生成只含 bridge.exe 的确定性 zip。
 * 固定：条目顺序、DOS 时间戳、压缩级别、UTF-8 文件名、UNIX 可执行权限位。
 */
export function createExeZip(exeBytes) {
  const data = Buffer.isBuffer(exeBytes) ? exeBytes : Buffer.from(exeBytes);
  if (!data.length) throw new Error('bridge.exe 为空，拒绝打包');
  if (data.length > 0xffffffff) throw new Error('bridge.exe 超过 4GiB，当前 ZIP 写入器不支持');
  const name = Buffer.from(EXE_ENTRY_NAME, 'utf8');
  const compressed = zlib.deflateRawSync(data, { level: 9 });
  const checksum = crc32(data);

  const local = Buffer.alloc(30 + name.length);
  local.writeUInt32LE(0x04034b50, 0); // local file header
  local.writeUInt16LE(20, 4); // version needed
  local.writeUInt16LE(0x0800, 6); // UTF-8 names
  local.writeUInt16LE(8, 8); // deflate
  local.writeUInt16LE(ZIP_FIXED_DOS_TIME, 10);
  local.writeUInt16LE(ZIP_FIXED_DOS_DATE, 12);
  local.writeUInt32LE(checksum, 14);
  local.writeUInt32LE(compressed.length, 18);
  local.writeUInt32LE(data.length, 22);
  local.writeUInt16LE(name.length, 26);
  local.writeUInt16LE(0, 28);
  name.copy(local, 30);

  const central = Buffer.alloc(46 + name.length);
  central.writeUInt32LE(0x02014b50, 0); // central directory header
  central.writeUInt16LE(0x031e, 4); // made by: UNIX, ZIP 3.0
  central.writeUInt16LE(20, 6); // version needed
  central.writeUInt16LE(0x0800, 8);
  central.writeUInt16LE(8, 10);
  central.writeUInt16LE(ZIP_FIXED_DOS_TIME, 12);
  central.writeUInt16LE(ZIP_FIXED_DOS_DATE, 14);
  central.writeUInt32LE(checksum, 16);
  central.writeUInt32LE(compressed.length, 20);
  central.writeUInt32LE(data.length, 24);
  central.writeUInt16LE(name.length, 28);
  central.writeUInt16LE(0, 30); // extra
  central.writeUInt16LE(0, 32); // comment
  central.writeUInt16LE(0, 34); // disk start
  central.writeUInt16LE(0, 36); // internal attrs
  central.writeUInt32LE((0o100755 << 16) >>> 0, 38); // external attrs: UNIX 0755
  central.writeUInt32LE(0, 42); // local header offset
  name.copy(central, 46);

  const centralOffset = local.length + compressed.length;
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0); // end of central directory
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(1, 8);
  eocd.writeUInt16LE(1, 10);
  eocd.writeUInt32LE(central.length, 12);
  eocd.writeUInt32LE(centralOffset, 16);
  eocd.writeUInt16LE(0, 20);

  return Buffer.concat([local, compressed, central, eocd]);
}

/** 读取 zip 条目（仅支持本脚本写出的单文件 STORE/DEFLATE 小包），用于打包后自检。 */
export function readZipEntries(buffer) {
  const buf = Buffer.isBuffer(buffer) ? buffer : Buffer.from(buffer);
  if (buf.length < 22) throw new Error('ZIP 过短');
  let eocd = -1;
  for (let index = buf.length - 22; index >= Math.max(0, buf.length - 22 - 0xffff); index -= 1) {
    if (buf.readUInt32LE(index) === 0x06054b50) { eocd = index; break; }
  }
  if (eocd < 0) throw new Error('找不到 ZIP 目录结尾');
  const count = buf.readUInt16LE(eocd + 10);
  const centralSize = buf.readUInt32LE(eocd + 12);
  const centralOffset = buf.readUInt32LE(eocd + 16);
  if (centralOffset + centralSize > buf.length) throw new Error('ZIP 中央目录越界');
  const entries = [];
  let cursor = centralOffset;
  for (let index = 0; index < count; index += 1) {
    if (buf.readUInt32LE(cursor) !== 0x02014b50) throw new Error('ZIP 中央目录项损坏');
    const flags = buf.readUInt16LE(cursor + 8);
    const method = buf.readUInt16LE(cursor + 10);
    const time = buf.readUInt16LE(cursor + 12);
    const date = buf.readUInt16LE(cursor + 14);
    const expectedCrc = buf.readUInt32LE(cursor + 16);
    const compressedSize = buf.readUInt32LE(cursor + 20);
    const uncompressedSize = buf.readUInt32LE(cursor + 24);
    const nameLength = buf.readUInt16LE(cursor + 28);
    const extraLength = buf.readUInt16LE(cursor + 30);
    const commentLength = buf.readUInt16LE(cursor + 32);
    const localOffset = buf.readUInt32LE(cursor + 42);
    const name = buf.subarray(cursor + 46, cursor + 46 + nameLength).toString('utf8');
    cursor += 46 + nameLength + extraLength + commentLength;
    if (localOffset + 30 > buf.length || buf.readUInt32LE(localOffset) !== 0x04034b50) {
      throw new Error('ZIP 本地文件头损坏：' + name);
    }
    const localNameLength = buf.readUInt16LE(localOffset + 26);
    const localExtraLength = buf.readUInt16LE(localOffset + 28);
    const dataStart = localOffset + 30 + localNameLength + localExtraLength;
    const compressed = buf.subarray(dataStart, dataStart + compressedSize);
    if (compressed.length !== compressedSize) throw new Error('ZIP 数据越界：' + name);
    let data;
    if (method === 0) data = Buffer.from(compressed);
    else if (method === 8) data = zlib.inflateRawSync(compressed);
    else throw new Error('不支持的 ZIP 压缩方法：' + method);
    if (data.length !== uncompressedSize) throw new Error('ZIP 解压长度不一致：' + name);
    if (crc32(data) !== expectedCrc) throw new Error('ZIP CRC 校验失败：' + name);
    entries.push({
      name,
      flags,
      method,
      time,
      date,
      crc32: expectedCrc,
      compressedBytes: compressedSize,
      uncompressedBytes: uncompressedSize,
      data,
    });
  }
  return entries;
}

// ---------------------------------------------------------------------------
// CLI
// ---------------------------------------------------------------------------

export function parseArgs(argv = []) {
  const options = { version: '', exe: '', out: '', json: false, verify: true, help: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = String(argv[index]);
    if (arg === '--json') { options.json = true; continue; }
    if (arg === '--no-verify') { options.verify = false; continue; }
    if (arg === '-h' || arg === '--help') { options.help = true; continue; }
    const match = /^--(version|exe|out)(?:=(.*))?$/.exec(arg);
    if (match) {
      const key = match[1];
      let value = match[2];
      if (value === undefined) {
        value = argv[index + 1];
        if (value === undefined || String(value).startsWith('--')) throw new Error(`--${key} 需要值`);
        index += 1;
      }
      if (!String(value)) throw new Error(`--${key} 需要值`);
      options[key] = String(value);
      continue;
    }
    throw new Error('未知参数：' + arg);
  }
  return options;
}

export function usage() {
  return `exe-only 发布包构建（只含 bridge.exe，确定性 zip）

用法：
  node rust/tools/build-exe-zip.mjs [--version <v>] [--exe <path>] [--out <zip>]
                                    [--json] [--no-verify]

默认：
  --version  rust/app/Cargo.toml 的 [package].version（必须与 package.json 一致）
  --exe      rust/app/target/release/bridge.exe
  --out      dist/BridgeDeck-exe-<version>-win32-x64.zip

说明：
  条目固定只有 bridge.exe；修改时间固定为 2000-01-01T00:00:00Z、顺序固定、deflate level 9，
  同样输入得到逐字节相同的 zip。打包前后运行 bridge.exe --version 核对版本；
  --no-verify 只跳过解包后的版本复核。相对路径（--exe / --out）按仓库根解析。`;
}

function sha256Buffer(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex');
}

function sha256File(file) {
  return sha256Buffer(fs.readFileSync(file));
}

function ensure(condition, message) {
  if (!condition) throw new Error(message);
}

/** 运行可执行文件的 --version；只读、无副作用。 */
function exeVersion(file, cwd) {
  const env = { ...process.env, BB_AUTO_START: '0' };
  delete env.BB_DAEMON_URL;
  delete env.BB_DAEMON_TOKEN;
  delete env.RUST_ANYTHING_FALLBACK_LOG;
  const result = spawnSync(file, ['--version'], { cwd, env, encoding: 'utf8', windowsHide: true });
  if (result.error) throw new Error(`${file} 无法启动：${result.error.message}`);
  ensure(result.status === 0, `${file} --version 退出码 ${result.status}：${String(result.stderr || '').trim()}`);
  return String(result.stdout || '').trim().split(/\r?\n/)[0].trim();
}

/**
 * 构建 exe-only 包；返回退出码（0 成功，1 构建/校验失败，2 参数错误），便于测试调用。
 * @param {string[]} [argv]
 * @param {{stdout?:Function, stderr?:Function}} [io]
 */
export function main(argv = process.argv.slice(2), io = {}) {
  const stdout = io.stdout || ((text) => process.stdout.write(text + '\n'));
  const stderr = io.stderr || ((text) => process.stderr.write(text + '\n'));
  let options;
  try {
    options = parseArgs(argv);
  } catch (error) {
    stderr(String((error && error.message) || error));
    return 2;
  }
  if (options.help) { stdout(usage()); return 0; }
  const jsonMode = options.json;
  try {
    const cargoVersion = parseCargoVersion(fs.readFileSync(CARGO_TOML, 'utf8'));
    ensure(cargoVersion, '无法从 rust/app/Cargo.toml 解析 [package].version');
    const version = options.version || cargoVersion;
    ensure(/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version), `版本号无效：${version}`);
    ensure(cargoVersion === version, `--version ${version} 与 rust/app/Cargo.toml ${cargoVersion} 不一致；先更新 Cargo.toml`);
    const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
    ensure(pkg.version === version, `package.json 版本 ${pkg.version} 与目标 ${version} 不一致；先完成版本号变更再打包`);

    const exe = path.resolve(ROOT, options.exe || DEFAULT_EXE);
    const out = path.resolve(ROOT, options.out || path.join('dist', exeOnlyArtifactName(version)));
    ensure(fs.existsSync(exe), `找不到可执行文件：${exe}；先在 rust/app 执行 cargo build --release`);
    ensure(fs.statSync(exe).isFile(), `可执行路径不是文件：${exe}`);
    const builtVersion = exeVersion(exe, ROOT);
    ensure(builtVersion === version, `可执行文件报告版本 ${builtVersion}，与目标 ${version} 不一致`);

    const exeBytes = fs.readFileSync(exe);
    const zip = createExeZip(exeBytes);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.rmSync(out, { force: true });
    fs.writeFileSync(out, zip);

    const bytes = fs.statSync(out).size;
    const digest = sha256File(out);
    // 自检：条目、内容、CRC、固定时间戳，再按需解包复跑 --version。
    const entries = readZipEntries(fs.readFileSync(out));
    ensure(entries.length === 1 && entries[0].name === EXE_ENTRY_NAME,
      `exe-only 包条目异常：${entries.map((item) => item.name).join(', ') || '(空)'}`);
    ensure(entries[0].data.equals(exeBytes), 'exe-only 包内 bridge.exe 与源文件不一致');
    ensure(entries[0].time === ZIP_FIXED_DOS_TIME && entries[0].date === ZIP_FIXED_DOS_DATE,
      'exe-only 包时间戳不是固定值');
    let extractedVersion = null;
    if (options.verify) {
      const temp = fs.mkdtempSync(path.join(os.tmpdir(), 'bridgedeck-exe-check-'));
      try {
        const extracted = path.join(temp, EXE_ENTRY_NAME);
        fs.writeFileSync(extracted, entries[0].data);
        extractedVersion = exeVersion(extracted, temp);
        ensure(extractedVersion === version, `解包后的 bridge.exe 报告 ${extractedVersion}，与目标 ${version} 不一致`);
      } finally {
        fs.rmSync(temp, { recursive: true, force: true });
      }
    }

    const summary = {
      ok: true,
      version,
      artifact: {
        name: path.basename(out),
        file: path.relative(ROOT, out).replaceAll('\\', '/'),
        bytes,
        sha256: digest,
      },
      exe: {
        file: path.relative(ROOT, exe).replaceAll('\\', '/'),
        bytes: exeBytes.length,
        sha256: sha256Buffer(exeBytes),
        version: builtVersion,
      },
      entries: [EXE_ENTRY_NAME],
      zip: {
        method: 'deflate',
        fixedTimestamp: '2000-01-01T00:00:00Z',
        compressedBytes: entries[0].compressedBytes,
        uncompressedBytes: entries[0].uncompressedBytes,
        crc32: entries[0].crc32.toString(16).padStart(8, '0'),
      },
      extractedVersion,
    };
    if (jsonMode) {
      stdout(JSON.stringify(summary, null, 2));
    } else {
      stdout(`exe-only artifact: v${version}`);
      stdout(`  ${summary.artifact.file}  ${bytes}B  sha256 ${digest.slice(0, 16)}…`);
      stdout(`  entries: ${EXE_ENTRY_NAME} (${exeBytes.length}B); extracted bridge --version: ${extractedVersion ?? 'skipped'}`);
    }
    return 0;
  } catch (error) {
    if (jsonMode) stdout(JSON.stringify({ ok: false, error: String((error && error.message) || error) }, null, 2));
    else stderr(`build-exe-zip: ${(error && error.message) || error}`);
    return 1;
  }
}

const invokedPath = process.argv[1] ? path.resolve(process.argv[1]) : '';
const isMain = invokedPath.toLowerCase() === fileURLToPath(import.meta.url).toLowerCase();
if (isMain) process.exitCode = main();
