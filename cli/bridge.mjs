#!/usr/bin/env node
// CLI 入口快路径：--version 不加载主模块；其余命令动态导入 main.mjs。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const args = process.argv.slice(2);
const isVersionArg = (arg) => ['--version', '-v', 'version'].includes(arg);
if (args.length >= 1 && isVersionArg(args[0]) && args.every((arg) => isVersionArg(arg) || arg === '--json' || arg === '--quiet')) {
  const version = JSON.parse(fs.readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'package.json'), 'utf8')).version;
  if (args.includes('--json')) process.stdout.write(JSON.stringify({ ok: true, result: { version } }) + '\n');
  else process.stdout.write(version + '\n');
  process.exit(0);
}

async function fastStatus(args) {
  if (args[0] !== 'status' || !args.includes('--json')) return false;
  if (!args.slice(1).every((arg) => ['--json', '--quiet'].includes(arg))) return false;
  const home = process.env.BB_HOME || path.join(process.env.USERPROFILE || process.env.HOME || '', '.browser-bridge');
  let info = null;
  try { info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')); } catch { return false; }
  if (!info || !info.port || !info.token) return false;
  try {
    const response = await fetch('http://127.0.0.1:' + info.port + '/rpc', {
      method: 'POST',
      headers: { 'content-type': 'application/json', 'x-bridge-token': info.token },
      body: JSON.stringify({ method: 'status', params: {} }),
      signal: AbortSignal.timeout(5000),
    });
    const body = await response.json();
    if (!response.ok || !body || body.ok !== true) return false;
    process.stdout.write(JSON.stringify({ ok: true, result: body.result }) + '\n');
    return true;
  } catch { return false; }
}

if (!(await fastStatus(args))) await import('./main.mjs');
