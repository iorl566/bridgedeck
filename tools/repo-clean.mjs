// tools/repo-clean.mjs —— GitHub 仓库卫生检查（仓库根只留产品与用户文档）。
// 用法：
//   node tools/repo-clean.mjs             # 摘要
//   node tools/repo-clean.mjs --check     # 有应移除的文件即失败（可接 CI）
//   node tools/repo-clean.mjs --list      # 逐条列出
//   node tools/repo-clean.mjs --simulate  # 模拟“移除后”剩余命中（应为 0）
//   node tools/repo-clean.mjs --apply     # 有 git 时直接 git rm --cached；否则生成命令文件
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const ROOT = path.resolve(import.meta.dirname, '..');
const CHECK = process.argv.includes('--check');
const LIST = process.argv.includes('--list');
const SIMULATE = process.argv.includes('--simulate');
const APPLY = process.argv.includes('--apply');

/** 解析 .git 目录：普通检出为目录；linked worktree 的 .git 是 `gitdir: <path>` 文件。 */
export function resolveGitDir(root = ROOT) {
  const dotGit = path.join(root, '.git');
  let stat;
  try { stat = fs.statSync(dotGit); } catch { return null; }
  if (stat.isDirectory()) return dotGit;
  if (!stat.isFile()) return null;
  try {
    const match = /^gitdir:\s*(.+?)\s*$/m.exec(fs.readFileSync(dotGit, 'utf8'));
    if (!match) return null;
    return path.resolve(root, match[1]);
  } catch {
    return null;
  }
}

/** 解析 .git/index（v2/v3）取被跟踪路径；没有 git 二进制时也能工作。 */
export function readGitIndex(root = ROOT) {
  const gitDir = resolveGitDir(root);
  if (!gitDir) return null;
  const file = path.join(gitDir, 'index');
  if (!fs.existsSync(file)) return null;
  const buf = fs.readFileSync(file);
  if (buf.subarray(0, 4).toString('ascii') !== 'DIRC') throw new Error('不是 git index');
  const version = buf.readUInt32BE(4);
  if (version !== 2 && version !== 3) throw new Error('不支持的 index 版本 ' + version);
  const count = buf.readUInt32BE(8);
  const paths = [];
  let off = 12;
  for (let i = 0; i < count; i += 1) {
    const start = off;
    off = start + 62;
    const end = buf.indexOf(0, off);
    if (end < 0) break;
    paths.push(buf.subarray(off, end).toString('utf8'));
    off = start + Math.ceil((end - start + 1) / 8) * 8;
  }
  return { version, count, paths };
}

const DOC_INTERNAL = [
  /^docs\/.*-ALIGNMENT.*\.md$/,
  /^docs\/.*-PARITY.*\.md$/,
  /^docs\/.*-AUDIT.*\.md$/,
  /^docs\/MIGRATION.*\.md$/,
  /^docs\/PHASE\d.*\.md$/,
  /^docs\/RUST-MIGRATION.*\.md$/,
  /^docs\/SOAK-.*\.md$/,
  /^docs\/PERF-.*\.md$/,
  /^docs\/PERFORMANCE-.*\.md$/,
  /^docs\/BENCHMARKS\.md$/,
  /^docs\/FUNCTION-MATRIX\.md$/,
  /^docs\/MCP-PARAM-.*\.md$/,
  /^docs\/MCP-SURFACE\.md$/,
  /^docs\/REAL-SITE-REGRESSION\.md$/,
  /^docs\/R\d+-REPORT\.md$/,
  /^docs\/OVERLAY-UI-REDESIGN\.md$/,
  /^docs\/.*GAPS.*\.md$/,
  /^docs\/DECISIONS.*\.md$/,
  /^docs\/R\d+-DECISIONS\.md$/,
  /^docs\/.*-VS-.*\.md$/i,
  /^docs\/.*COMPARISON.*\.md$/i,
  /^docs\/.*-STUDY.*\.md$/i,
];

// docs/assets 只保留 README / 安装页 / 文档实际引用的图；过程截图与第三方站点截图不入库。
const DOC_ASSET_ALLOWLIST = new Set([
  'docs/assets/readme-banner.png',
  'docs/assets/demo.gif',
  'docs/assets/bridge-icon.png',
  'docs/assets/trace-viewer.png',
]);

/** 仓库卫生规则：命中的被跟踪路径应当从 Git 移除（保留磁盘文件）。分两档，便于分步清理。 */
export const JUNK_RULES = [
  // —— 产品与用户文档之外的过程材料（Tier 1）——
  { id: 'reports', tier: 'internal', test: (p) => /^reports\//.test(p), why: '门禁/性能实测产物' },
  { id: 'analysis', tier: 'internal', test: (p) => /^docs\/analysis\//.test(p), why: '内部分析材料' },
  { id: 'design-assets', tier: 'internal', test: (p) => /^docs\/assets\/overlay-ui\//.test(p), why: 'UI 改造过程截图' },
  { id: 'doc-internal', tier: 'internal', test: (p) => DOC_INTERNAL.some((re) => re.test(p)), why: '阶段/迁移/对比报告' },
  { id: 'protocol-snapshot', tier: 'internal', test: (p) => /^protocol\/internal-/.test(p), why: '内部协议快照/迁移元数据' },
  { id: 'doc-assets', tier: 'internal', test: (p) => /^docs\/assets\//.test(p) && !DOC_ASSET_ALLOWLIST.has(p), why: '未引用/过程截图（只保留实际引用的图）' },
  // —— 旧版镜像与遗留栈（Tier 2）——
  { id: 'legacy-apps', tier: 'legacy', test: (p) => /^apps\//.test(p), why: '旧版 TS 扩展遗留栈' },
  { id: 'legacy-crates', tier: 'legacy', test: (p) => /^crates\//.test(p), why: '旧版遗留栈' },
  { id: 'legacy-packages', tier: 'legacy', test: (p) => /^packages\//.test(p), why: '旧版共享包' },
  { id: 'legacy-cargo', tier: 'legacy', test: (p) => /^\.cargo\//.test(p) || /^(Cargo\.(toml|lock)|rust-toolchain\.toml|rustfmt\.toml|clippy\.toml|deny\.toml)$/.test(p), why: '旧版工作区配置' },
  { id: 'legacy-pnpm', tier: 'legacy', test: (p) => /^pnpm-lock\.yaml$/.test(p), why: 'TS 工作区锁文件' },
  { id: 'legacy-ci', tier: 'legacy', test: (p) => /^ci\/rust\//.test(p) || /^\.github\/workflows\/rust-ci\.yml$/.test(p), why: '旧版 CI' },
  { id: 'legacy-migration', tier: 'legacy', test: (p) => /^tools\/migration\//.test(p), why: '迁移审计工具（本地保留）' },
  { id: 'legacy-rust-pkg', tier: 'legacy', test: (p) => /^tools\/package-rust\.(mjs|ps1)$/.test(p), why: '旧单文件打包工具（当前产品不再使用）' },
  // —— 通用临时产物 ——
  { id: 'root-tmp', tier: 'internal', test: (p) => /^\.tmp[-.]/.test(p), why: '根目录临时脚本/日志/输出' },
  { id: 'archive', tier: 'internal', test: (p) => /^(compare|ref)-.*\.(zip|tar\.gz)$/i.test(p), why: '本地对比/安装包（可重新下载）' },
  { id: 'any-log', tier: 'internal', test: (p) => /\.log$/i.test(p), why: '运行日志' },
  { id: 'ref', tier: 'internal', test: (p) => /^(\.ref|ref)\//.test(p), why: '参考源码/逆向产物' },
  { id: 'phase-backups', tier: 'internal', test: (p) => /^\.tmp\/|^\.tmp$/i.test(p), why: '阶段回退快照' },
  { id: 'target', tier: 'internal', test: (p) => /(^|\/)target\//.test(p) || /^\.toolchains\//.test(p), why: '旧版工具链产物' },
  { id: 'node-modules', tier: 'internal', test: (p) => /(^|\/)node_modules\//.test(p) && !/^vendor\/quickjs\/node_modules\/@jitl\//.test(p), why: '依赖目录（vendor 例外保留）' },
  { id: 'dist', tier: 'internal', test: (p) => /(^|\/)dist\//.test(p) && !/^vendor\/quickjs\//.test(p), why: '构建产物' },
];

export function classify(paths, { tier = 'all' } = {}) {
  const hits = [];
  for (const p of paths) {
    for (const rule of JUNK_RULES) {
      if (tier !== 'all' && rule.tier !== tier) continue;
      if (rule.test(p)) { hits.push({ path: p, rule: rule.id, tier: rule.tier, why: rule.why }); break; }
    }
  }
  return hits;
}

export function publishWhitelist(root = ROOT) {
  const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf8'));
  return { files: Array.isArray(pkg.files) ? pkg.files : null, private: pkg.private === true };
}

function git(args) {
  return spawnSync('git', args, { cwd: ROOT, encoding: 'utf8', windowsHide: true });
}

function main() {
  const index = readGitIndex();
  const paths = index ? index.paths : [];
  const hits = classify(paths);
  const internal = hits.filter((h) => h.tier === 'internal');
  const legacy = hits.filter((h) => h.tier === 'legacy');
  const top = new Map();
  for (const p of paths) {
    const dir = p.includes('/') ? p.split('/')[0] : '(root)';
    top.set(dir, (top.get(dir) || 0) + 1);
  }
  console.log('跟踪文件数：' + paths.length + '（index v' + (index && index.version) + '）');
  console.log('顶层分布：' + [...top.entries()].sort((a, b) => b[1] - a[1]).map(([d, n]) => d + '=' + n).join(' '));
  console.log('应移除：共 ' + hits.length + '（过程材料 ' + internal.length + ' / 旧架构目录 ' + legacy.length + '）');

  const groups = [
    ['过程材料（Tier 1，建议立即清理）', internal],
    ['旧架构目录（Tier 2，当前产品不再使用）', legacy],
  ];
  for (const [label, list] of groups) {
    if (!list.length) continue;
    console.log('\n' + label + '：' + list.length);
    const byRule = new Map();
    for (const hit of list) byRule.set(hit.rule, (byRule.get(hit.rule) || 0) + 1);
    for (const [rule, n] of [...byRule.entries()].sort((a, b) => b[1] - a[1])) {
      console.log('  - ' + rule + ': ' + n + '（' + (JUNK_RULES.find((r) => r.id === rule)?.why || '') + '）');
    }
  }

  if (LIST) {
    console.log('\n明细：');
    for (const hit of hits) console.log('  ' + hit.tier + '\t' + hit.rule + '\t' + hit.path);
  }

  if (SIMULATE) {
    const clean = paths.filter((p) => !hits.some((h) => h.path === p));
    const left = classify(clean);
    console.log('\n模拟移除后：跟踪 ' + clean.length + ' 个，剩余命中 ' + left.length);
    for (const hit of left.slice(0, 20)) console.log('  !! ' + hit.path);
  }

  const published = publishWhitelist();
  const publishOk = Boolean(published.files || published.private);
  console.log('\n发布内容：' + (published.private ? 'package.json private=true（不发 npm；发行包由 package-portable/各 release workflow 显式打包）' : (published.files ? 'files 白名单：' + published.files.join(', ') : '缺失 files 且非 private（npm pack 会带上未忽略的一切）')));

  if (APPLY) {
    const probe = git(['--version']);
    if (probe.status === 0) {
      for (const [label, list] of groups) {
        if (!list.length) continue;
        const r = git(['rm', '-r', '--cached', '--quiet', '--', ...list.map((h) => h.path)]);
        console.log((r.status === 0 ? '已移除（保留磁盘）：' : '移除失败：') + label);
        if (r.status !== 0) console.log(r.stderr);
      }
    } else {
      const cmds = groups.filter(([, l]) => l.length).map(([label, list]) => '# ' + label + '\ngit rm -r --cached --quiet -- ' + list.map((h) => JSON.stringify(h.path)).join(' ')).join('\n\n');
      const out = path.join(ROOT, 'repo-clean-commands.txt');
      fs.writeFileSync(out, cmds + '\n');
      console.log('\n未找到 git 可执行文件；已生成 ' + out + '（在装有 git 的机器上执行即可，磁盘文件保留）');
    }
  }

  if (CHECK) {
    const bad = hits.length > 0 || !publishOk;
    console.log(bad ? '\nREPO-CLEAN: FAIL' : '\nREPO-CLEAN: OK');
    process.exit(bad ? 1 : 0);
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(import.meta.filename)) main();
