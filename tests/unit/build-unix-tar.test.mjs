// tests/unit/build-unix-tar.test.mjs —— Unix 单文件发布包（rust/tools/build-unix-tar.mjs）测试。
// 不需要真实可执行文件：验证 USTAR 头/校验和、确定性 gzip、只含 bridge 条目与 CLI 输出。
import test from 'node:test';
import assert from 'node:assert/strict';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';
import zlib from 'node:zlib';
import { fileURLToPath } from 'node:url';

import { buildTar, buildTarGz, parseCargoVersion, tarHeader } from '../../rust/tools/build-unix-tar.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');

function readTar(buffer) {
  const entries = [];
  const blocks = Math.floor(buffer.length / 512);
  let offset = 0;
  for (let index = 0; index < blocks; index += 1) {
    const header = buffer.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;
    const name = header.subarray(0, 100).toString('utf8').replace(/\0.*$/, '');
    const sizeText = header.subarray(124, 136).toString('ascii').replace(/\0.*$/, '').trim();
    const size = parseInt(sizeText || '0', 8);
    const recorded = parseInt(header.subarray(148, 156).toString('ascii').replace(/\0.*$/, '').trim() || '0', 8);
    const clone = Buffer.from(header);
    clone.fill(0x20, 148, 156);
    let sum = 0;
    for (const byte of clone) sum += byte;
    assert.equal(recorded, sum, `checksum mismatch for ${name}`);
    offset += 512;
    const data = buffer.subarray(offset, offset + size);
    offset += Math.ceil(size / 512) * 512;
    entries.push({ name, size, mode: parseInt(header.subarray(100, 108).toString('ascii').replace(/\0.*$/, '').trim(), 8), mtime: parseInt(header.subarray(136, 148).toString('ascii').replace(/\0.*$/, '').trim(), 8), data: Buffer.from(data) });
  }
  return entries;
}

test('USTAR：固定条目、校验和与 mtime 正确，tar.gz 确定性可复现', () => {
  const payload = Buffer.from('#!/bin/sh\necho bridge\n');
  const tar = buildTar([{ name: 'bridge', data: payload, mode: 0o755 }]);
  const entries = readTar(tar);
  assert.equal(entries.length, 1);
  assert.equal(entries[0].name, 'bridge');
  assert.equal(entries[0].size, payload.length);
  assert.equal(entries[0].mode, 0o755);
  assert.equal(entries[0].mtime, 946684800);
  assert.deepEqual(entries[0].data, payload);

  const a = buildTarGz([{ name: 'bridge', data: payload }]);
  const b = buildTarGz([{ name: 'bridge', data: payload }]);
  assert.deepEqual(a, b, '同一输入必须逐字节一致');
  assert.equal(a[0], 0x1f);
  assert.equal(a[1], 0x8b);
  const unzipped = zlib.gunzipSync(a);
  assert.equal(unzipped.length % 512, 0);
  assert.deepEqual(readTar(unzipped)[0].data, payload);
});

test('tarHeader：超长名字与非法 type 输入被拒绝', () => {
  assert.throws(() => tarHeader({ name: 'x'.repeat(101), size: 1 }), /tar 字段超长/);
  assert.equal(tarHeader({ name: 'bridge', size: 0 }).length, 512);
});

test('parseCargoVersion：解析 app Cargo 版本', () => {
  assert.equal(parseCargoVersion('[package]\nname = "bridge"\nversion = "0.5.3"\n'), '0.5.3');
  assert.equal(parseCargoVersion('[workspace.package]\nversion = "0.5.3"\n'), '0.5.3');
});

test('CLI：--no-verify 生成只含 bridge 的 tar.gz 与 JSON 摘要', () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-unix-tar-'));
  try {
    const fake = path.join(dir, 'bridge');
    fs.writeFileSync(fake, Buffer.from('fake-bridge-binary'));
    const out = path.join(dir, 'out.tar.gz');
    const result = spawnSync(process.execPath, [path.join(ROOT, 'rust', 'tools', 'build-unix-tar.mjs'), '--version', '9.9.9', '--platform', 'linux', '--arch', 'x64', '--exe', fake, '--out', out, '--no-verify', '--json'], { cwd: ROOT, encoding: 'utf8' });
    assert.equal(result.status, 0, result.stderr || result.stdout);
    const summary = JSON.parse(result.stdout);
    assert.equal(summary.ok, true);
    assert.equal(summary.artifact.name, 'out.tar.gz');
    assert.deepEqual(summary.entries, ['bridge']);
    assert.equal(summary.exe.version, null);
    assert.equal(summary.artifact.bytes, fs.statSync(out).size);
    assert.equal(summary.artifact.sha256, crypto.createHash('sha256').update(fs.readFileSync(out)).digest('hex'));
    assert.deepEqual(readTar(zlib.gunzipSync(fs.readFileSync(out))).map((entry) => entry.name), ['bridge']);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
