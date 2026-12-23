#!/usr/bin/env node
// tools/commit-msg-check.mjs —— 提交信息与提交身份检查（中性提交历史门禁）。
//
// 检查内容：
//   1) 提交信息（含正文）：不得出现第三方/对照名称、外部版本与对比口径、内部任务编号/过程用语；
//   2) 提交者身份（作者/提交者姓名与邮箱）：不得使用第三方或 AI 工具名；
//   3) `--all` 时同时检查带注释 tag 的消息。
// 用法：
//   node tools/commit-msg-check.mjs --all            # 检查当前可达的全部提交与 tag（CI 用）
//   node tools/commit-msg-check.mjs --range A..B     # 只检查指定区间
//   node tools/commit-msg-check.mjs --file <path>    # 检查单条提交信息文件（commit-msg 钩子用）
// 词表与 tools/lib/brand-tokens.mjs 共用；提交信息专用规则见 COMMIT_EXTRA_PATTERNS / IDENTITY_PATTERNS。
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import {
  BRAND_TERMS,
  BRAND_PATTERNS,
  COMMIT_EXTRA_PATTERNS,
  IDENTITY_PATTERNS,
  brandMatcher,
} from './lib/brand-tokens.mjs';

const TOKEN_MATCHERS = [
  ...BRAND_TERMS.reference.map((term) => ({ group: 'name', term, re: brandMatcher(term) })),
  ...BRAND_TERMS.thirdParty.map((term) => ({ group: 'name', term, re: brandMatcher(term) })),
];
const PROCESS_MATCHERS = BRAND_PATTERNS.map((pattern) => ({ group: 'process', term: pattern, re: new RegExp(pattern) }));
const EXTRA_MATCHERS = COMMIT_EXTRA_PATTERNS.map((pattern) => ({ group: 'message', term: pattern, re: new RegExp(pattern) }));
const IDENTITY_MATCHERS = IDENTITY_PATTERNS.map((pattern) => ({ group: 'identity', term: pattern, re: new RegExp(pattern, 'i') }));

/** 检查一段提交信息；返回 [{ group, term, line, text }]。 */
export function checkMessage(text) {
  const hits = [];
  const lines = String(text == null ? '' : text).split(/\r?\n/);
  for (const { group, term, re } of [...TOKEN_MATCHERS, ...PROCESS_MATCHERS, ...EXTRA_MATCHERS]) {
    for (let i = 0; i < lines.length; i += 1) {
      if (re.test(lines[i])) hits.push({ group, term, line: i + 1, text: lines[i].trim().slice(0, 160) });
    }
  }
  return hits;
}

/** 检查提交者身份（姓名/邮箱）；返回 [{ group, term, text }]。 */
export function checkIdentity(name, email) {
  const hits = [];
  const value = String(name == null ? '' : name) + ' <' + String(email == null ? '' : email) + '>';
  for (const term of [...BRAND_TERMS.reference, ...BRAND_TERMS.thirdParty]) {
    if (brandMatcher(term).test(value)) hits.push({ group: 'identity', term, text: value.slice(0, 160) });
  }
  for (const { term, re } of IDENTITY_MATCHERS) {
    if (re.test(value)) hits.push({ group: 'identity', term, text: value.slice(0, 160) });
  }
  return hits;
}

function gitText(args) {
  return execFileSync('git', args, { encoding: 'utf8', maxBuffer: 128 * 1024 * 1024 });
}

function parseLog(raw) {
  const commits = [];
  for (const chunk of String(raw).split('\x1e')) {
    if (!chunk.trim()) continue;
    const parts = chunk.replace(/^\r?\n/, '').split('\x1f');
    if (parts.length < 6) continue;
    const [sha, an, ae, cn, ce, ...rest] = parts;
    commits.push({ sha: sha.trim(), an, ae, cn, ce, message: rest.join('\x1f') });
  }
  return commits;
}

/** 收集提交（--all 或指定区间），检查提交信息与身份；返回 { commits, hits }。 */
export function checkCommits({ all = false, range = '' } = {}) {
  const args = ['log', '--format=%H%x1f%an%x1f%ae%x1f%cn%x1f%ce%x1f%B%x1e'];
  if (!all && range) args.push(range);
  else args.push('--all');
  const commits = parseLog(gitText(args));
  const hits = [];
  for (const c of commits) {
    for (const hit of checkMessage(c.message)) hits.push({ ...hit, sha: c.sha, kind: 'commit' });
    for (const hit of checkIdentity(c.an, c.ae)) hits.push({ ...hit, sha: c.sha, kind: 'author' });
    for (const hit of checkIdentity(c.cn, c.ce)) hits.push({ ...hit, sha: c.sha, kind: 'committer' });
  }
  return { commits, hits };
}

/** 收集带注释 tag 的消息并检查；返回 { tags, hits }。 */
export function checkTags() {
  const list = gitText(['for-each-ref', 'refs/tags', '--format=%(objecttype)%09%(refname:short)']);
  const tags = [];
  const hits = [];
  for (const line of list.split(/\r?\n/)) {
    if (!line.includes('\t')) continue;
    const [type, name] = line.split('\t');
    if (type !== 'tag' || !name) continue;
    const message = gitText(['for-each-ref', '--format=%(contents)', 'refs/tags/' + name]);
    tags.push({ name, message });
    for (const hit of checkMessage(message)) hits.push({ ...hit, tag: name, kind: 'tag' });
  }
  return { tags, hits };
}

function report(label, hits, where) {
  if (!hits.length) return 0;
  console.error(label + ' FAIL（' + hits.length + ' 处）');
  for (const hit of hits.slice(0, 40)) {
    const id = hit.sha ? hit.sha.slice(0, 7) : (hit.tag || where || '');
    const kind = hit.kind ? '[' + hit.kind + ']' : '';
    console.error('  ' + id + ' ' + kind + ' [' + hit.group + ':' + hit.term + '] ' + String(hit.text || '').slice(0, 140));
  }
  if (hits.length > 40) console.error('  … 其余 ' + (hits.length - 40) + ' 处省略');
  return 1;
}

/** CLI 入口；返回退出码。 */
export function main(argv = process.argv.slice(2)) {
  const fileIndex = argv.indexOf('--file');
  if (fileIndex >= 0) {
    const file = argv[fileIndex + 1];
    if (!file) { console.error('commit-msg-check: --file 需要路径'); return 2; }
    const text = fs.readFileSync(path.resolve(file), 'utf8');
    const hits = checkMessage(text);
    if (report('commit-msg-check', hits, file)) return 1;
    console.log('commit-msg-check: OK（单条提交信息）');
    return 0;
  }
  const rangeIndex = argv.indexOf('--range');
  const range = rangeIndex >= 0 ? (argv[rangeIndex + 1] || '') : '';
  const all = argv.includes('--all') || !range;
  const commits = checkCommits({ all, range });
  const tags = all ? checkTags() : { tags: [], hits: [] };
  const hits = [...commits.hits, ...tags.hits];
  if (report('commit-msg-check', hits, range)) return 1;
  console.log('commit-msg-check: OK（' + commits.commits.length + ' 条提交' + (all ? ' / ' + tags.tags.length + ' 个 tag' : '') + '，0 命中）');
  return 0;
}

const isMain = process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url;
if (isMain) process.exitCode = main();
