// tools/migration/real-extension-e2e.mjs —— 真实 Edge + 0.4.5 产品扩展 的端到端验收封装。
//
// 直接复用仓库既有 `tools/e2e.mjs`（真实 Edge + 真实扩展 + 真实 daemon/CLI，222 项），
// 把控制台结果落成可审计证据：
//   reports/phase3/real-extension-e2e.json   结论（verdict/passed/total/命令/时间）
//   reports/phase3/real-extension-e2e.log    完整输出
//
// 用法：node tools/migration/real-extension-e2e.mjs [--browser edge] [--keep]
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const args = process.argv.slice(2);
const browser = (() => {
  const i = args.indexOf('--browser');
  return i >= 0 && args[i + 1] ? args[i + 1] : 'edge';
})();
const keep = args.includes('--keep');
const extDirArg = (() => {
  const i = args.indexOf('--ext-dir');
  return i >= 0 && args[i + 1] ? args[i + 1] : null;
})();
const outDir = path.join(ROOT, 'reports', 'phase3');
fs.mkdirSync(outDir, { recursive: true });
const isTs = Boolean(extDirArg && extDirArg.includes('apps/extension'));
const logPath = path.join(outDir, isTs ? 'real-extension-ts-e2e.log' : 'real-extension-e2e.log');
const jsonPath = path.join(outDir, isTs ? 'real-extension-ts-e2e.json' : 'real-extension-e2e.json');

const child = spawn(process.execPath, [path.join(ROOT, 'tools', 'e2e.mjs'), '--browser', browser, ...(keep ? ['--keep'] : []), ...(extDirArg ? ['--ext-dir', extDirArg] : [])], {
  cwd: ROOT,
  windowsHide: false,
  stdio: ['ignore', 'pipe', 'pipe'],
});
let output = '';
child.stdout.on('data', (chunk) => { output += String(chunk); });
child.stderr.on('data', (chunk) => { output += String(chunk); });

child.on('close', (code) => {
  fs.writeFileSync(logPath, output, 'utf8');
  const match = /结果：(\d+)\/(\d+) 通过，(\d+) 跳过，(\d+) 失败/.exec(output);
  const passed = match ? Number(match[1]) : 0;
  const total = match ? Number(match[2]) : 0;
  const skipped = match ? Number(match[3]) : 0;
  const failed = match ? Number(match[4]) : 0;
  const verdict = code === 0 && failed === 0 && total > 0 ? 'PASS' : (match ? 'FAIL' : 'SKIP');
  const report = {
    schema: 'bridge.real-extension-e2e/1',
    verdict,
    browser,
    passed,
    total,
    skipped,
    failed,
    exitCode: code,
    capturedAt: new Date().toISOString(),
    extensionKind: isTs ? 'ts' : 'product-0.4.5',
  extDir: extDirArg || 'extension',
  command: `node tools/e2e.mjs --browser ${browser}${extDirArg ? ` --ext-dir ${extDirArg}` : ''}`,
    log: path.relative(ROOT, logPath).split(path.sep).join('/'),
    note: '真实 Edge + 0.4.5 产品扩展（extension/）+ 真实 daemon/CLI；TS 扩展产物（apps/extension）另需单独验证',
  };
  fs.writeFileSync(jsonPath, JSON.stringify(report, null, 2), 'utf8');
  console.log(JSON.stringify(report, null, 1));
  process.exit(verdict === 'PASS' ? 0 : 1);
});
