// 生成 W0 阶段的安全 CLI 输入（帮助/版本/参数错误），供 rust-anything app record 使用。
// 说明：只调 help/version/缺参路径，不触发 daemon、浏览器或任何写操作。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const full = JSON.parse(fs.readFileSync(path.join(root, 'protocol', 'cli-commands.full.json'), 'utf8'));
const specs = JSON.parse(fs.readFileSync(path.join(root, 'protocol', 'cli-commands.json'), 'utf8'));
const commands = [...new Set([...full.commands.map((c) => c.name), ...specs.commands.map((c) => c.name)])].sort();
const env = { BB_HOME: '.ra-home', BB_AUTO_START: '0' };
const slug = (name) => name.replace(/[^a-z0-9]+/gi, '-').replace(/^-+|-+$/g, '').toLowerCase() || 'root';
const cases = [];
const seen = new Set();
const add = (name, args) => {
  const key = JSON.stringify(args);
  if (seen.has(key)) return;
  seen.add(key);
  cases.push({ name, args, env });
};

add('version-long', ['--version']);
add('version-short', ['-v']);
add('version-word', ['version']);
add('version-json', ['--version', '--json']);
add('version-quiet', ['--version', '--quiet']);
add('help-long', ['--help']);
add('help-short', ['-h']);
add('no-args', []);
add('unknown-command', ['nosuchcommand']);
add('bad-flag', ['--no-such-flag']);
add('exec-missing-source', ['exec']);
add('plan-missing-steps', ['plan']);
add('video-missing-action', ['video']);

for (const command of commands) {
  add('help-' + slug(command), [...command.split(' '), '--help']);
}

fs.writeFileSync(
  path.join(path.dirname(fileURLToPath(import.meta.url)), 'app-cases-inputs.jsonl'),
  cases.map((c) => JSON.stringify(c)).join('\n') + '\n',
  'utf8',
);
console.log(`app-cases-inputs: ${cases.length} cases`);
