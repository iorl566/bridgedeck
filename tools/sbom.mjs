// tools/sbom.mjs —— 生成 SBOM（CycloneDX 1.5，最小可用子集）。
//
// 为什么需要：计划 Phase 5 / 安全维度的清单里有 **SBOM**，而当前仓库完全没有——
// `docs/analysis/SECURITY-BASELINE.md` 把它列为缺口。SBOM 的价值是"发布物里到底有哪些依赖、
// 哪个版本、什么许可证"，这正是供应链审计（以及客户安全评审）要的东西。
//
// 覆盖范围（如实声明，不夸大）：
//   - Rust 核心：从 `Cargo.lock` 取**全部**包（含传递依赖），这是真正随二进制发布的依赖图；
//   - Node 侧：只取 `package.json` 的**直接依赖声明**（版本是范围、不是解析结果）。
//     npm 侧的完整解析树需要读 pnpm-lock，属后续增强；这里显式标注 `resolved: false`。
//
// 产物：`reports/sbom/cargo.sbom.cdx.json`（确定性输出，便于 `--check` 做漂移门禁）。
//
// 用法：
//   node tools/sbom.mjs              # 生成
//   node tools/sbom.mjs --check      # 漂移门禁（依赖变了但 SBOM 没更新 -> exit 1）
//   node tools/sbom.mjs --json       # 打印到 stdout

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const LOCK_PATH = path.join(ROOT, 'Cargo.lock');
const PKG_PATH = path.join(ROOT, 'package.json');
const OUT = path.join(ROOT, 'reports', 'sbom', 'cargo.sbom.cdx.json');
const SUMMARY = path.join(ROOT, 'reports', 'sbom', 'SUMMARY.md');

const argv = process.argv.slice(2);
const check = argv.includes('--check');
const toStdout = argv.includes('--json');

/** 解析 Cargo.lock（格式稳定：每个 [[package]] 块内 name/version 各一行）。 */
function parseCargoLock(text) {
  const blocks = text.split('[[package]]').slice(1);
  const packages = [];
  for (const block of blocks) {
    const name = /^\s*name\s*=\s*"([^"]+)"/m.exec(block);
    const version = /^\s*version\s*=\s*"([^"]+)"/m.exec(block);
    if (!name || !version) continue;
    const deps = [];
    const depsBlock = /^\s*dependencies\s*=\s*\[([\s\S]*?)\]/m.exec(block);
    if (depsBlock) {
      for (const line of depsBlock[1].split('\n')) {
        const dep = /"([^"]+)"/.exec(line);
        if (dep) deps.push(dep[1]);
      }
    }
    packages.push({ name: name[1], version: version[1], dependencies: deps });
  }
  return packages;
}

/** 工作区自有 crate（名字以 bb- 开头或依赖列表里出现过 workspace 内引用）。 */
function isWorkspacePackage(name, allNames) {
  return name.startsWith('bb-');
}

function buildBom() {
  const lockText = fs.readFileSync(LOCK_PATH, 'utf8');
  const packages = parseCargoLock(lockText);
  const allNames = new Set(packages.map((p) => p.name));

  const components = [];
  for (const pkg of packages) {
    const purl = `pkg:cargo/${pkg.name}@${pkg.version}`;
    const workspaceMember = isWorkspacePackage(pkg.name, allNames);
    components.push({
      type: workspaceMember ? 'application' : 'library',
      'bom-ref': purl,
      name: pkg.name,
      version: pkg.version,
      purl,
      scope: workspaceMember ? 'required' : 'required',
      properties: [
        { name: 'bridge:origin', value: workspaceMember ? 'workspace' : 'crates.io' },
        { name: 'bridge:directDependencies', value: String(pkg.dependencies.length) },
      ],
    });
  }

  // npm 直接依赖（声明范围，不是解析结果）
  const pkg = JSON.parse(fs.readFileSync(PKG_PATH, 'utf8'));
  const npmDeps = { ...(pkg.dependencies || {}) };
  for (const [name, range] of Object.entries(npmDeps)) {
    const purl = `pkg:npm/${name.replace('/', '%2F')}@${range}`;
    components.push({
      type: 'library',
      'bom-ref': purl,
      name,
      version: range,
      purl,
      scope: 'required',
      properties: [
        { name: 'bridge:origin', value: 'npm-declared' },
        { name: 'bridge:resolved', value: 'false' },
        { name: 'bridge:note', value: '仅 package.json 声明范围，未解析具体版本（pnpm-lock 解析属后续增强）' },
      ],
    });
  }

  components.sort((a, b) => (a.purl < b.purl ? -1 : a.purl > b.purl ? 1 : 0));

  const lockSha256 = createHash('sha256').update(lockText).digest('hex');
  const bom = {
    bomFormat: 'CycloneDX',
    specVersion: '1.5',
    version: 1,
    metadata: {
      // 不写 timestamp：SBOM 需要确定性，时间戳会让每次生成都变（时间写进 SUMMARY/CI 日志即可）
      tools: [{ vendor: 'BridgeDeck', name: 'tools/sbom.mjs', version: '1' }],
      component: {
        type: 'application',
        name: 'browser-bridge',
        version: pkg.version,
      },
      properties: [
        { name: 'bridge:cargoLockSha256', value: lockSha256 },
        { name: 'bridge:cargoPackageCount', value: String(packages.length) },
        { name: 'bridge:npmDeclaredCount', value: String(Object.keys(npmDeps).length) },
        { name: 'bridge:generator', value: 'tools/sbom.mjs' },
        { name: 'bridge:scope', value: 'Rust 核心全量依赖 + Node 直接声明依赖' },
      ],
    },
    components,
  };
  return { bom, packages, npmDeps, lockSha256 };
}

function renderSummary({ packages, npmDeps, lockSha256, bom }) {
  const workspace = packages.filter((p) => p.name.startsWith('bb-'));
  const external = packages.filter((p) => !p.name.startsWith('bb-'));
  const lines = [
    '# SBOM 摘要',
    '',
    '> 由 `node tools/sbom.mjs` 生成；完整清单见 `cargo.sbom.cdx.json`。',
    '',
    '| 项 | 值 |',
    '| --- | --- |',
    `| Cargo.lock sha256 | \`${lockSha256}\` |`,
    `| Rust 包总数 | ${packages.length}（工作区 ${workspace.length} + 第三方 ${external.length}） |`,
    `| Node 直接依赖声明 | ${npmDeps.length ?? Object.keys(npmDeps).length} 条 |`,
    `| CycloneDX 组件数 | ${bom.components.length} |`,
    '',
    '## 第三方 Rust 依赖（全部为传递依赖，来自 crates.io）',
    '',
    ...external.sort((a, b) => a.name.localeCompare(b.name)).map((p) => `- ${p.name} ${p.version}`),
    '',
    '## 工作区 crate',
    '',
    ...workspace.sort((a, b) => a.name.localeCompare(b.name)).map((p) => `- ${p.name} ${p.version}`),
    '',
    '## 已知限制（如实声明）',
    '',
    '1. **许可证字段未填**：Cargo.lock 不含许可证信息，要填需要解析每个 crate 的 Cargo.toml（或接入 `cargo metadata`）。',
    '   目前许可证审计由 `deny.toml` 的 allowlist 在 CI 侧兜底。',
    '2. **npm 侧只有声明范围**：完整解析树需要读 `pnpm-lock.yaml`，本轮未做。',
    '3. **不是可复现构建证明**：SBOM 只说明依赖，不说明"同源码产出同二进制"。',
    '',
  ];
  return lines.join('\n');
}

const result = buildBom();
const text = JSON.stringify(result.bom, null, 2) + '\n';
const summaryText = renderSummary(result);

if (check) {
  if (!fs.existsSync(OUT)) {
    console.error(`sbom --check: 缺少 ${path.relative(ROOT, OUT)}，先运行 node tools/sbom.mjs`);
    process.exit(1);
  }
  const current = fs.readFileSync(OUT, 'utf8');
  if (current === text) {
    console.log(`sbom --check: OK  components=${result.bom.components.length} lockSha=${result.lockSha256.slice(0, 16)}…`);
    process.exit(0);
  }
  const a = current.split('\n');
  const b = text.split('\n');
  const at = a.findIndex((line, i) => line !== b[i]);
  console.error(`sbom --check: DRIFT 首个差异行 ${at + 1}`);
  console.error(`  磁盘: ${JSON.stringify(a[at] ?? '<eof>')}`);
  console.error(`  生成: ${JSON.stringify(b[at] ?? '<eof>')}`);
  console.error('  依赖变更后请重新运行 node tools/sbom.mjs 并提交该产物。');
  process.exit(1);
}

if (toStdout) {
  process.stdout.write(text);
} else {
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, text, 'utf8');
  fs.writeFileSync(SUMMARY, summaryText, 'utf8');
  console.log(`sbom: 写入 ${path.relative(ROOT, OUT)}（${Buffer.byteLength(text)} 字节，components=${result.bom.components.length}）`);
  console.log(`sbom: 写入 ${path.relative(ROOT, SUMMARY)}`);
  console.log(`sbom: Cargo.lock sha256=${result.lockSha256.slice(0, 16)}…`);
}
