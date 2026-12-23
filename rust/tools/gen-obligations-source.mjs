// 生成 rust/obligations-source.toml：声明动态分派下检测不到的 commands / flags。
// 版本约束：当前 rust-anything 只接受 lang/entry/commands/flags；command 必须单词；
// flag 写作 `--name`（全局）或 `<command> --name`。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (p) => JSON.parse(fs.readFileSync(path.join(root, 'protocol', p), 'utf8'));
const full = read('cli-commands.full.json');
const specs = read('cli-commands.json');

const top = (name) => name.trim().split(/\s+/)[0];
const commands = [...new Set([...full.commands.map((c) => top(c.name)), ...specs.commands.map((c) => top(c.name))])].sort();
const flags = new Set();
for (const command of specs.commands) {
  for (const flag of Object.keys(command.flags || {})) flags.add(`${top(command.name)} --${flag}`);
}
const q = (s) => JSON.stringify(s);
const lines = [
  '# 由 rust/tools/gen-obligations-source.mjs 生成；勿手改。',
  '# 动态分派（cli/main.mjs switch + 命令表）使检测器无法枚举顶层命令/flag，故显式声明。',
  'lang = "ts"',
  'entry = ["cli/bridge.mjs"]',
  '',
  '# 顶层可调用命令（含别名）。',
  'commands = [',
  ...commands.map((c) => `  ${q(c)},`),
  ']',
  '',
  '# 顶层命令接受的 flag（来自协议冻结的命令规格）。',
  'flags = [',
  ...[...flags].sort().map((f) => `  ${q(f)},`),
  ']',
  '',
];
fs.writeFileSync(path.join(root, 'rust', 'obligations-source.toml'), lines.join('\n'), 'utf8');
console.log(`obligations-source: commands=${commands.length}, flags=${flags.size}`);
