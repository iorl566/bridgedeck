#!/usr/bin/env node
// bin/mcp-core.mjs —— `BB_MCP_BIN=node|rust` 实验开关（Phase 2）。
//
// 与 `bin/bridge-core.mjs` 同一思路：**不改** `mcp-config.mjs` 生成的默认 MCP 配置，
// 也不改 `package.json`；想试 Rust MCP 就显式设环境变量。
//
//   BB_MCP_BIN=rust node bin/mcp-core.mjs     # Rust MCP（stdio 协议原样透传）
//   BB_MCP_BIN=node node bin/mcp-core.mjs     # 默认：Node MCP
//
// 关键点：MCP 是 stdio 协议，启动器必须把 stdin/stdout 原样交给子进程（stdio: 'inherit'），
// 自己**不能**往 stdout 写任何东西（一个字节都会污染 JSON-RPC 流）。
// 因此本文件的诊断信息只走 stderr。
//
// 退出码：透传子进程退出码；启动器自身错误（二进制缺失/取值非法）用 127。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const NODE_MCP = path.join(ROOT, 'mcp', 'server.mjs');
const RUST_MCP = process.env.BB_RUST_MCP_BIN
  ? path.resolve(process.env.BB_RUST_MCP_BIN)
  : path.join(ROOT, 'target', 'release', process.platform === 'win32' ? 'bb-mcp.exe' : 'bb-mcp');

const raw = (process.env.BB_MCP_BIN || 'node').trim().toLowerCase();

function fail(message) {
  process.stderr.write(`mcp-core: ${message}\n`);
  process.exit(127);
}

let command;
let args;
if (raw === 'node') {
  command = process.execPath;
  args = [NODE_MCP, ...process.argv.slice(2)];
} else if (raw === 'rust') {
  if (!fs.existsSync(RUST_MCP)) {
    fail(
      `BB_MCP_BIN=rust 但找不到 Rust MCP 二进制：${path.relative(ROOT, RUST_MCP)}\n` +
        '  先构建 cargo build --release -p bb-mcp（或用 ci/rust/local-gate.ps1），或设置 BB_RUST_MCP_BIN。',
    );
  }
  command = RUST_MCP;
  args = process.argv.slice(2);
} else {
  fail(`BB_MCP_BIN 只接受 node 或 rust，收到 "${process.env.BB_MCP_BIN}"`);
}

// stdio: 'inherit' —— stdin/stdout 直通，保证 JSON-RPC 流不被启动器污染。
const child = spawn(command, args, { stdio: 'inherit', cwd: process.cwd() });
child.on('error', (error) => fail(`启动失败：${error.message}`));
child.on('close', (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 1 : code);
});
