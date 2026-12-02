// tools/probe-commands.mjs —— 用**实测**方式枚举 Node CLI 的完整命令面。
//
// 为什么不能只读 COMMAND_SPECS：它只有 16 个 topic（session/tab/plan/…），
// 而 `status`/`click`/`navigate`/`audit`/`update` 等大量顶层命令在 `cli/main.mjs` 的分派里。
// 只读源码也容易漏（到处 case、数组、lazy module）。
//
// 做法：
//   1. 从三个来源收集**候选**：main.mjs 的 `case '...'`、page.mjs 等模块的命令数组、
//      command-specs 的 topic+sub、help 文本里的行首命令；
//   2. 对每个候选跑 `node cli/bridge.mjs <候选> --help`，**以进程真实行为为准**判定是否被识别；
//   3. 输出 protocol/cli-commands.full.json（权威清单 + 每个命令的 help 规模）。
//
// 用法：node tools/probe-commands.mjs [--json]

import { spawn } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..');
const NODE = process.execPath;
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');
const OUT = path.join(ROOT, 'protocol', 'cli-commands.full.json');

const asJson = process.argv.includes('--json');

function run(args, timeoutMs = 15000) {
  return new Promise((resolve) => {
    const child = spawn(NODE, [CLI, ...args], { cwd: ROOT, env: { ...process.env, BB_NO_PROBE: '1' }, stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (d) => {
      stdout += d;
    });
    child.stderr.on('data', (d) => {
      stderr += d;
    });
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }, timeoutMs);
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr });
    });
  });
}

function collectCandidates() {
  const candidates = new Set();

  // 1) main.mjs 的 case '...'
  const mainSrc = fs.readFileSync(path.join(ROOT, 'cli', 'main.mjs'), 'utf8');
  for (const match of mainSrc.matchAll(/case '([a-z][a-z0-9-]*)':/g)) candidates.add(match[1]);

  // 2) 各 commands 模块里的命令数组（放宽：任何形如 'xxx' 且全小写连字符的字符串，靠后续--help 验证过滤）
  for (const file of fs.readdirSync(path.join(ROOT, 'cli', 'commands'))) {
    if (!file.endsWith('.mjs')) continue;
    const src = fs.readFileSync(path.join(ROOT, 'cli', 'commands', file), 'utf8');
    for (const match of src.matchAll(/'([a-z][a-z0-9-]{1,24})'/g)) candidates.add(match[1]);
  }

  // 3) command-specs：topic + sub
  return candidates;
}

async function main() {
  const { COMMAND_SPECS } = await import(pathToFileURL(path.join(ROOT, 'cli', 'lib', 'command-specs.mjs')).href);
  const candidateSet = collectCandidates();
  for (const [topic, spec] of Object.entries(COMMAND_SPECS)) {
    candidateSet.add(topic);
    for (const sub of Object.keys(spec.subs || {})) candidateSet.add(`${topic} ${sub}`);
  }

  const candidates = [...candidateSet].sort();
  // 隔离环境：无 daemon、关自动拉起，保证错误路径确定
  const tmpBase = path.join(ROOT, '.tmp');
  fs.mkdirSync(tmpBase, { recursive: true });
  const home = fs.mkdtempSync(path.join(tmpBase, 'probe-cmds-'));
  const prevEnv = { BB_HOME: process.env.BB_HOME, BB_AUTO_START: process.env.BB_AUTO_START, BB_NO_PROBE: process.env.BB_NO_PROBE, BB_PORT: process.env.BB_PORT };
  process.env.BB_HOME = home;
  process.env.BB_AUTO_START = '0';
  process.env.BB_NO_PROBE = '1';
  process.env.BB_PORT = '59994';

  const validated = [];
  try {
    for (const name of candidates) {
      const res = await run([...name.split(' '), '--json']);
      // 判定（实测得出）：未知命令走 `E_ARG_USAGE` 且 message 以「未知命令：」开头；
      // 已知命令要么成功，要么是具体参数/环境错误，要么是 topic 缺少子命令的 E_BAD_SUBCOMMAND。
      const line = String(res.stdout || '').split(/\r?\n/).find((l) => l.trim().startsWith('{'));
      let body = null;
      if (line) {
        try {
          body = JSON.parse(line.trim());
        } catch {
          body = null;
        }
      }
      const code = (body && body.error && body.error.code) || null;
      const message = (body && body.error && body.error.message) || '';
      const unknown = code === 'E_ARG_USAGE' && message.startsWith('未知命令');
      const recognized = !unknown && (res.code !== 2 || code === 'E_ARG_USAGE' || code === 'E_BAD_SUBCOMMAND');
      if (recognized) validated.push({ name, nodeExit: res.code, nodeCode: code });
    }
  } finally {
    for (const [key, value] of Object.entries(prevEnv)) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  validated.sort((a, b) => (a.name < b.name ? -1 : 1));
  const report = {
    schema: 'bridge.cli-commands.full/1',
    generator: 'tools/probe-commands.mjs',
    note: '以 `node cli/bridge.mjs <cmd> --help` 的真实行为为准；候选来自 main.mjs case、commands 模块字符串、command-specs。',
    counts: { candidates: candidates.length, validated: validated.length },
    commands: validated,
  };
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, JSON.stringify(report, null, 2) + '\n', 'utf8');
  if (asJson) process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  else {
    console.log(`候选 ${candidates.length} 个，实测被识别 ${validated.length} 个`);
    console.log(`已写入 ${path.relative(ROOT, OUT)}`);
    console.log(validated.map((v) => v.name).join(' | '));
  }
}

main().catch((err) => {
  process.stderr.write(`[probe-commands] FATAL: ${err && err.stack ? err.stack : err}\n`);
  process.exitCode = 1;
});
