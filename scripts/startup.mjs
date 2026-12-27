import fs from 'node:fs';
import crypto from 'node:crypto';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const ROOT = process.cwd();
const targets = [
  { id: 'bridge', label: 'BridgeDeck 0.5.4', exe: path.join(ROOT, 'bridge.exe') },
  { id: 'bsk', label: 'BSK 0.7.1', exe: path.join(ROOT, 'bsk.exe') },
];
const n = Number(process.env.N || 40);
const samples = Object.fromEntries(targets.map((t) => [t.id, []]));
for (let round = 0; round < n; round += 1) {
  for (const t of targets) {
    const started = process.hrtime.bigint();
    const r = spawnSync(t.exe, ['--version'], { cwd: ROOT, encoding: 'utf8', timeout: 30000, stdio: ['ignore', 'pipe', 'pipe'] });
    const ms = Number(process.hrtime.bigint() - started) / 1e6;
    if (r.status !== 0) throw new Error(`${t.id} --version failed: ${r.stderr || r.stdout}`);
    samples[t.id].push(Number(ms.toFixed(3)));
  }
}
const pct = (arr, p) => { const s = [...arr].sort((a, b) => a - b); return s[Math.min(s.length - 1, Math.max(0, Math.ceil((p / 100) * s.length) - 1))]; };
const out = { n, generatedAt: new Date().toISOString(), targets: {} };
for (const t of targets) {
  const arr = samples[t.id];
  out.targets[t.id] = {
    label: t.label,
    bytes: fs.statSync(t.exe).size,
    sha256: crypto.createHash('sha256').update(fs.readFileSync(t.exe)).digest('hex'),
    version: spawnSync(t.exe, ['--version'], { encoding: 'utf8' }).stdout.trim().split(/\r?\n/)[0],
    p50Ms: pct(arr, 50), p95Ms: pct(arr, 95), minMs: Math.min(...arr), maxMs: Math.max(...arr),
  };
}
out.ratioP50 = out.targets.bridge.p50Ms / out.targets.bsk.p50Ms;
fs.writeFileSync(path.join(ROOT, 'startup.json'), JSON.stringify(out, null, 2) + '\n');
console.log(JSON.stringify(out, null, 2));
