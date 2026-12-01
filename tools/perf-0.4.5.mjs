// tools/perf-0.4.5.mjs —— 0.4.5 性能基线：冷启动、warm status、注入面、包体。
// 只测量与报告，不修改环境；用于和 0.4.5 目标对比。
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';

const ROOT = path.resolve(import.meta.dirname, '..');
const NODE = process.execPath;
const CLI = path.join(ROOT, 'cli', 'bridge.mjs');

function p50(values) {
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.floor(sorted.length / 2)];
}

function run(args, env = {}) {
  const started = process.hrtime.bigint();
  const result = spawnSync(NODE, [CLI, ...args], {
    cwd: ROOT,
    env: { ...process.env, BB_NO_PROBE: '1', ...env },
    encoding: 'utf8',
    timeout: 30000,
  });
  const ms = Number(process.hrtime.bigint() - started) / 1e6;
  return { ms, code: result.status, stdout: result.stdout, stderr: result.stderr };
}

const cold = [];
for (let i = 0; i < 7; i += 1) cold.push(run(['--version']).ms);

const home = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-perf-'));
const env = { BB_HOME: home, BB_PORT: '53977' };
const warm = [];
for (let i = 0; i < 5; i += 1) warm.push(run(['status', '--json'], env).ms);

const manifest = JSON.parse(fs.readFileSync(path.join(ROOT, 'extension', 'manifest.json'), 'utf8'));
const staticScripts = (manifest.content_scripts || []).flatMap((entry) => entry.js || []);
const staticBytes = staticScripts.reduce((sum, file) => {
  try { return sum + fs.statSync(path.join(ROOT, 'extension', file)).size; } catch { return sum; }
}, 0);

const dist = path.join(ROOT, 'dist');
const packages = fs.existsSync(dist)
  ? fs.readdirSync(dist).filter((name) => /^BridgeDeck-cli-.*\.(zip|tar\.gz)$/.test(name)).map((name) => ({
    name,
    bytes: fs.statSync(path.join(dist, name)).size,
  })).sort((a, b) => b.bytes - a.bytes).slice(0, 5)
  : [];

const report = {
  at: new Date().toISOString(),
  coldStartP50Ms: Math.round(p50(cold)),
  coldStartSamplesMs: cold.map((value) => Math.round(value)),
  warmStatusP50Ms: Math.round(p50(warm)),
  warmStatusSamplesMs: warm.map((value) => Math.round(value)),
  staticContentScripts: staticScripts,
  staticContentScriptBytes: staticBytes,
  packages,
  targets: {
    coldStartP50Ms: 60,
    warmCommandP50Ms: 30,
    unixPackageBytes: 35 * 1024 * 1024,
    nonAgentInjection: 'bootstrap only',
  },
};

console.log(JSON.stringify(report, null, 2));
try { fs.rmSync(home, { recursive: true, force: true }); } catch { /* ignore */ }
