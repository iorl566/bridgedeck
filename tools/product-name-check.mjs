#!/usr/bin/env node
// tools/product-name-check.mjs —— 仓库命名与内部引用检查：跟踪文本文件不得出现内部对照名称、第三方产品名称、过程引用与内部任务编号。
// 词表与扫描实现分别在同目录 lib/brand-tokens.mjs、lib/brand-scan.mjs（词表 base64 存储，门禁源码不含被禁名称）。
// 范围：git 跟踪的文本文件（排除 vendor 运行时目录与本地 docs/analysis/）；第三方产品名组额外跳过 translation/。
// 用法：node tools/product-name-check.mjs [--json]
// 退出码：0 干净；1 有命中。
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { scanTrackedBrands } from './lib/brand-scan.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

export function scanProductNames(root = ROOT) {
  const { files, hits } = scanTrackedBrands(root, { groups: ['reference', 'thirdParty', 'process'] });
  return { files, hits };
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))) {
  const asJson = process.argv.includes('--json');
  const result = scanProductNames();
  if (asJson) {
    process.stdout.write(JSON.stringify(result, null, 2) + '\n');
  } else if (result.hits.length === 0) {
    console.log(`product-name-check: OK（扫描 ${result.files} 个文本文件，0 命中）`);
  } else {
    console.log(`product-name-check: FAIL（${result.hits.length} 处命中）`);
    for (const hit of result.hits.slice(0, 120)) console.log(`  ${hit.file}:${hit.line} [${hit.group}] ${hit.term}  ${hit.text}`);
  }
  process.exitCode = result.hits.length ? 1 : 0;
}
