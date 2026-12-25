#!/usr/bin/env node
// tools/firefox-pair.mjs — Firefox 标准模式启动/安装助手。
//
// 作用：用 --remote-debugging-port 启动一个 Firefox 临时 profile，通过 WebDriver BiDi 安装
// 未签名的 BridgeDeck Firefox 扩展（临时 addon），随后释放 BiDi 会话，让扩展只走标准模式连接 daemon。
//
// 限制（务必阅读 docs/firefox.md）：
// - Firefox 发行版不允许安装未签名扩展；本助手用临时 addon + RemoteAgent，因此 navigator.webdriver=true；
// - 不支持 Enhanced Mode（可信输入/emulate/原生视频等需要 daemon 侧 BiDi，见 docs/firefox.md）；
// - 退出后 Firefox 继续运行；临时 addon 在 Firefox 重启后消失，需要重新运行本助手。
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const argv = process.argv.slice(2);
const arg = (name, fallback) => {
  const index = argv.indexOf('--' + name);
  return index >= 0 && argv[index + 1] ? argv[index + 1] : fallback;
};
const flag = (name) => argv.includes('--' + name);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const firefoxBin = arg('firefox') || process.env.FIREFOX
  || ['C:/Program Files/Mozilla Firefox/firefox.exe', 'C:/Program Files (x86)/Mozilla Firefox/firefox.exe', '/usr/bin/firefox', '/usr/lib/firefox/firefox', '/Applications/Firefox.app/Contents/MacOS/firefox'].find((item) => fs.existsSync(item));
if (!firefoxBin || !fs.existsSync(firefoxBin)) {
  console.error('找不到 Firefox；请用 --firefox <path> 或设置 FIREFOX。');
  process.exit(2);
}
const biDiPort = Number(arg('port', '9345'));
const daemonPort = Number(arg('daemon-port', '52900'));
const xpi = path.resolve(arg('xpi', path.join(ROOT, 'dist', 'bridge-firefox.xpi')));
const headless = flag('headless');

if (!fs.existsSync(xpi)) {
  const esbuild = arg('esbuild') || process.env.ESBUILD || 'esbuild';
  console.error('未找到 ' + xpi + '，用 tools/build-firefox-extension.mjs 构建（需要 esbuild）…');
  const built = spawnSync(process.execPath, [path.join(ROOT, 'tools', 'build-firefox-extension.mjs'), '--port', String(daemonPort), '--esbuild', esbuild, '--out', xpi, '--force'], { stdio: 'inherit' });
  if (built.status !== 0) {
    console.error('构建 Firefox 扩展失败：请安装 esbuild 或先运行 npm run build:extension:firefox -- --out dist/bridge-firefox.xpi');
    process.exit(1);
  }
}

const profile = path.resolve(arg('profile', path.join(os.tmpdir(), 'bridge-firefox-profile-' + Date.now())));
fs.mkdirSync(profile, { recursive: true });
fs.writeFileSync(path.join(profile, 'user.js'), [
  'user_pref("browser.startup.page", 0);',
  'user_pref("browser.startup.homepage", "about:blank");',
  'user_pref("remote.prefs.recommended", false);',
  'user_pref("devtools.console.stdout.content", true);',
].join('\n') + '\n');

const firefox = spawn(firefoxBin, [
  '--no-remote', '--profile', profile, '--remote-debugging-port', String(biDiPort),
  ...(headless ? ['--headless'] : []),
], { detached: true, stdio: 'ignore' });
firefox.unref();

function connectBiDi(port, timeoutMs = 15000) {
  return new Promise((resolve, reject) => {
    const started = Date.now();
    const tryConnect = () => {
      const ws = new WebSocket('ws://127.0.0.1:' + port + '/session');
      const timer = setTimeout(() => {
        try { ws.close(); } catch { /* ignore */ }
        if (Date.now() - started > timeoutMs) reject(new Error('连接 Firefox RemoteAgent 超时'));
        else setTimeout(tryConnect, 400);
      }, 1000);
      ws.addEventListener('open', () => {
        clearTimeout(timer);
        resolve(ws);
      }, { once: true });
      ws.addEventListener('error', () => {
        clearTimeout(timer);
        try { ws.close(); } catch { /* ignore */ }
        if (Date.now() - started > timeoutMs) reject(new Error('连接 Firefox RemoteAgent 失败（' + port + '）'));
        else setTimeout(tryConnect, 400);
      }, { once: true });
    };
    tryConnect();
  });
}

const ws = await connectBiDi(biDiPort);
let nextId = 1;
const pending = new Map();
ws.addEventListener('message', (event) => {
  let message;
  try { message = JSON.parse(String(event.data)); } catch { return; }
  if (message.id && pending.has(message.id)) {
    const entry = pending.get(message.id);
    pending.delete(message.id);
    clearTimeout(entry.timer);
    if (message.type === 'error') entry.reject(new Error((message.error && message.error.message) || 'BiDi error'));
    else entry.resolve(message.result);
  }
});
const bidi = (method, params = {}) => new Promise((resolve, reject) => {
  const id = nextId++;
  const timer = setTimeout(() => {
    pending.delete(id);
    reject(new Error('BiDi 超时：' + method));
  }, 30000);
  pending.set(id, { resolve, reject, timer });
  ws.send(JSON.stringify({ id, method, params }));
});

try {
  await bidi('session.new', { capabilities: { alwaysMatch: {} } });
  await bidi('webExtension.install', { extensionData: { type: 'path', path: xpi } });
  await bidi('session.end', {}).catch(() => {});
  ws.close();
  console.log(JSON.stringify({
    ok: true,
    firefox: firefoxBin,
    profile,
    biDiPort,
    daemonPort,
    xpi,
    note: 'Firefox 已启动并安装临时扩展；请确保 daemon 运行（bridge status 会自动拉起），然后用 bridge browsers 确认。重启 Firefox 后临时扩展会消失。',
  }, null, 2));
  process.exit(0);
} catch (error) {
  console.error('Firefox 配对失败：' + ((error && error.message) || error));
  try { ws.close(); } catch { /* ignore */ }
  process.exit(1);
}
