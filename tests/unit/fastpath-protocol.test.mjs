// tests/unit/fastpath-protocol.test.mjs —— status 快路径的协议版本闸门：
// 1) bridge.mjs 的 FASTPATH_PROTOCOL_MAJOR 必须与 protocol/manifest.json 的 protocolCurrent 主版本一致；
// 2) 快路径必须真的用该常量拦截跨主版本的陈旧 daemon.json（源码守护）；
// 3) 缺失 protocol 的旧 daemon.json 必须按兼容处理（不能把老 daemon 直接判死）。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SOURCE = fs.readFileSync(path.join(ROOT, 'cli', 'bridge.mjs'), 'utf8');
const MANIFEST = JSON.parse(fs.readFileSync(path.join(ROOT, 'protocol', 'manifest.json'), 'utf8'));

function fastpathMajor() {
  const match = /const FASTPATH_PROTOCOL_MAJOR = (\d+);/.exec(SOURCE);
  assert.ok(match, 'bridge.mjs 缺少 FASTPATH_PROTOCOL_MAJOR 常量');
  return Number(match[1]);
}

test('快路径协议主版本与 protocol/manifest.json 一致（防漂移）', () => {
  const currentMajor = Number(String(MANIFEST.protocolCurrent).split('.')[0]);
  assert.equal(fastpathMajor(), currentMajor, 'FASTPATH_PROTOCOL_MAJOR 必须跟 protocolCurrent 主版本同步');
});

test('快路径真的用该常量拦截跨主版本缓存', () => {
  assert.match(SOURCE, /major !== FASTPATH_PROTOCOL_MAJOR/, '缺少跨主版本判定');
  assert.match(SOURCE, /return null;/, '不兼容时必须回退 main.mjs（返回 null）');
  // 判定必须在读 daemon.json 之后、发 RPC 之前：源码顺序守护。
  const readIndex = SOURCE.indexOf('readFileSync(path.join(home');
  const guardIndex = SOURCE.indexOf('major !== FASTPATH_PROTOCOL_MAJOR');
  const rpcIndex = SOURCE.indexOf("method: 'status'");
  assert.ok(readIndex >= 0 && guardIndex > readIndex, '协议闸门必须在读取 daemon.json 之后');
  assert.ok(rpcIndex > guardIndex, '协议闸门必须在发起 RPC 之前');
});

test('缺失 protocol 的旧 daemon.json 按兼容处理', () => {
  assert.match(SOURCE, /info\.protocol === undefined \|\| info\.protocol === null \? '' : String\(info\.protocol\)/, '缺失 protocol 必须归一为空串');
  assert.match(SOURCE, /if \(protocol\) \{/, '只有存在 protocol 时才做跨主版本判定');
});
