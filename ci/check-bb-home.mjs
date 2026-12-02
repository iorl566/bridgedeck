// ci/check-bb-home.mjs —— 防止「BB_HOME 被写进用户主目录」这类事故的静态检查。
//
// 背景（本仓库真实发生过两次）：
//   PowerShell 变量名大小写不敏感，而 `$HOME` 是只读自动变量。脚本里写
//       $home = Join-Path $tmp 'home'; $env:BB_HOME = $home
//   时 `$home = ...` 会报「无法覆盖变量 HOME」，但脚本继续执行，
//   此时 `$home` 仍然是用户主目录，于是 `BB_HOME` 落到了 `C:\Users\<user>`，
//   daemon 把 ledger/audit/sessions/daemon.log 写进了用户主目录根部。
//
// 本检查只针对**已证实会导致该事故的写法**，不做泛化风格检查（避免误报噪音让人关掉它）。
//
// 用法：
//   node ci/check-bb-home.mjs            # 人读
//   node ci/check-bb-home.mjs --json     # 机器可读
// 退出码：0 通过；1 发现风险写法。

import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const asJson = process.argv.includes('--json');

const SKIP_DIRS = new Set(['.git', 'node_modules', '.toolchains', 'target', '.tmp', '.ref', 'ref', 'dist', 'vendor']);

function walk(dir, out = []) {
  let entries;
  try {
    entries = fs.readdirSync(dir, { withFileTypes: true });
  } catch {
    return out;
  }
  for (const entry of entries) {
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      walk(path.join(dir, entry.name), out);
    } else if (entry.isFile() && /\.(ps1|mjs|js)$/i.test(entry.name)) {
      out.push(path.join(dir, entry.name));
    }
  }
  return out;
}

/** 规则：只覆盖已证实的事故路径。 */
const RULES = [
  {
    id: 'ps-home-var',
    // `$home = ...` / `$Home = ...`（大小写不敏感；`$homeDir` 不算，因为它不是只读变量）
    test: (line, file) => (/\.ps1$/i.test(file) ? /\$home\s*=/i.test(line) : false),
    message: '禁止把 PowerShell 变量命名为 $home（大小写不敏感，撞只读自动变量 $HOME）：改用 $bbHome 或直接内联路径',
  },
  {
    id: 'ps-bbhome-profile',
    test: (line, file) => (/\.ps1$/i.test(file) ? /\$env:BB_HOME\s*=\s*\$env:USERPROFILE\s*(;|$)/i.test(line) : false),
    message: '禁止把 BB_HOME 设成用户主目录根部（$env:USERPROFILE），必须是子目录或临时目录',
  },
  {
    id: 'ps-bbhome-homevar',
    test: (line, file) => (/\.ps1$/i.test(line) ? /\$env:BB_HOME\s*=\s*\$home\b/i.test(line) : false),
    message: '禁止把 BB_HOME 赋值为 $home（该变量可能仍是用户主目录）',
  },
  {
    id: 'js-bbhome-process-home',
    test: (line) => /BB_HOME\s*[:=]\s*[^,\n]*process\.env\.HOME\b/.test(line),
    message: '禁止把 BB_HOME 设为 process.env.HOME（用户主目录根部）',
  },
];

const files = walk(ROOT);
const findings = [];
for (const file of files) {
  let text;
  try {
    text = fs.readFileSync(file, 'utf8');
  } catch {
    continue;
  }
  const lines = text.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i];
    if (!line || line.trimStart().startsWith('//') || line.trimStart().startsWith('#')) continue;
    for (const rule of RULES) {
      if (rule.test(line, file)) {
        findings.push({
          rule: rule.id,
          file: path.relative(ROOT, file),
          line: i + 1,
          snippet: line.trim().slice(0, 160),
          message: rule.message,
        });
      }
    }
  }
}

const report = {
  schema: 'bridge.bb-home-guard/1',
  scannedFiles: files.length,
  findings,
  verdict: findings.length ? 'FAIL' : 'PASS',
};

if (asJson) {
  process.stdout.write(JSON.stringify(report, null, 2) + '\n');
} else {
  console.log(`BB_HOME 事故防护检查：${report.verdict}（扫描 ${files.length} 个 .ps1/.mjs/.js）`);
  if (findings.length) {
    console.log('');
    for (const f of findings) {
      console.log(`  ${f.file}:${f.line}  [${f.rule}]`);
      console.log(`      ${f.snippet}`);
      console.log(`      → ${f.message}`);
    }
  } else {
    console.log('未发现「$home 变量」或「BB_HOME 指向用户主目录」的写法。');
  }
}

process.exitCode = findings.length ? 1 : 0;
