// tests/unit/build-exe-zip.test.mjs —— exe-only 包构建器（rust/tools/build-exe-zip.mjs）纯函数测试。
//
// 不需要真实 bridge.exe：这里验证命名规则、Cargo 版本解析、确定性 ZIP 写入/自检与 CLI 参数；
// 真实 0.5.0 可执行文件的打包与解包 `--version` 核对见 rust/tools/build-exe-zip.mjs 的实际运行。
import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';

import {
  EXE_ENTRY_NAME,
  ZIP_FIXED_DOS_DATE,
  ZIP_FIXED_DOS_TIME,
  createExeZip,
  main,
  parseArgs,
  parseCargoVersion,
  readZipEntries,
  usage,
} from '../../rust/tools/build-exe-zip.mjs';
import { exeArtifactName, exeOnlyArtifactName, isExeArtifactName, parseExeArtifactName, unixExeArtifactNames } from '../../tools/lib/exe-release.mjs';

test('exe-only 命名：BridgeDeck-exe-<version>-win32-x64.zip 单源一致', () => {
  assert.equal(exeOnlyArtifactName('0.5.1'), 'BridgeDeck-exe-0.5.1-win32-x64.zip');
  assert.equal(EXE_ENTRY_NAME, 'bridge.exe');
  assert.deepEqual(parseExeArtifactName('BridgeDeck-exe-0.5.1-win32-x64.zip'), { version: '0.5.1', platform: 'win32-x64' });
  assert.equal(parseExeArtifactName('BridgeDeck-exe-0.5.1-darwin-arm64.zip'), null);
  assert.equal(parseExeArtifactName('BridgeDeckSetup-0.5.1.exe'), null);
  assert.equal(isExeArtifactName('BridgeDeck-exe-0.5.1-win32-x64.zip'), true);
  assert.equal(isExeArtifactName('BridgeDeck-migration-0.5.1-win32-x64.zip'), false);
  assert.match(usage(), /BridgeDeck-exe-<version>-win32-x64\.zip/);
});

test('Unix exe 命名：四个平台 tar.gz 与 Windows zip 共用同一规则', () => {
  assert.equal(exeArtifactName('0.5.3', 'linux-x64'), 'BridgeDeck-exe-0.5.3-linux-x64.tar.gz');
  assert.equal(exeArtifactName('0.5.3', 'linux-arm64'), 'BridgeDeck-exe-0.5.3-linux-arm64.tar.gz');
  assert.equal(exeArtifactName('0.5.3', 'darwin-arm64'), 'BridgeDeck-exe-0.5.3-darwin-arm64.tar.gz');
  assert.equal(exeArtifactName('0.5.3', 'darwin-x64'), 'BridgeDeck-exe-0.5.3-darwin-x64.tar.gz');
  assert.deepEqual(unixExeArtifactNames('0.5.3'), [
    'BridgeDeck-exe-0.5.3-linux-x64.tar.gz',
    'BridgeDeck-exe-0.5.3-linux-arm64.tar.gz',
    'BridgeDeck-exe-0.5.3-darwin-arm64.tar.gz',
    'BridgeDeck-exe-0.5.3-darwin-x64.tar.gz',
  ]);
  assert.deepEqual(parseExeArtifactName('BridgeDeck-exe-0.5.3-linux-arm64.tar.gz'), { version: '0.5.3', platform: 'linux-arm64' });
  assert.deepEqual(parseExeArtifactName('BridgeDeck-exe-0.5.3-darwin-x64.tar.gz'), { version: '0.5.3', platform: 'darwin-x64' });
  assert.equal(parseExeArtifactName('BridgeDeck-exe-0.5.3-linux-riscv64.tar.gz'), null);
  assert.equal(parseExeArtifactName('BridgeDeck-exe-0.5.3-linux-x64.zip'), null);
  assert.throws(() => exeArtifactName('0.5.3', 'win32-arm64'), /unsupported exe platform/);
});

test('parseCargoVersion：只取 [package]/[workspace.package] 的 version，忽略依赖版本', () => {
  const manifest = [
    '[package]',
    'name = "bridge"',
    'version = "0.5.0"',
    '',
    '[dependencies]',
    'serde = { version = "1" }',
    'other = "9.9.9"',
  ].join('\n');
  assert.equal(parseCargoVersion(manifest), '0.5.0');
  assert.equal(parseCargoVersion('[workspace.package]\nversion = "0.5.1"\n'), '0.5.1');
  const both = '[workspace.package]\nversion = "0.5.1"\n\n[package]\nname = "x"\nversion = "0.5.0"\n';
  assert.equal(parseCargoVersion(both), '0.5.0');
  assert.equal(parseCargoVersion('[package]\nname = "x"\n'), '');
  assert.equal(parseCargoVersion(''), '');
});

test('createExeZip：只含 bridge.exe、固定时间戳、固定顺序、同输入逐字节一致', () => {
  const exe = Buffer.concat([
    Buffer.from('MZ', 'ascii'),
    crypto.createHash('sha256').update('deterministic').digest(),
    Buffer.alloc(4096, 0x5a),
  ]);
  const first = createExeZip(exe);
  const second = createExeZip(Buffer.from(exe));
  assert.equal(Buffer.compare(first, second), 0, '同样输入必须得到同样 zip 字节');

  const entries = readZipEntries(first);
  assert.equal(entries.length, 1);
  assert.equal(entries[0].name, EXE_ENTRY_NAME);
  assert.equal(entries[0].method, 8);
  assert.equal(
    entries[0].compressedBytes,
    first.length - (30 + EXE_ENTRY_NAME.length) - (46 + EXE_ENTRY_NAME.length) - 22,
  );
  assert.equal(entries[0].time, ZIP_FIXED_DOS_TIME);
  assert.equal(entries[0].date, ZIP_FIXED_DOS_DATE);
  assert.deepEqual(entries[0].data, exe);
  assert.deepEqual(entries.map((item) => item.name), ['bridge.exe']);

  // 固定 DOS 时间戳解码为 2000-01-01 00:00:00。
  assert.equal((ZIP_FIXED_DOS_DATE >> 9) + 1980, 2000);
  assert.equal((ZIP_FIXED_DOS_DATE >> 5) & 0xf, 1);
  assert.equal(ZIP_FIXED_DOS_DATE & 0x1f, 1);
  assert.equal(ZIP_FIXED_DOS_TIME, 0);

  // 不同输入得到不同 zip。
  const changed = createExeZip(Buffer.concat([exe, Buffer.from('x')]));
  assert.notEqual(Buffer.compare(first, changed), 0);

  // 损坏压缩数据必须被自检抓到（CRC/解压失败）。
  const corrupt = Buffer.from(first);
  corrupt[30 + EXE_ENTRY_NAME.length + 2] ^= 0xff;
  assert.throws(() => readZipEntries(corrupt));
});

test('parseArgs：--version/--exe/--out/--json/--no-verify 与参数错误', () => {
  assert.deepEqual(parseArgs([]), { version: '', exe: '', out: '', json: false, verify: true, help: false });
  assert.deepEqual(parseArgs(['--version', '0.5.1', '--exe', 'x.exe', '--out', 'y.zip', '--json', '--no-verify']), {
    version: '0.5.1',
    exe: 'x.exe',
    out: 'y.zip',
    json: true,
    verify: false,
    help: false,
  });
  assert.deepEqual(parseArgs(['--version=0.5.1', '--exe=x.exe', '--out=y.zip']), {
    version: '0.5.1',
    exe: 'x.exe',
    out: 'y.zip',
    json: false,
    verify: true,
    help: false,
  });
  assert.equal(parseArgs(['--help']).help, true);
  assert.throws(() => parseArgs(['--version']), /--version 需要值/);
  assert.throws(() => parseArgs(['--version', '--json']), /--version 需要值/);
  assert.throws(() => parseArgs(['--nope']), /未知参数/);
});

test('main：版本与 Cargo.toml 不一致时拒绝打包；--help 返回 0（不依赖真实 exe）', () => {
  const chunks = [];
  const code = main(['--version', '99.99.99'], {
    stdout: (text) => chunks.push(text),
    stderr: (text) => chunks.push(text),
  });
  assert.equal(code, 1);
  assert.match(chunks.join('\n'), /与 rust\/app\/Cargo\.toml .* 不一致/);

  const help = [];
  assert.equal(main(['--help'], { stdout: (text) => help.push(text), stderr: () => {} }), 0);
  assert.match(help.join('\n'), /exe-only 发布包构建/);
});
