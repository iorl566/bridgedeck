// tools/migration/startup-floor.mjs —— 冷启动"地板"测量：我们的 CLI 是否已经撞上 OS 进程创建成本？
//
// 为什么需要：冷启动目标（≤ BSK 的 50%）余量只有 0.5–1.0 ms，一直被问"还能不能优化"。
// 判断方法：用同一个工具链编一个**最小的 Rust 二进制**（只 println 一行），
// 在同一台机器上同样 spawn→exit 测 p50。如果 bb-cli 与它相差在噪声内，说明启动成本
// 已经是操作系统（进程创建 + 映像加载）的地板，继续优化没有空间。
//
// 做法：用 rustc 直接编译 .tmp 下的 hello world（经 ASCII 盘符映射，避免中文路径链接失败），
// 然后与 `bb-cli --version` 各测 N 次（轮转），输出/写入报告。
//
// 用法：node tools/migration/startup-floor.mjs [--n=40] [--json]

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { reportPath } from './lib/report-path.mjs';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const argv = process.argv.slice(2);
const asJson = argv.includes('--json');
const nArg = argv.find((item) => item.startsWith('--n='));
const ROUNDS = nArg ? Number(nArg.slice('--n='.length)) : 40;
const REPORT = reportPath('reports/phase1/startup-floor.json');
const isWindows = process.platform === 'win32';
const needsAscii = isWindows && /[^\x20-\x7e]/.test(ROOT);
const DRIVE = 'R:';

const pct = (values, ratio) => {
  const sorted = [...values].sort((a, b) => a - b);
  return Number(sorted[Math.min(sorted.length - 1, Math.ceil((ratio / 100) * sorted.length) - 1)].toFixed(2));
};

function subst(args) {
  return new Promise((resolve) => {
    const child = spawn('subst', args, { cwd: ROOT, stdio: ['ignore', 'pipe', 'pipe'] });
    child.on('close', (code) => resolve(code));
    child.on('error', () => resolve(-1));
  });
}

function run(exe, args) {
  return new Promise((resolve) => {
    const started = process.hrtime.bigint();
    const child = spawn(exe, args, { cwd: ROOT, stdio: ['ignore', 'ignore', 'ignore'] });
    child.on('close', () => resolve(Number(process.hrtime.bigint() - started) / 1e6));
    child.on('error', () => resolve(-1));
  });
}

async function main() {
  // 先建立盘符映射，再做存在性检查（否则 R: 还没映射，检查必然失败）
  if (needsAscii) await subst([DRIVE, ROOT]);
  const mapped = needsAscii ? DRIVE + '\\' : ROOT;
  const toolchain = path.join(mapped, '.toolchains');
  const rustc = path.join(toolchain, 'rustup', 'toolchains', 'stable-x86_64-pc-windows-gnu', 'bin', 'rustc.exe');
  const cli = path.join(ROOT, 'target', 'release', isWindows ? 'bb-cli.exe' : 'bb-cli');

  if (!fs.existsSync(rustc) || !fs.existsSync(cli)) {
    if (needsAscii) await subst([DRIVE, '/d']);
    const skip = { schema: 'bridge.startup-floor/1', verdict: 'SKIP', reason: `缺 ${!fs.existsSync(rustc) ? 'rustc' : 'bb-cli'}` };
    console.log(JSON.stringify(skip, null, 2));
    process.exit(2);
  }

  const workDir = path.join(ROOT, '.tmp', 'startup-floor');
  fs.mkdirSync(workDir, { recursive: true });
  const source = path.join(workDir, 'main.rs');
  fs.writeFileSync(source, 'fn main() {\n    println!("hello");\n}\n', 'utf8');

  try {
    const mappedSource = needsAscii ? path.join(DRIVE + '\\', '.tmp', 'startup-floor', 'main.rs') : source;
    const mappedOut = needsAscii
      ? path.join(DRIVE + '\\', '.tmp', 'startup-floor', 'hello.exe')
      : path.join(workDir, 'hello.exe');
    const env = { ...process.env, RUSTUP_HOME: path.join(toolchain, 'rustup') };
    const compiled = await new Promise((resolve) => {
      const child = spawn(rustc, ['-O', '-C', 'strip=symbols', '-o', mappedOut, mappedSource], {
        cwd: needsAscii ? DRIVE + '\\' : ROOT,
        env,
        stdio: ['ignore', 'pipe', 'pipe'],
      });
      let stderr = '';
      child.stderr.on('data', (chunk) => {
        stderr += chunk;
      });
      child.on('close', (code) => resolve({ code, stderr: stderr.slice(-500) }));
    });
    if (compiled.code !== 0) {
      const fail = { schema: 'bridge.startup-floor/1', verdict: 'FAIL', reason: 'hello world 编译失败', stderr: compiled.stderr };
      fs.mkdirSync(path.dirname(REPORT), { recursive: true });
      fs.writeFileSync(REPORT, JSON.stringify(fail, null, 2) + '\n', 'utf8');
      console.log(JSON.stringify(fail, null, 2));
      process.exit(2);
    }

    const hello = path.join(workDir, 'hello.exe');
    const samples = { hello: [], cli: [], cliHelp: [] };
    for (let i = 0; i < ROUNDS; i += 1) {
      samples.hello.push(await run(hello, []));
      samples.cli.push(await run(cli, ['--version']));
      samples.cliHelp.push(await run(cli, ['--help']));
    }

    const summarize = (values) => ({
      n: values.length,
      p50: pct(values, 50),
      p95: pct(values, 95),
      min: Number(Math.min(...values).toFixed(2)),
      max: Number(Math.max(...values).toFixed(2)),
    });
    const report = {
      schema: 'bridge.startup-floor/1',
      rounds: ROUNDS,
      repoPathIsAscii: !needsAscii,
      driveMapping: needsAscii ? DRIVE : null,
      helloWorld: { bytes: fs.statSync(hello).size, ...summarize(samples.hello) },
      cliVersion: { bytes: fs.statSync(cli).size, ...summarize(samples.cli) },
      cliHelp: summarize(samples.cliHelp),
      verdict: null,
      note: 'hello world 与 bb-cli 使用同一工具链编译；两者 p50 相差在噪声内 = 已到 OS 进程创建地板',
    };
    const delta = Number((report.cliVersion.p50 - report.helloWorld.p50).toFixed(2));
    report.deltaMs = delta;
    report.verdict = delta <= 1.5 ? 'AT-FLOOR' : 'ABOVE-FLOOR';
    fs.mkdirSync(path.dirname(REPORT), { recursive: true });
    fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');

    if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
    else {
      console.log(`启动地板测量（n=${ROUNDS}）`);
      console.log(`  hello.exe（最小 Rust）   p50 ${report.helloWorld.p50} ms   ${report.helloWorld.bytes} B`);
      console.log(`  bb-cli --version        p50 ${report.cliVersion.p50} ms   ${report.cliVersion.bytes} B`);
      console.log(`  bb-cli --help           p50 ${report.cliHelp.p50} ms`);
      console.log(`  差值 ${delta} ms → ${report.verdict}`);
      console.log(`报告：${path.relative(ROOT, REPORT)}`);
    }
    // AT-FLOOR 才算通过：余量问题若来自我们自己的代码（ABOVE-FLOOR），门禁必须红
    process.exitCode = report.verdict === 'AT-FLOOR' ? 0 : 1;
  } finally {
    if (needsAscii) await subst([DRIVE, '/d']);
  }
}

main().catch((error) => {
  process.stderr.write(`[startup-floor] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
