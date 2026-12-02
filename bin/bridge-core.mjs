#!/usr/bin/env node
// bin/bridge-core.mjs —— `BB_CORE=node|rust` 实验开关（Phase 1）。
//
// 为什么单独做一个启动器，而不是改 `cli/bridge.mjs`：
//   上游计划 §Phase 1 的回退要求是「发布包 bin 仍指回 Node；bridge-rs 仅实验」。
//   所以在 Phase 1 收口前**不动默认入口**，把选择权放在一个显式的实验启动器里：
//
//     BB_CORE=rust node bin/bridge-core.mjs status --json
//     BB_CORE=node node bin/bridge-core.mjs status --json   # 默认
//
// 未设置 BB_CORE 时默认走 node（保持现状，避免任何隐式行为变化）。
//
// 退出码：透传被选中实现的退出码；启动器自身的错误（二进制缺失/未知取值）用 127，
// 与「命令执行失败」区分开，避免被误读成 CLI 的业务失败。
//
// 注意：本文件**不**改变 package.json 的 bin 映射，也不改变任何发布产物路径。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const NODE_CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const RUST_CLI = process.env.BB_RUST_BIN
  ? path.resolve(process.env.BB_RUST_BIN)
  : path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-cli.exe' : 'bb-cli');

const raw = (process.env.BB_CORE || 'node').trim().toLowerCase();
const argv = process.argv.slice(2);

function fail(message) {
  process.stderr.write(`bridge-core: ${message}\n`);
  process.exit(127);
}

let command;
let args;
let label;
if (raw === 'node') {
  command = process.execPath;
  args = [NODE_CLI, ...argv];
  label = 'node';
} else if (raw === 'rust') {
  if (!fs.existsSync(RUST_CLI)) {
    fail(
      `BB_CORE=rust 但找不到 Rust 二进制：${path.relative(ROOT, RUST_CLI)}\n` +
        '  先构建：cmd /c "subst Q: <repo>" 然后 cargo build --release -p bb-cli（或用 ci/rust/local-gate.ps1），\n' +
        '  或设置 BB_RUST_BIN 指向已有二进制。',
    );
  }
  command = RUST_CLI;
  args = argv;
  label = 'rust';
} else {
  fail(`BB_CORE 只接受 node 或 rust，收到 "${process.env.BB_CORE}"`);
}

const child = spawn(command, args, { stdio: 'inherit', cwd: process.cwd() });
child.on('error', (error) => fail(`启动 ${label} 失败：${error.message}`));
child.on('close', (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 1 : code);
});
