#!/usr/bin/env node
// tools/release-brand-scan.mjs —— 发布物品牌/第三方名称扫描：
//   默认扫描全部跟踪文本文件；加 `--dist`（或 BB_BRAND_SCAN_DIST=1）时额外解包扫描 dist/ 下已构建发布包。
// 发布工作流在构建产物后应使用 `--dist`；日常/CI 质量门禁默认只扫跟踪源码，不受本地旧产物影响。
// 词表与扫描实现：tools/lib/brand-tokens.mjs、tools/lib/brand-scan.mjs。
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { scanTrackedBrands, scanDistBrands } from './lib/brand-scan.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

export function scanReleaseBrands(root = ROOT, { dist = false } = {}) {
  const tracked = scanTrackedBrands(root, { groups: ['reference', 'thirdParty'] });
  const distResult = dist ? scanDistBrands(root, { groups: ['reference', 'thirdParty'] }) : { archives: 0, hits: [] };
  return { files: tracked.files, archives: distResult.archives, hits: [...tracked.hits, ...distResult.hits] };
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))) {
  const withDist = process.argv.includes('--dist') || process.env.BB_BRAND_SCAN_DIST === '1';
  const result = scanReleaseBrands(ROOT, { dist: withDist });
  if (result.hits.length) {
    console.error(`release brand scan FAILED（${result.hits.length} 处；扫描 ${result.files} 个文本文件 / ${result.archives} 个发布包）`);
    for (const hit of result.hits.slice(0, 80)) console.error(`  ${hit.file}:${hit.line} [${hit.group}] ${hit.term} :: ${hit.text}`);
    process.exit(1);
  }
  console.log(`release brand scan PASS（文本 ${result.files} 个${withDist ? ' / 发布包 ' + result.archives + ' 个' : ''}，无参考/第三方产品名称）`);
}
