// tools/migration/fetch-ci-platform.mjs —— 从 GitHub Actions 拉取三平台 platform-evidence artifact。
//
// D9 需要 linux/macos/windows 三份 `reports/surpass/platform-<os>.json`；这些文件由 CI 矩阵
// （rust-ci.yml 的 platform-evidence job，见 tools/migration/platform-evidence.mjs --ci）产出，
// 本机没有 linux/macos runner 时只能从 CI artifact 取。
//
// 用法：
//   GITHUB_TOKEN=... node tools/migration/fetch-ci-platform.mjs                # 取 main 上最新一次成功/失败 run 的产物
//   GITHUB_TOKEN=... node tools/migration/fetch-ci-platform.mjs --run 46877996021
//
// 说明：token 只用于 GitHub API（仓库 Actions 读权限）。脚本不把 token 写盘；下载的 artifact 解压后
// 只把 `platform-*.json` 落到 reports/surpass/，其余日志文件忽略。
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const ROOT = path.resolve(import.meta.dirname, '..', '..');
const OUT_DIR = path.join(ROOT, 'reports', 'surpass');
const REPO = process.env.GH_REPO || 'iorl566/bridgedeck';
const TOKEN = process.env.GITHUB_TOKEN || process.env.GH_TOKEN || '';
const API = 'https://api.github.com';

if (!TOKEN) {
  console.error('缺少 GITHUB_TOKEN（需要 Actions 读取权限）');
  process.exit(2);
}

function argValue(name) {
  const index = process.argv.indexOf(name);
  return index >= 0 ? process.argv[index + 1] : '';
}

async function api(pathname) {
  const response = await fetch(API + pathname, {
    headers: {
      Authorization: `Bearer ${TOKEN}`,
      Accept: 'application/vnd.github+json',
      'X-GitHub-Api-Version': '2022-11-28',
    },
  });
  if (!response.ok) throw new Error(`GET ${pathname} → ${response.status} ${await response.text()}`);
  return response.json();
}

async function download(url) {
  const response = await fetch(url, {
    headers: { Authorization: `Bearer ${TOKEN}`, Accept: 'application/vnd.github+json' },
    redirect: 'follow',
  });
  if (!response.ok) throw new Error(`下载 artifact 失败：${response.status}`);
  return Buffer.from(await response.arrayBuffer());
}

/** 用系统 tar（bsdtar 支持 zip）解包 artifact；返回文件名 → 内容。 */
function unzipJson(buffer) {
  const tmp = fs.mkdtempSync(path.join(ROOT, '.tmp', 'ci-artifact-'));
  const zipPath = path.join(tmp, 'artifact.zip');
  const outDir = path.join(tmp, 'out');
  fs.writeFileSync(zipPath, buffer);
  fs.mkdirSync(outDir, { recursive: true });
  const result = spawnSync('tar', ['-xf', zipPath, '-C', outDir], { windowsHide: true });
  if (result.status !== 0) {
    throw new Error('tar 解包失败：' + String(result.stderr || result.error || '').slice(0, 300));
  }
  const files = new Map();
  const stack = [outDir];
  while (stack.length) {
    const current = stack.pop();
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) stack.push(full);
      else if (/\.json$/i.test(entry.name)) files.set(entry.name, fs.readFileSync(full));
    }
  }
  fs.rmSync(tmp, { recursive: true, force: true });
  return files;
}

const runId = argValue('--run');
let run = null;
if (runId) {
  run = await api(`/repos/${REPO}/actions/runs/${runId}`);
} else {
  const runs = await api(`/repos/${REPO}/actions/runs?per_page=30&branch=main`);
  run = (runs.workflow_runs || []).find((item) => item.name === 'Rust CI' && item.status === 'completed')
    || (runs.workflow_runs || []).find((item) => item.name === 'Rust CI');
}
if (!run) {
  console.error('找不到 Rust CI run');
  process.exit(1);
}
console.log(`run ${run.id} ${run.name} ${run.status}/${run.conclusion ?? '-'} sha=${(run.head_sha || '').slice(0, 7)}`);

const artifacts = await api(`/repos/${REPO}/actions/runs/${run.id}/artifacts?per_page=100`);
const targets = (artifacts.artifacts || []).filter((item) => /^platform-evidence-/.test(item.name));
if (!targets.length) {
  console.error('该 run 没有 platform-evidence artifact（job 可能没跑/失败前退出）');
  process.exit(1);
}
let saved = 0;
for (const artifact of targets) {
  const zip = await download(artifact.archive_download_url);
  const files = unzipJson(zip);
  for (const [name, data] of files) {
    if (!/^platform-(windows|linux|macos)\.json$/.test(name)) continue;
    const parsed = JSON.parse(data.toString('utf8'));
    if (parsed.ok !== true) {
      console.log(`跳过 ${name}（ok=false，保留本机/上一次真实通过证据）`);
      continue;
    }
    fs.mkdirSync(OUT_DIR, { recursive: true });
    fs.writeFileSync(path.join(OUT_DIR, name), `${JSON.stringify(parsed, null, 2)}\n`, 'utf8');
    console.log(`写入 reports/surpass/${name}（ok=${parsed.ok} platform=${parsed.platform}）`);
    saved += 1;
  }
}
if (!saved) {
  console.error('artifact 中没有 platform-*.json');
  process.exit(1);
}
