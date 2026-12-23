#!/usr/bin/env node
// tools/check-vendor-leak.mjs —— 发布仓库不得包含参考/对照实现标识。
// 覆盖全部跟踪文本文件（含 tests/tools/protocol/docs/skill/sdk/mcp/extension/cli/daemon/lib 等），
// 不限于会被打包的目录；词表与扫描逻辑在 tools/lib/ 下（base64 词表，门禁源码不含被禁名称）。
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { scanTrackedBrands } from './lib/brand-scan.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

export function scanVendorLeaks(root = ROOT) {
  return scanTrackedBrands(root, { groups: ['reference'] });
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))) {
  const { files, hits } = scanVendorLeaks();
  if (hits.length) {
    console.error('VENDOR LEAK（扫描 ' + files + ' 个文本文件，' + hits.length + ' 处命中）：');
    for (const hit of hits.slice(0, 120)) console.error(`  ${hit.file}:${hit.line} ${hit.term} :: ${hit.text}`);
    process.exitCode = 1;
  } else {
    console.log('vendor leak check: clean（扫描 ' + files + ' 个文本文件）');
  }
}
