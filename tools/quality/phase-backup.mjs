#!/usr/bin/env node
// tools/quality/phase-backup.mjs —— 每个阶段的可回退快照（本仓库本机没有 git 时使用）。
//
// 用法：
//   node tools/quality/phase-backup.mjs save r6.2 --file cli/main.mjs --note "MCP out 校验"
//   node tools/quality/phase-backup.mjs save r6.2 --file cli/main.mjs --file mcp/tools.mjs
//   node tools/quality/phase-backup.mjs restore r6.2 --dry-run
//   node tools/quality/phase-backup.mjs restore r6.2
//   node tools/quality/phase-backup.mjs list
//   node tools/quality/phase-backup.mjs verify r6.2
//
// 语义：
// - save 记录**当时**的文件内容与 sha256；不存在的路径记 existed:false。
// - restore 把存在的文件原样写回；existed:false 的路径若在阶段里被新建，会被删除。
// - 只允许仓库根目录内的相对路径；拒绝 .. 逃逸与绝对路径。
// - 快照默认落在 <root>/.phase-backups/<phase>/；--root 可指向临时目录（测试用）。
//
// 退出码：0 = OK；1 = 校验/恢复失败；2 = 用法错误。
import fs from 'node:fs';
import path from 'node:path';
import crypto from 'node:crypto';
import { fileURLToPath } from 'node:url';

export const SCHEMA = 'bb.phase-backup/1';
const HERE = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_ROOT = path.resolve(HERE, '..', '..');
// 快照放 .tmp/：既被 .gitignore 忽略，也被 scale-report / deps-audit 等统计口径排除，
// 否则每存一次回退点就会把仓库规模门禁推高（R6 实测踩过）。
const STORE_REL = path.join('.tmp', 'phase-backups');
const PHASE_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

const HELP = `phase-backup —— 阶段回退快照（${SCHEMA}）

用法：
  phase-backup save <phase> --file <path> [--file <path>...] [--note <text>] [--root <dir>]
  phase-backup restore <phase> [--dry-run] [--root <dir>]
  phase-backup list [--root <dir>]
  phase-backup verify <phase> [--root <dir>]
  phase-backup diff <phase> [--root <dir>]

选项：
  --json      机器可读输出（stdout 只有一份 JSON）
  --root      覆盖仓库根（默认本仓库；测试用）
`;

function fail(message, exitCode = 2) {
  const error = new Error(message);
  error.exitCode = exitCode;
  throw error;
}

export function parseArgs(argv, cwd = process.cwd()) {
  const args = { command: null, phase: null, files: [], note: '', dryRun: false, json: false, root: DEFAULT_ROOT };
  const rest = [...argv];
  const command = rest.shift();
  if (!command || command === '--help' || command === '-h') return { ...args, help: true };
  args.command = command;
  while (rest.length) {
    const token = rest.shift();
    if (token === '--file') {
      const value = rest.shift();
      if (!value) fail('--file 需要路径');
      args.files.push(value);
    } else if (token === '--note') {
      args.note = rest.shift() ?? '';
    } else if (token === '--root') {
      const value = rest.shift();
      if (!value) fail('--root 需要目录');
      args.root = path.resolve(cwd, value);
    } else if (token === '--dry-run') {
      args.dryRun = true;
    } else if (token === '--json') {
      args.json = true;
    } else if (token.startsWith('--')) {
      fail('未知选项：' + token);
    } else if (!args.phase) {
      args.phase = token;
    } else {
      fail('多余参数：' + token);
    }
  }
  if (!['save', 'restore', 'list', 'verify', 'diff'].includes(args.command)) fail('未知命令：' + args.command);
  if (args.command !== 'list' && !args.phase) fail('缺少 phase 名称');
  if (args.phase && !PHASE_PATTERN.test(args.phase)) fail('phase 名称只允许字母数字与 . _ -：' + args.phase);
  return args;
}

/** 把用户路径收敛成仓库内的 POSIX 相对路径；越界直接拒绝。 */
export function normalizeTarget(root, input) {
  if (typeof input !== 'string' || !input.trim()) fail('--file 需要非空路径');
  if (path.isAbsolute(input)) {
    const relative = path.relative(root, path.resolve(input));
    if (!relative || relative.startsWith('..') || path.isAbsolute(relative)) fail('文件不在仓库根内：' + input);
    return relative.split(path.sep).join('/');
  }
  const resolved = path.resolve(root, input);
  const relative = path.relative(root, resolved);
  if (!relative || relative.startsWith('..') || path.isAbsolute(relative)) fail('文件不在仓库根内：' + input);
  return relative.split(path.sep).join('/');
}

export function sha256(buffer) {
  return crypto.createHash('sha256').update(buffer).digest('hex');
}

function storeDir(root, phase) {
  return path.join(root, STORE_REL, phase);
}

function copyPath(root, phase, relative) {
  return path.join(storeDir(root, phase), 'files', ...relative.split('/'));
}

function readManifest(root, phase) {
  const file = path.join(storeDir(root, phase), 'manifest.json');
  if (!fs.existsSync(file)) fail('快照不存在：' + phase + '（先 save）');
  const manifest = JSON.parse(fs.readFileSync(file, 'utf8'));
  if (manifest.schema !== SCHEMA) fail('快照 schema 不匹配：' + manifest.schema);
  if (manifest.phase !== phase) fail('快照 phase 不匹配：' + manifest.phase);
  return manifest;
}

export function saveSnapshot({ root, phase, files, note = '', now = () => new Date().toISOString() }) {
  if (!files || !files.length) fail('save 至少需要一个 --file');
  const dir = storeDir(root, phase);
  fs.mkdirSync(path.join(dir, 'files'), { recursive: true });
  const entries = [];
  for (const input of files) {
    const relative = normalizeTarget(root, input);
    const source = path.join(root, ...relative.split('/'));
    const record = { path: relative, existed: false, bytes: 0, sha256: null };
    if (fs.existsSync(source)) {
      const stat = fs.statSync(source);
      if (!stat.isFile()) fail('不是普通文件：' + relative);
      const buffer = fs.readFileSync(source);
      const target = copyPath(root, phase, relative);
      fs.mkdirSync(path.dirname(target), { recursive: true });
      fs.writeFileSync(target, buffer);
      record.existed = true;
      record.bytes = buffer.length;
      record.sha256 = sha256(buffer);
    }
    entries.push(record);
  }
  const manifest = { schema: SCHEMA, phase, createdAt: now(), note, files: entries };
  fs.writeFileSync(path.join(dir, 'manifest.json'), JSON.stringify(manifest, null, 2) + '\n');
  return { ok: true, phase, dir: path.relative(root, dir).split(path.sep).join('/'), files: entries.length, existed: entries.filter((entry) => entry.existed).length };
}

export function restoreSnapshot({ root, phase, dryRun = false }) {
  const manifest = readManifest(root, phase);
  const actions = [];
  for (const entry of manifest.files) {
    const target = path.join(root, ...entry.path.split('/'));
    if (entry.existed) {
      const backup = copyPath(root, phase, entry.path);
      if (!fs.existsSync(backup)) fail('快照缺文件：' + entry.path, 1);
      const buffer = fs.readFileSync(backup);
      if (sha256(buffer) !== entry.sha256) fail('快照文件被改动：' + entry.path, 1);
      const changed = !fs.existsSync(target) || sha256(fs.readFileSync(target)) !== entry.sha256;
      actions.push({ path: entry.path, action: changed ? 'restore' : 'unchanged' });
      if (!dryRun && changed) {
        fs.mkdirSync(path.dirname(target), { recursive: true });
        fs.writeFileSync(target, buffer);
      }
    } else {
      const exists = fs.existsSync(target);
      actions.push({ path: entry.path, action: exists ? 'delete' : 'absent' });
      if (!dryRun && exists) fs.rmSync(target, { force: true });
    }
  }
  return { ok: true, phase, dryRun, actions, restored: actions.filter((item) => item.action === 'restore').length, deleted: actions.filter((item) => item.action === 'delete').length };
}

export function verifySnapshot({ root, phase }) {
  const manifest = readManifest(root, phase);
  const problems = [];
  for (const entry of manifest.files) {
    if (!entry.existed) continue;
    const backup = copyPath(root, phase, entry.path);
    if (!fs.existsSync(backup)) problems.push({ path: entry.path, problem: 'missing' });
    else if (sha256(fs.readFileSync(backup)) !== entry.sha256) problems.push({ path: entry.path, problem: 'hash-mismatch' });
  }
  return { ok: problems.length === 0, phase, files: manifest.files.length, problems };
}

export function diffSnapshot({ root, phase }) {
  const manifest = readManifest(root, phase);
  const files = manifest.files.map((entry) => {
    const target = path.join(root, ...entry.path.split('/'));
    const exists = fs.existsSync(target);
    if (!entry.existed) return { path: entry.path, state: exists ? 'added' : 'absent' };
    if (!exists) return { path: entry.path, state: 'deleted' };
    const hash = sha256(fs.readFileSync(target));
    return { path: entry.path, state: hash === entry.sha256 ? 'same' : 'modified' };
  });
  return { ok: true, phase, files };
}

export function listSnapshots({ root }) {
  const dir = path.join(root, STORE_REL);
  if (!fs.existsSync(dir)) return { ok: true, snapshots: [] };
  const snapshots = fs.readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && PHASE_PATTERN.test(entry.name))
    .map((entry) => {
      try {
        const manifest = readManifest(root, entry.name);
        return { phase: entry.name, createdAt: manifest.createdAt, note: manifest.note, files: manifest.files.length };
      } catch {
        return { phase: entry.name, createdAt: null, note: '', files: 0, corrupt: true };
      }
    })
    .sort((a, b) => String(a.phase).localeCompare(String(b.phase)));
  return { ok: true, snapshots };
}

export function run(argv, cwd = process.cwd()) {
  const args = parseArgs(argv, cwd);
  if (args.help) return { help: HELP };
  if (args.command === 'save') return saveSnapshot({ root: args.root, phase: args.phase, files: args.files, note: args.note });
  if (args.command === 'restore') return restoreSnapshot({ root: args.root, phase: args.phase, dryRun: args.dryRun });
  if (args.command === 'verify') return verifySnapshot({ root: args.root, phase: args.phase });
  if (args.command === 'diff') return diffSnapshot({ root: args.root, phase: args.phase });
  return listSnapshots({ root: args.root });
}

function renderHuman(result) {
  if (result.help) return result.help;
  if (result.phase && result.actions) {
    const lines = [(result.dryRun ? '[dry-run] ' : '') + 'restore ' + result.phase + '：restore=' + result.restored + ' delete=' + result.deleted];
    for (const item of result.actions) lines.push('  ' + item.action.padEnd(9) + item.path);
    return lines.join('\n');
  }
  if (result.phase && result.files && Array.isArray(result.files) && result.files[0] && result.files[0].state) {
    const lines = ['diff ' + result.phase];
    for (const item of result.files) lines.push('  ' + item.state.padEnd(9) + item.path);
    return lines.join('\n');
  }
  if (result.snapshots) return result.snapshots.length ? result.snapshots.map((item) => item.phase + '  ' + item.files + ' files  ' + item.note).join('\n') : '(no snapshots)';
  if (result.problems) return 'verify ' + result.phase + '：' + (result.ok ? 'OK' : 'FAIL') + ' (' + result.problems.length + ' problems)';
  return 'saved ' + result.phase + '：' + result.existed + '/' + result.files + ' files -> ' + result.dir;
}

function main() {
  let json = process.argv.includes('--json');
  try {
    const result = run(process.argv.slice(2));
    if (json) process.stdout.write(JSON.stringify(result, null, 2) + '\n');
    else process.stdout.write(renderHuman(result) + '\n');
    if (result.ok === false) process.exitCode = 1;
    if (result.help) process.exitCode = 0;
  } catch (error) {
    if (json) process.stdout.write(JSON.stringify({ ok: false, error: error.message }, null, 2) + '\n');
    else process.stderr.write('phase-backup: ' + error.message + '\n');
    process.exitCode = error.exitCode || 1;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
