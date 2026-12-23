// 生成 `rust/bb-cli/src/help-data.json`：从当前 Node CLI 捕获主帮助、各主题帮助与命令→帮助映射。
// 只运行 `--help`（不触达 daemon/浏览器），使用隔离 BB_HOME 与禁用自动拉起。
import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (p) => JSON.parse(fs.readFileSync(path.join(root, 'protocol', p), 'utf8'));
const full = read('cli-commands.full.json');
const specs = read('cli-commands.json');
const commands = [...new Set([...full.commands.map((c) => c.name), ...specs.commands.map((c) => c.name)])].sort();
const topicByCommand = new Map(specs.commands.map((c) => [c.name, c.topic]));
const topics = [...new Set(specs.commands.map((c) => c.topic))].sort();

const home = path.join(root, '.tmp', 'gen-help-home');
fs.rmSync(home, { recursive: true, force: true });
fs.mkdirSync(home, { recursive: true });
const env = {
  ...process.env,
  BB_HOME: home,
  BB_AUTO_START: '0',
  BB_NO_PROBE: '1',
  BB_PORT: '1',
};
const envKeys = Object.keys(env).filter((k) => k.startsWith('BB_') && !['BB_HOME', 'BB_AUTO_START', 'BB_NO_PROBE', 'BB_PORT'].includes(k));
for (const key of envKeys) delete env[key];

function run(args) {
  const result = spawnSync(process.execPath, [path.join(root, 'cli', 'bridge.mjs'), ...args], {
    cwd: root,
    env,
    encoding: 'utf8',
    timeout: 20000,
    windowsHide: true,
  });
  if (result.status !== 0) {
    throw new Error(`bridge ${args.join(' ')} exit ${result.status}: ${(result.stderr || '').slice(0, 200)}`);
  }
  return result.stdout;
}

const texts = [];
const byHash = new Map();
function intern(text) {
  const key = crypto.createHash('sha256').update(text, 'utf8').digest('hex');
  if (!byHash.has(key)) {
    byHash.set(key, texts.length);
    texts.push(text);
  }
  return byHash.get(key);
}

const main = run(['--help']);
const mainIndex = intern(main);
const commandIndex = {};
for (const command of commands) {
  commandIndex[command] = intern(run([...command.split(' '), '--help']));
}
const topicIndex = {};
for (const topic of topics) {
  const command = specs.commands.find((c) => c.topic === topic);
  if (command) topicIndex[topic] = intern(run([...command.name.split(' '), '--help']));
}
// `bridge help <method>`：按协议方法名生成参数帮助。
const methodNames = read('methods.json').methodNames || [];
const methodIndex = {};
for (const method of methodNames) {
  methodIndex[method] = intern(run(['help', method]));
}
fs.rmSync(home, { recursive: true, force: true });

const out = {
  schema: 'bridge.help-data/1',
  generator: 'rust/tools/gen-help-data.mjs',
  source: 'cli/ (Node CLI 0.4.6)',
  main: mainIndex,
  texts,
  commands: commandIndex,
  topics: topicIndex,
  methods: methodIndex,
};
fs.writeFileSync(path.join(root, 'rust', 'bb-cli', 'src', 'help-data.json'), JSON.stringify(out, null, 2) + '\n', 'utf8');
console.log(`help-data: commands=${commands.length}, topics=${topics.length}, methods=${methodNames.length}, unique texts=${texts.length}`);
