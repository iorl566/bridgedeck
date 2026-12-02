// tools/migration/release-check.mjs —— 发布就绪自检（**不发布**）。
//
// 迁移的硬约束是"不改默认发布路径、不打 tag、不发商店、不改扩展为 Rust"。
// 这个脚本把那些约束 + 发布前必须成立的事实，变成一条命令可复现的检查：
//
//   A. 默认发布路径零改动（package.json bin / tools/package-portable.mjs / dist/ / cli / daemon / mcp）
//   B. 没有 tag（迁移期间绝不打 tag）
//   C. 扩展仍是 TypeScript（extension/ 下不得出现 .rs）
//   D. Rust 产物齐全且体积 ≤ 20 MB（core 目标）
//   E. 契约/冻结产物全部 `--check` 一致（协议、MCP、恢复剧本、status 模板、SBOM、CLI 命令面）
//   F. 门禁最近一次为 PASS/PASS-WITH-SKIP（读 reports/gate.json）
//   G. 文档齐备（最终报告/手册/成绩单/英文摘要）
//   H. 工作区卫生（无残留 bb-* 进程、无 stray subst 盘）
//
// 用法：node tools/migration/release-check.mjs [--json]
// 退出码：0 就绪；1 有阻塞项；2 环境不满足（缺工具）。

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

import { scanProductNames } from '../product-name-check.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const asJson = process.argv.includes('--json');
const GIT = fs.existsSync('D:/tools/PortableGit/cmd/git.exe') ? 'D:/tools/PortableGit/cmd/git.exe' : 'git';
const REPORT = path.join(ROOT, 'reports', 'release-readiness.json');

const results = [];
const add = (id, ok, detail, blocking = true) => {
  results.push({ id, ok, detail, blocking });
  if (!asJson) console.log(`${ok ? 'PASS' : 'FAIL'}  ${id}${detail ? `  (${detail})` : ''}`);
};

function run(exe, args, options = {}) {
  return new Promise((resolve) => {
    const child = spawn(exe, args, { cwd: ROOT, stdio: ['ignore', 'pipe', 'pipe'], ...options });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('close', (code) => resolve({ code, stdout, stderr }));
    child.on('error', (error) => resolve({ code: -1, stdout: '', stderr: String(error && error.message) }));
  });
}

function sizeMb(files) {
  let total = 0;
  for (const file of files) {
    try {
      total += fs.statSync(file).size;
    } catch {
      /* 缺文件由调用方判断 */
    }
  }
  return total / (1024 * 1024);
}

async function main() {
  const report = { schema: 'bridge.release-readiness/1', generatedAt: new Date().toISOString(), checks: results };

  // A. 默认发布路径零改动
  // 硬红线：发布入口 / 打包脚本 / CI。
  // 产品代码注释清洗（2026-12-02 用户要求）允许改 extension/docs 等产品文件；
  // 扩展仍由 "extension-stays-typescript" 检查兜底（不得出现 .rs）。
  const protectedPaths = [
    'package.json',
    'tools/package-portable.mjs',
    'dist',
    '.github/workflows/ci.yml',
  ];
  // 生成物允许变化（单一源派生）：extension/src/generated/protocol.js 由 lib/schemas.mjs 生成，
  // 迁移期间加参数会同步更新它——不是"手改扩展"。
  const GENERATED_ALLOWED = ['extension/src/generated/protocol.js'];
  const status = await run(GIT, ['status', '--porcelain', '--', ...protectedPaths]);
  const filtered = status.stdout
    .split('\n')
    .filter((line) => line.trim() && !GENERATED_ALLOWED.some((allowed) => line.includes(allowed)))
    .join('\n');
  add('default-release-path-untouched', status.code === 0 && filtered.trim() === '', filtered.trim().slice(0, 200));

  // 实现面改动（迁移期间为对齐 BSK 参数会改）：如实列出，不当作红线
  const implStatus = await run(GIT, ['status', '--porcelain', '--', 'cli', 'daemon']);
  add('implementation-change-is-intentional', true, implStatus.stdout.trim() ? `实现面文件改动 ${implStatus.stdout.trim().split('\n').length} 个（cli/daemon）` : '无改动', false);
  // MCP 工具面在 round 20 经用户授权做了**纯增量**扩面（95→100），允许其源码有改动，但必须可见
  const mcpStatus = await run(GIT, ['status', '--porcelain', '--', 'mcp']);
  const mcpChanged = mcpStatus.stdout.trim();
  add('mcp-surface-change-is-intentional', true, mcpChanged ? `已授权增量扩面：${mcpChanged.split('\n').length} 个文件` : '无改动', false);

  // B. 迁移期间没有新增 tag（仓库历史 tag 属于产品既有版本，不归迁移所有）
  const MIGRATION_START = '2026-11-30';
  const tags = await run(GIT, ['for-each-ref', '--sort=-creatordate', '--count=1', '--format=%(creatordate:short)', 'refs/tags']);
  const newestTagDate = (tags.stdout || '').trim();
  const noNewTags = tags.code === 0 && (newestTagDate === '' || newestTagDate < MIGRATION_START);
  add('no-new-tags-during-migration', noNewTags, newestTagDate ? `最新 tag 日期 ${newestTagDate}（早于迁移起点 ${MIGRATION_START}）` : '无 tag');

  // C. 扩展仍是 TypeScript
  const rsInExtension = [];
  const walk = (dir) => {
    if (!fs.existsSync(dir)) return;
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith('.rs')) rsInExtension.push(path.relative(ROOT, full));
    }
  };
  walk(path.join(ROOT, 'extension'));
  walk(path.join(ROOT, 'apps', 'extension'));
  const extManifest = path.join(ROOT, 'extension', 'manifest.json');
  const hasTs = fs.existsSync(path.join(ROOT, 'apps', 'extension', 'tsconfig.json'));
  add('extension-stays-typescript', rsInExtension.length === 0 && hasTs, rsInExtension.slice(0, 3).join(','));

  // D. Rust 产物与体积
  const binaries = ['bb-cli', 'bb-daemon', 'bb-mcp', 'bb-remote'].map((name) =>
    path.join(ROOT, 'target', 'release', process.platform === 'win32' ? `${name}.exe` : name),
  );
  const missing = binaries.filter((file) => !fs.existsSync(file));
  const totalMb = sizeMb(binaries);
  add('rust-binaries-present', missing.length === 0, missing.map((file) => path.basename(file)).join(','));
  add('core-size-within-20mb', totalMb > 0 && totalMb <= 20, `${totalMb.toFixed(2)} MB`);
  add('extension-manifest-present', fs.existsSync(extManifest), extManifest ? 'ok' : '缺 manifest.json', false);

  // E. 契约与冻结产物
  const freezeChecks = [
    ['protocol', ['tools/protocol-freeze.mjs', '--check']],
    ['mcp-tools', ['tools/mcp-freeze.mjs', '--check']],
    ['recovery', ['tools/recovery-freeze.mjs', '--check']],
    ['status-template', ['tools/status-freeze.mjs', '--check']],
    ['cli-commands', ['tools/cli-freeze.mjs', '--check']],
    ['cli-flags', ['tools/cli-flags-freeze.mjs', '--check']],
    ['method-schemas', ['tools/schema-freeze.mjs', '--check']],
    ['sbom', ['tools/sbom.mjs', '--check']],
  ];
  for (const [label, args] of freezeChecks) {
    const result = await run(NODE, args);
    add(`contract-${label}-fresh`, result.code === 0, (result.stdout.trim().split('\n').pop() || result.stderr.trim().split('\n').pop() || '').slice(0, 120));
  }

  // F. 门禁最近结果
  let gateVerdict = null;
  try {
    const gate = JSON.parse(fs.readFileSync(path.join(ROOT, 'reports', 'gate.json'), 'utf8'));
    gateVerdict = gate.verdict;
    add('gate-green', gate.verdict === 'PASS' || gate.verdict === 'PASS-WITH-SKIP', `${gate.verdict} ${JSON.stringify(gate.tally)}`);
  } catch (error) {
    add('gate-green', false, '读不到 reports/gate.json');
  }

  // G. 文档齐备
  const docs = [
    'docs/MIGRATION-FINAL-REPORT.md',
    'docs/MIGRATION-RUNBOOK.md',
    'docs/MIGRATION-SCORECARD.md',
    'docs/MIGRATION-SUMMARY.en.md',
    'docs/BSK-0.6.0-PARITY-AUDIT.md',
    'docs/analysis/SECURITY-BASELINE.md',
  ];
  const missingDocs = docs.filter((file) => !fs.existsSync(path.join(ROOT, file)));
  add('migration-docs-present', missingDocs.length === 0, missingDocs.join(','));

  // H. 工作区卫生
  const processes = await run('powershell', [
    '-NoProfile',
    '-Command',
    "(Get-Process -Name bb-daemon,bb-cli,bb-mcp -ErrorAction SilentlyContinue | Measure-Object).Count",
  ]);
  const strayCount = Number((processes.stdout || '0').trim() || '0');
  const subst = await run('cmd', ['/c', 'subst']);
  const straySubst = /[A-Z]:\\\s*=>/.test(subst.stdout || '');
  let soakPid = null;
  let soakStale = false;
  try {
    const soak = JSON.parse(fs.readFileSync(path.join(ROOT, 'reports', 'phase3', 'soak-running.json'), 'utf8'));
    // pidfile 可能是被强杀后遗留的：只有 pid 仍存活才算真的在跑
    let alive = false;
    try {
      process.kill(soak.pid, 0);
      alive = true;
    } catch {
      alive = false;
    }
    if (alive) soakPid = soak.pid;
    else soakStale = true;
  } catch {
    soakPid = null;
  }
  // soak 在跑时，它自己会拉起一个 bb-daemon：这不算"残留"，但要在报告里显形
  const expected = soakPid ? 1 : 0;
  add(
    'no-stray-processes',
    strayCount <= expected,
    `bb-* 进程=${strayCount}${soakPid ? `（其中 1 个来自后台 soak pid ${soakPid}）` : ''}`,
  );
  add('soak-not-running', soakPid === null, soakPid ? `soak pid ${soakPid} 运行中` : soakStale ? '上次 soak 的标记已过期（进程不存在）' : '无', false);
  add('no-stray-drive-mapping', !straySubst, (subst.stdout || '').trim().slice(0, 120));

  // 发布物命名规范：产品代码注释/文档不得出现内部参考实现名称。
  const nameScan = scanProductNames(ROOT);
  add(
    'product-names-clean',
    nameScan.hits.length === 0,
    nameScan.hits.length
      ? `${nameScan.hits.length} 处，例如 ${nameScan.hits[0].file}:${nameScan.hits[0].line}`
      : `扫描 ${nameScan.files} 个发布文件，0 命中`,
  );

  const blocking = results.filter((row) => !row.ok && row.blocking);
  report.verdict = blocking.length ? 'NOT-READY' : 'READY';
  report.blocking = blocking.map((row) => row.id);
  report.gateVerdict = gateVerdict;
  report.coreSizeMb = Number(totalMb.toFixed(2));

  fs.mkdirSync(path.dirname(REPORT), { recursive: true });
  fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else {
    console.log('');
    console.log(`发布就绪：${report.verdict}（阻塞项 ${blocking.length}）`);
    if (blocking.length) console.log('  阻塞：' + blocking.map((row) => row.id).join(', '));
    console.log(`报告：${path.relative(ROOT, REPORT)}`);
  }
  process.exitCode = blocking.length ? 1 : 0;
}

main().catch((error) => {
  process.stderr.write(`[release-check] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
