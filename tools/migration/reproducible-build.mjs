// tools/migration/reproducible-build.mjs —— 可复现构建验证：同样源码两次构建，二进制逐字节相同？
//
// 为什么重要：发布链路的信任前提是"同一份源码能产出同一个二进制"。
// 本脚本用两个**独立 target 目录**各构建一次 release，比较 sha256。
//
// 环境处理（与 ci/rust/local-gate.ps1 同一套约束）：
// - 仓库路径含非 ASCII 字符时，GNU ld 打不开输出路径 → 用 `subst` 映射到 ASCII 盘符再构建；
// - 工具链与 registry 缓存都在仓库内 `.toolchains/`，必须显式给 CARGO_HOME / RUSTUP_HOME。
//
// 口径：同机、同工具链、同源码，两次独立 target 目录；不注入 SOURCE_DATE_EPOCH。
//
// 用法：node tools/migration/reproducible-build.mjs [--json]
// 退出码：0 可复现；1 不可复现；2 构建失败/缺工具链。

import { spawn } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const asJson = process.argv.includes('--json');
const REPORT = path.join(ROOT, 'reports', 'phase3', 'reproducible-build.json');
const ARTIFACTS = ['bb-cli.exe', 'bb-daemon.exe', 'bb-mcp.exe'];

const isWindows = process.platform === 'win32';
const needsAsciiDrive = isWindows && /[^\x20-\x7e]/.test(ROOT);
const DRIVE = 'R:';

function subst(args) {
  return new Promise((resolve) => {
    // 直接用 argv 调用 `subst`，不经 cmd：非 ASCII 路径经 cmd 的命令行会被按控制台代码页破坏。
    const child = spawn('subst', args, { cwd: ROOT, stdio: ['ignore', 'pipe', 'pipe'] });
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

function buildEnv(base) {
  const mapped = needsAsciiDrive ? DRIVE + '\\' : ROOT;
  const toolchains = path.join(mapped, '.toolchains');
  return {
    ...process.env,
    CARGO_TARGET_DIR: base,
    CARGO_HOME: path.join(toolchains, 'cargo'),
    RUSTUP_HOME: path.join(toolchains, 'rustup'),
    TMP: path.join(base, 'tmp'),
    TEMP: path.join(base, 'tmp'),
  };
}

function runCargo(cwd, env) {
  return new Promise((resolve) => {
    const cargo = path.join(env.CARGO_HOME, 'bin', 'cargo.exe');
    fs.mkdirSync(env.TMP, { recursive: true });
    const child = spawn(cargo, ['build', '--release', '-p', 'bb-cli', '-p', 'bb-daemon', '-p', 'bb-mcp', '--offline'], {
      cwd,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stderr = '';
    child.stdout.on('data', () => {});
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.on('close', (code) => resolve({ code, stderr: stderr.slice(-3000) }));
    child.on('error', (error) => resolve({ code: -1, stderr: String(error && error.message) }));
  });
}

function sha256(file) {
  const hash = crypto.createHash('sha256');
  hash.update(fs.readFileSync(file));
  return hash.digest('hex');
}

async function main() {
  const report = {
    schema: 'bridge.reproducible/1',
    repoPathIsAscii: !needsAsciiDrive,
    driveMapping: needsAsciiDrive ? DRIVE : null,
    artifacts: [],
  };

  if (needsAsciiDrive) {
    const mapped = await subst([DRIVE, ROOT]);
    if (mapped.code !== 0) {
      report.verdict = 'SKIP';
      report.reason = `subst 失败：${mapped.stderr || mapped.stdout}`;
      console.log(JSON.stringify(report, null, 2));
      process.exit(2);
    }
  }

  const baseRoot = needsAsciiDrive ? DRIVE + '\\' : ROOT;
  const cwd = baseRoot;
  const targetA = path.join(baseRoot, 'target', 'repro-a');
  const targetB = path.join(baseRoot, 'target', 'repro-b');

  try {
    for (const dir of [targetA, targetB]) {
      fs.rmSync(dir, { recursive: true, force: true });
    }

    const first = await runCargo(cwd, buildEnv(targetA));
    if (first.code !== 0) {
      report.verdict = 'FAIL';
      report.reason = '第一次构建失败';
      report.stderr = first.stderr;
      fs.mkdirSync(path.dirname(REPORT), { recursive: true });
      fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');
      console.log(JSON.stringify(report, null, 2));
      process.exit(2);
    }
    const second = await runCargo(cwd, buildEnv(targetB));
    if (second.code !== 0) {
      report.verdict = 'FAIL';
      report.reason = '第二次构建失败';
      report.stderr = second.stderr;
      fs.mkdirSync(path.dirname(REPORT), { recursive: true });
      fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');
      console.log(JSON.stringify(report, null, 2));
      process.exit(2);
    }

    report.artifacts = ARTIFACTS.map((name) => {
      const fileA = path.join(targetA, 'release', name);
      const fileB = path.join(targetB, 'release', name);
      if (!fs.existsSync(fileA) || !fs.existsSync(fileB)) {
        return { artifact: name, ok: false, reason: '缺产物' };
      }
      const hashA = sha256(fileA);
      const hashB = sha256(fileB);
      return {
        artifact: name,
        bytesA: fs.statSync(fileA).size,
        bytesB: fs.statSync(fileB).size,
        hashA,
        hashB,
        ok: hashA === hashB,
      };
    });
    const failed = report.artifacts.filter((row) => !row.ok);
    report.verdict = failed.length ? 'FAIL' : 'PASS';
    report.note = '两次独立 target 目录、同一源码/工具链；未注入 SOURCE_DATE_EPOCH';
  } finally {
    if (needsAsciiDrive) {
      await subst([DRIVE, '/d']);
    }
  }

  fs.mkdirSync(path.dirname(REPORT), { recursive: true });
  fs.writeFileSync(REPORT, JSON.stringify(report, null, 2) + '\n', 'utf8');
  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else {
    console.log(`可复现构建：${report.verdict}（ASCII 映射：${report.driveMapping || '不需要'}）`);
    for (const row of report.artifacts) {
      console.log(`  ${row.artifact.padEnd(14)} ${row.ok ? 'IDENTICAL' : 'DIFF'}  ${(row.hashA || '').slice(0, 16)}…`);
    }
    console.log(`报告：${path.relative(ROOT, REPORT)}`);
  }
  process.exitCode = report.verdict === 'PASS' ? 0 : 1;
}

main().catch((error) => {
  process.stderr.write(`[reproducible-build] FATAL: ${error && error.stack ? error.stack : error}\n`);
  process.exitCode = 1;
});
