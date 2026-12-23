// 生成 `rust/bb-cli/src/schema-data.json`：捕获当前 `bridge schema --json` 的方法清单与逐方法详情。
// 只读协议、不触达 daemon/浏览器；使用隔离 BB_HOME。
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const home = path.join(root, '.tmp', 'gen-schema-home');
fs.rmSync(home, { recursive: true, force: true });
fs.mkdirSync(home, { recursive: true });
const env = { ...process.env, BB_HOME: home, BB_AUTO_START: '0', BB_NO_PROBE: '1', BB_PORT: '1' };
for (const key of Object.keys(env)) {
  if (key.startsWith('BB_') && !['BB_HOME', 'BB_AUTO_START', 'BB_NO_PROBE', 'BB_PORT'].includes(key)) delete env[key];
}

function run(args) {
  const result = spawnSync(process.execPath, [path.join(root, 'cli', 'bridge.mjs'), ...args], {
    cwd: root,
    env,
    encoding: 'utf8',
    timeout: 30000,
    windowsHide: true,
  });
  if (result.status !== 0) throw new Error(`bridge ${args.join(' ')} exit ${result.status}: ${(result.stderr || '').slice(0, 300)}`);
  return result.stdout;
}

const list = JSON.parse(run(['schema', '--json'])).result.methods;
const details = {};
for (const row of list) {
  details[row.method] = JSON.parse(run(['schema', row.method, '--json'])).result;
}
fs.rmSync(home, { recursive: true, force: true });
const out = {
  schema: 'bridge.schema-data/1',
  generator: 'rust/tools/gen-schema-data.mjs',
  source: 'cli/ (Node CLI 0.4.6)',
  methods: list,
  details,
};
fs.writeFileSync(path.join(root, 'rust', 'bb-cli', 'src', 'schema-data.json'), JSON.stringify(out) + '\n', 'utf8');
console.log(`schema-data: methods=${list.length}, details=${Object.keys(details).length}`);
