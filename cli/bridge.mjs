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
await import('./main.mjs');
