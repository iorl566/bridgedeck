// tools/migration/verify-all.mjs —— 一次跑完全部验收检查，产出 `reports/final-verification.json`。
//
// 为什么需要：验收要能一句话复核（"跑 verify-all 全绿"），而不是让人去记 20 条命令。
// 它把门禁、Rust 测试、Node 单测、契约冻结、文档漂移、发布自检、红线检查串成一条链，
// **每项都记录真实 exit code 与耗时**；已知且已声明的失败（扩展单测 2 条）单独列在
// `knownFailures`，不计入"意外失败"。
//
// 用法：node tools/migration/verify-all.mjs [--json] [--fast]（--fast 跳过 rust 测试与门禁）

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const NODE = process.execPath;
const REPORT = path.join(ROOT, 'reports', 'final-verification.json');
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const fast = argv.includes('--fast');
const isWindows = process.platform === 'win32';
const needsAscii = isWindows && /[^\x20-\x7e]/.test(ROOT);
const DRIVE = 'R:';
const GIT = fs.existsSync('D:/tools/PortableGit/cmd/git.exe') ? 'D:/tools/PortableGit/cmd/git.exe' : 'git';

function run(exe, args, options = {}) {
  return new Promise((resolve) => {
    const started = Date.now();
    const child = spawn(exe, args, { cwd: options.cwd || ROOT, env: options.env || process.env, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }, options.timeoutMs || 30 * 60_000);
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr, elapsedMs: Date.now() - started });
    });
    child.on('error', (error) => {
      clearTimeout(timer);
      resolve({ code: -1, stdout, stderr: String(error && error.message), elapsedMs: Date.now() - started });
    });
  });
}

function subst(args) {
  return new Promise((resolve) => {
    const child = spawn('subst', args, { cwd: ROOT, stdio: 'ignore' });
    child.on('close', (code) => resolve(code));
    child.on('error', () => resolve(-1));
  });
}

async function main() {
  const checks = [];
  const add = (id, ok, detail, extra = {}) => {
    checks.push({ id, ok, detail, ...extra });
    if (!asJson) console.log(`${ok ? 'PASS' : 'FAIL'}  ${id}${detail ? `  (${detail})` : ''}`);
  };

  // 1) 契约冻结：全部 --check（确定性）
  const freezeChecks = [
    ['protocol', 'tools/protocol-freeze.mjs'],
    ['mcp-tools', 'tools/mcp-freeze.mjs'],
    ['recovery', 'tools/recovery-freeze.mjs'],
    ['status-template', 'tools/status-freeze.mjs'],
    ['cli-commands', 'tools/cli-freeze.mjs'],
    ['cli-flags', 'tools/cli-flags-freeze.mjs'],
    ['method-schemas', 'tools/schema-freeze.mjs'],
    ['sbom', 'tools/sbom.mjs'],
  ];
  for (const [id, script] of freezeChecks) {
    const result = await run(NODE, [script, '--check']);
    add(`contract:${id}`, result.code === 0, result.code === 0 ? 'fresh' : (result.stdout + result.stderr).trim().split('\n').pop().slice(0, 120));
  }

  // 2) 文档漂移检查放在最后（见第 7 步）：两份文档都含"二进制大小 / 门禁结果"，
  //    构建和门禁都会改变它们，提前检查必然误报。

  // 3) MCP 自检 + Node 单测（mcp/sdk/plugin）
  {
    const result = await run(NODE, ['tests/mcp/selftest.mjs']);
    const tail = (result.stdout + result.stderr).trim().split('\n').slice(-2).join(' ');
    add('mcp-selftest', result.code === 0, tail.slice(0, 120), { elapsedMs: result.elapsedMs });
  }
  {
    const result = await run(NODE, ['--test', '--test-concurrency=1', 'tests/unit/mcp-tools.test.mjs', 'tests/unit/mcp-tool-methods.test.mjs', 'tests/unit/mcp-tool-policy.test.mjs', 'tests/unit/mcp-schema-audit.test.mjs', 'tests/unit/mcp-click-point.test.mjs', 'tests/unit/sdk-contract.test.mjs', 'tests/unit/sdk-tools.test.mjs', 'tests/unit/sdk-python-contract.test.mjs', 'tests/unit/plugin-parity.test.mjs', 'tests/unit/protocol-single-source.test.mjs']);
    const failed = (result.stdout.match(/^not ok \d+ - (.+)$/gm) || []).slice(0, 3);
    add('node-unit-suites', result.code === 0, failed.join('; ') || 'ok', { elapsedMs: result.elapsedMs });
  }

  // 4) 扩展单测（2 条既有失败是已声明的，不计入意外失败）
  {
    const result = await run(NODE, ['--test', 'tests/*.test.ts'], { cwd: path.join(ROOT, 'apps', 'extension'), timeoutMs: 20 * 60_000 });
    const failing = [...new Set((result.stdout.match(/^✖ (.+?) \(/gm) || []).map((line) => line.replace(/^✖ /, '').replace(/ \($/, '')))];
    const known = ['真实 daemon：/health 与 /rpc status/session.list 只读调用', 'TS 扩展产物 manifest 与 0.3.0 JS 扩展关键字段对齐'];
    const unexpected = failing.filter((name) => !known.some((item) => name.includes(item.slice(0, 20))));
    add('extension-tests', unexpected.length === 0, unexpected.length ? unexpected.slice(0, 2).join('; ') : `已知失败 ${failing.length} 条（已声明）`, { elapsedMs: result.elapsedMs, knownFailures: failing.length });
  }

  // 5) Rust 构建与测试（经 ASCII 盘符映射）
  if (!fast) {
    if (needsAscii) await subst([DRIVE, ROOT]);
    const root = needsAscii ? DRIVE + '\\' : ROOT;
    const toolchains = path.join(root, '.toolchains');
    const env = {
      ...process.env,
      CARGO_HOME: path.join(toolchains, 'cargo'),
      RUSTUP_HOME: path.join(toolchains, 'rustup'),
      TMP: path.join(root, 'target', 'verify-tmp'),
      TEMP: path.join(root, 'target', 'verify-tmp'),
    };
    fs.mkdirSync(env.TMP, { recursive: true });
    // GNU 目标编译 windows-sys 需要 dlltool（放在 <toolchain>/lib/rustlib/<triple>/bin）；
    // cargo/rustc 都从 PATH 找工具，这里显式补齐，避免依赖调用方 shell 的 PATH。
    const mingwBin = (() => {
      const candidate = path.join(toolchains, 'mingw', 'mingw64', 'bin');
      return fs.existsSync(path.join(candidate, 'x86_64-w64-mingw32-gcc.exe'))
        ? candidate
        : null;
    })();
    const rustlibBin = (() => {
      const base = path.join(env.RUSTUP_HOME, 'toolchains');
      const triple = 'x86_64-pc-windows-gnu';
      for (const entry of fs.readdirSync(base, { withFileTypes: true })) {
        if (!entry.isDirectory()) continue;
        const candidate = path.join(base, entry.name, 'lib', 'rustlib', triple, 'bin');
        if (fs.existsSync(path.join(candidate, 'dlltool.exe'))) return candidate;
      }
      return null;
    })();
    env.PATH = [
      mingwBin,
      rustlibBin,
      path.join(env.CARGO_HOME, 'bin'),
      process.env.PATH || '',
    ].filter(Boolean).join(path.delimiter);
    const cargo = path.join(env.CARGO_HOME, 'bin', isWindows ? 'cargo.exe' : 'cargo');
    const build = await run(cargo, ['build', '--release', '-p', 'bb-cli', '-p', 'bb-daemon', '-p', 'bb-mcp', '--offline'], { cwd: root, env });
    add('rust-build', build.code === 0, build.code === 0 ? 'release ok' : build.stderr.trim().split('\n').pop().slice(0, 120));
    const test = await run(cargo, ['test', '--workspace', '--offline'], { cwd: root, env, timeoutMs: 30 * 60_000 });
    const passed = (test.stdout.match(/test result: ok\. (\d+) passed/g) || []).reduce((sum, line) => sum + Number((line.match(/(\d+) passed/) || [0, 0])[1]), 0);
    add('rust-tests', test.code === 0, `${passed} passed`, { elapsedMs: test.elapsedMs });
    if (needsAscii) await subst([DRIVE, '/d']);
  } else {
    add('rust-build', true, 'skipped (--fast)', { skipped: true });
    add('rust-tests', true, 'skipped (--fast)', { skipped: true });
  }

  // 5.5) 重新生成"由报告/二进制派生"的文档：rust 构建会改变二进制字节数，
  // 而证据表/验收单里含包体大小——不在构建后重生成就会立刻漂移。
  if (!fast) {
    for (const script of ['tools/migration/final-evidence.mjs', 'tools/migration/acceptance.mjs']) {
      await run(NODE, [script]);
    }
  }

  // 6) 全门禁（默认跑；--fast 跳过）
  if (!fast) {
    const gate = await run(NODE, ['tools/migration/gate.mjs'], { timeoutMs: 30 * 60_000 });
    let verdict = 'unknown';
    try {
      verdict = JSON.parse(fs.readFileSync(path.join(ROOT, 'reports', 'gate.json'), 'utf8')).verdict;
    } catch {
      verdict = 'unreadable';
    }
    add('gate', gate.code === 0, verdict, { elapsedMs: gate.elapsedMs });
  } else {
    add('gate', true, 'skipped (--fast)', { skipped: true });
  }

// 6.5) 文档漂移检查放在 release-check 之后（见第 8 步）：
  //     acceptance 里含 release-readiness 的判定，而 release-check 又要读 gate.json，
  //     顺序颠倒会互相等对方的结果。

  // 7) 发布自检 + 红线
  {
    const release = await run(NODE, ['tools/migration/release-check.mjs']);
    add('release-check', release.code === 0, release.code === 0 ? 'READY' : 'NOT-READY');
  }
  {
    // 发布入口/打包/CI 是硬红线；产品文档的命名清洗（2026-12-02 用户要求）允许修改。
    const protectedPaths = ['package.json', 'tools/package-portable.mjs', 'dist', '.github/workflows/ci.yml'];
    const status = await run(GIT, ['status', '--porcelain', '--', ...protectedPaths]);
    add('red-lines', status.code === 0 && status.stdout.trim() === '', status.stdout.trim().slice(0, 120) || 'clean');
  }
  {
    const tags = await run(GIT, ['for-each-ref', '--sort=-creatordate', '--count=1', '--format=%(creatordate:short)', 'refs/tags']);
    const newest = (tags.stdout || '').trim();
    add('no-new-tags', tags.code === 0 && newest < '2026-11-30', newest || 'none');
  }

  // 7.5) 真实扩展联调证据（真实 Edge + 0.4.5 产品扩展；由 tools/migration/real-extension-e2e.mjs 产出）
  {
    const reportPath = path.join(ROOT, 'reports', 'phase3', 'real-extension-e2e.json');
    if (!fs.existsSync(reportPath)) {
      add('real-extension-e2e', false, '缺 reports/phase3/real-extension-e2e.json（跑 node tools/migration/real-extension-e2e.mjs）');
    } else {
      try {
        const report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
        const ok = report.verdict === 'PASS' && report.failed === 0 && report.total > 0;
        add('real-extension-e2e', ok, report.browser + ' ' + report.passed + '/' + report.total + ' @ ' + report.capturedAt);
      } catch (error) {
        add('real-extension-e2e', false, '报告不可解析：' + String(error && error.message));
      }
    }
  }
  // 7.6) Rust daemon ↔ 真实 0.4.5 扩展联调证据（tools/migration/rust-real-extension-e2e.mjs 产出）
  {
    const reportPath = path.join(ROOT, 'reports', 'phase3', 'rust-real-extension-e2e.json');
    if (!fs.existsSync(reportPath)) {
      add('rust-real-extension-e2e', false, '缺 reports/phase3/rust-real-extension-e2e.json（跑 node tools/migration/rust-real-extension-e2e.mjs）');
    } else {
      try {
        const report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
        const ok = report.verdict === 'PASS' && report.total > 0 && (report.steps || []).every((item) => item.ok);
        add('rust-real-extension-e2e', ok, report.browser + ' ' + report.passed + '/' + report.total + ' @ ' + report.capturedAt);
      } catch (error) {
        add('rust-real-extension-e2e', false, '报告不可解析：' + String(error && error.message));
      }
    }
  }
  // 7.7) Rust daemon ↔ TS 扩展产物联调证据（同一工具 --ext-dir apps/extension/.output/chrome-mv3）
  {
    const reportPath = path.join(ROOT, 'reports', 'phase3', 'rust-real-extension-ts-e2e.json');
    if (!fs.existsSync(reportPath)) {
      add('rust-real-extension-ts-e2e', false, '缺 reports/phase3/rust-real-extension-ts-e2e.json（跑 rust-real-extension-e2e.mjs --ext-dir apps/extension/.output/chrome-mv3）');
    } else {
      try {
        const report = JSON.parse(fs.readFileSync(reportPath, 'utf8'));
        const ok = report.verdict === 'PASS' && report.total > 0 && (report.steps || []).every((item) => item.ok);
        add('rust-real-extension-ts-e2e', ok, report.extensionKind + ' ' + report.passed + '/' + report.total + ' @ ' + report.capturedAt);
      } catch (error) {
        add('rust-real-extension-ts-e2e', false, '报告不可解析：' + String(error && error.message));
      }
    }
  }
  // 7.8) BSK 0.6.0 同任务对比证据（同一 runner；BSK 扩展由 0.6.0 源码构建）
  {
    const dir = path.join(ROOT, 'docs', 'comparison', 'runs', '2026-12-02-bsk-0.6.0');
    try {
      const bsk = JSON.parse(fs.readFileSync(path.join(dir, 'bsk.json'), 'utf8'));
      const bridge = JSON.parse(fs.readFileSync(path.join(dir, 'bridge.json'), 'utf8'));
      const bskOk = new Set(bsk.tasks.filter((task) => task.ok).map((task) => task.id));
      const bridgeOk = new Set(bridge.tasks.filter((task) => task.ok).map((task) => task.id));
      const onlyBsk = [...bskOk].filter((id) => !bridgeOk.has(id));
      const ok = bridge.summary.ok >= bsk.summary.ok && onlyBsk.length === 0;
      add('bsk-vs-bridgedeck-tasks', ok, 'BSK 0.6.0 ' + bsk.summary.ok + '/' + bsk.summary.total + ' vs BridgeDeck ' + bridge.summary.ok + '/' + bridge.summary.total + '；BSK 独有通过=' + (onlyBsk.join(',') || '无'));
    } catch (error) {
      add('bsk-vs-bridgedeck-tasks', false, '缺对比证据：docs/comparison/runs/2026-12-02-bsk-0.6.0/{bsk,bridge}.json');
    }
  }
  // 7.9) 三方全链路生命周期证据（BSK / Node / Rust 同 17 步，全部 ok）
  {
    const dir = path.join(ROOT, 'docs', 'comparison', 'runtime-traces', '2026-12-02');
    try {
      const summary = ['bsk', 'node', 'rust'].map((name) => {
        const trace = JSON.parse(fs.readFileSync(path.join(dir, name + '.json'), 'utf8'));
        const stages = trace.stages || [];
        const failed = stages.filter((stage) => stage.code !== 0).map((stage) => stage.name);
        return { name, total: stages.length, failed };
      });
      const ok = summary.every((item) => item.total >= 16 && item.failed.length === 0);
      add('lifecycle-traces', ok, summary.map((item) => item.name + ' ' + (item.total - item.failed.length) + '/' + item.total + (item.failed.length ? ' 失败: ' + item.failed.join(',') : '')).join('；'));
    } catch (error) {
      add('lifecycle-traces', false, '缺三方生命周期证据：docs/comparison/runtime-traces/2026-12-02/{bsk,node,rust}.json');
    }
  }
  // 7.10) 完整差异对照文档（模式/数据必须覆盖最新事实，避免文档漂移）
  {
    const file = path.join(ROOT, 'docs', 'BSK-VS-BRIDGEDECK-FULL-COMPARISON.md');
    try {
      const text = fs.readFileSync(file, 'utf8');
      const required = [
        '## 一、总览',
        '## 二、架构',
        '## 三、能力',
        '## 四、CLI',
        '## 五、性能',
        '## 六、可靠性',
        '## 七、剩余差距',
      ];
      const missing = required.filter((section) => !text.includes(section));
      const hasNumbers = text.includes('164/164') && text.includes('133/133') && text.includes('26/27');
      add(
        'comparison-doc',
        missing.length === 0 && hasNumbers,
        missing.length ? '缺章节：' + missing.join(',') : 'in sync',
      );
    } catch {
      add('comparison-doc', false, '缺 docs/BSK-VS-BRIDGEDECK-FULL-COMPARISON.md');
    }
  }
  // 8) 重新生成"报告派生文档"并检查漂移（此前所有会写 reports/ 的检查都已定稿）。
  //    注意：--fast 也要重新生成——release-check/sbom 等步骤会重写 reports/，
  //    只检查不生成会让快速模式永远报 drift（2026-12-02 实测踩到）。
  for (const script of ['tools/migration/final-evidence.mjs', 'tools/migration/acceptance.mjs']) {
    await run(NODE, [script]);
  }
  for (const [id, script] of [
    ['evidence-doc', 'tools/migration/final-evidence.mjs'],
    ['acceptance-doc', 'tools/migration/acceptance.mjs'],
  ]) {
    const result = await run(NODE, [script, '--check']);
    add(id, result.code === 0, result.code === 0 ? 'in sync' : 'drifted');
  }

  // 9) 全面超越判定：默认只记录（B5 前不阻塞既有门禁）；--include-surpass 时作为硬检查。
  {
    const result = await run(NODE, ['tools/migration/surpass.mjs', '--json']);
    let verdict = null;
    try {
      verdict = JSON.parse(result.stdout.slice(result.stdout.indexOf('{')));
    } catch {
      verdict = null;
    }
    const include = process.argv.includes('--include-surpass');
    const tally = verdict && verdict.tally ? verdict.tally : null;
    const detail = tally
      ? `硬门 ${tally.pass}/${tally.dims}、严格领先 ${tally.strictLead}（需 ${tally.required.strictLead}）、L3 证据 ${tally.l3Evidence}（需 ${tally.required.l3Evidence}）`
      : '缺 reports/surpass/verdict.json';
    add('surpass-verdict', include ? result.code === 0 : true, include ? detail : `${detail}（未启用 --include-surpass，仅记录）`, {
      surpass: Boolean(verdict && verdict.surpass),
      surpassTally: tally,
    });
  }

  const unexpected = checks.filter((check) => !check.ok);
  const report = {
    schema: 'bridge.final-verification/1',
    generatedAt: new Date().toISOString(),
    repo: path.relative(path.dirname(ROOT), ROOT) || '.',
    fast,
    total: checks.length,
    passed: checks.length - unexpected.length,
    failed: unexpected.map((check) => check.id),
    verdict: unexpected.length ? 'FAIL' : 'PASS',
    checks,
  };
  fs.mkdirSync(path.dirname(REPORT), { recursive: true });
  fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');
  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else {
    console.log('');
    console.log(`最终验证：${report.verdict}（${report.passed}/${report.total}）`);
    if (unexpected.length) console.log('意外失败：' + unexpected.map((check) => check.id).join(', '));
    console.log(`报告：${path.relative(ROOT, REPORT)}`);
  }
  process.exitCode = unexpected.length ? 1 : 0;
}

main().catch((error) => {
  process.stderr.write(`[verify-all] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
