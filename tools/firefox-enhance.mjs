#!/usr/bin/env node
// tools/firefox-enhance.mjs — Firefox Enhanced Mode 的本地 BiDi 代理 + 启动/安装助手。
//
// Firefox RemoteAgent 的 BiDi WebSocket 拒绝扩展页面的 Origin；外部实现由 daemon 侧连 BiDi。
// 这里用本地 Node 代理（不依赖 Rust daemon 改动）：
//   1. 启动 Firefox（临时 profile + --remote-debugging-port），BiDi 安装未签名 XPI；
//   2. 代理连接 RemoteAgent 并持有 BiDi 会话；
//   3. 在 --proxy-port 上开 WebSocket，扩展（firefox-bidi.js）通过代理使用 trusted 输入 / emulate。
//
// 限制：需要 Node 运行；Enhanced Mode 的 daemon 原生托管（browser enhance/status/restore-normal）仍未实现。
import http from 'node:http';
import crypto from 'node:crypto';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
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
function closeProfileFirefox(profile) {
  const escaped = String(profile).replace(/'/g, "''");
  try {
    if (process.platform === 'win32') {
      const script = "Get-CimInstance Win32_Process -Filter \"Name='firefox.exe'\" | Where-Object { $_.CommandLine -like '*" + escaped + "*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }";
      execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-Command', script], { stdio: 'ignore' });
    } else {
      execFileSync('pkill', ['-f', String(profile)], { stdio: 'ignore' });
    }
  } catch { /* 没有匹配进程时忽略 */ }
}

const firefoxBin = arg('firefox') || process.env.FIREFOX
  || ['C:/Program Files/Mozilla Firefox/firefox.exe', 'C:/Program Files (x86)/Mozilla Firefox/firefox.exe', '/usr/bin/firefox', '/usr/lib/firefox/firefox', '/Applications/Firefox.app/Contents/MacOS/firefox'].find((item) => fs.existsSync(item));
if (!firefoxBin || !fs.existsSync(firefoxBin)) {
  console.error('找不到 Firefox；请用 --firefox <path> 或设置 FIREFOX。');
  process.exit(2);
}
const biDiPort = Number(arg('port', '9345'));
const proxyPort = Number(arg('proxy-port', '9346'));
const daemonPort = Number(arg('daemon-port', '52900'));
const xpi = path.resolve(arg('xpi', path.join(ROOT, 'dist', 'bridge-firefox.xpi')));
const headless = flag('headless');
const statePath = arg('state', '');
const esbuild = arg('esbuild') || process.env.ESBUILD || 'esbuild';

if (!fs.existsSync(xpi)) {
  const built = spawnSync(process.execPath, [path.join(ROOT, 'tools', 'build-firefox-extension.mjs'), '--port', String(daemonPort), '--bidi-port', String(proxyPort), '--esbuild', esbuild, '--out', xpi, '--force'], { stdio: 'inherit' });
  if (built.status !== 0) {
    console.error('构建 Firefox 扩展失败：请安装 esbuild 或先构建 XPI。');
    process.exit(1);
  }
}

// ---------- BiDi 客户端（连接 Firefox RemoteAgent） ----------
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
      ws.addEventListener('open', () => { clearTimeout(timer); resolve(ws); }, { once: true });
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

async function main() {
  const profile = path.resolve(arg('profile', path.join(os.tmpdir(), 'bridge-firefox-enhanced-' + Date.now())));
  fs.mkdirSync(profile, { recursive: true });
  const userJsPath = path.join(profile, 'user.js');
  const userJsBackup = path.join(profile, 'user.js.bridge-backup');
  const profileMarker = path.join(profile, '.bridge-enhanced-marker.json');
  const previousUserJs = fs.existsSync(userJsPath) ? fs.readFileSync(userJsPath, 'utf8') : '';
  const prefsPath = path.join(profile, 'prefs.js');
  const prefsText = previousUserJs + '\n' + (fs.existsSync(prefsPath) ? fs.readFileSync(prefsPath, 'utf8') : '');
  if (/browser\.privatebrowsing\.autostart[^\n]*\btrue\b/.test(prefsText)) {
    throw new Error('enhance_unsupported: 永久隐私浏览（browser.privatebrowsing.autostart=true）profile 不支持 Enhanced Mode');
  }
  if (flag('force')) {
    closeProfileFirefox(profile);
    await sleep(1200);
  }
  if (previousUserJs && !fs.existsSync(userJsBackup)) fs.copyFileSync(userJsPath, userJsBackup);
  fs.writeFileSync(userJsPath, previousUserJs + [
    '// BridgeDeck Enhanced marker begin',
    'user_pref("browser.startup.page", 0);',
    'user_pref("browser.startup.homepage", "about:blank");',
    'user_pref("remote.prefs.recommended", false);',
    'user_pref("devtools.console.stdout.content", true);',
    '// BridgeDeck Enhanced marker end',
  ].join('\n') + '\n');
  fs.writeFileSync(profileMarker, JSON.stringify({ backup: fs.existsSync(userJsBackup), created: !previousUserJs }, null, 2));
  const firefox = spawn(firefoxBin, ['--no-remote', '--profile', profile, '--remote-debugging-port', String(biDiPort), ...(headless ? ['--headless'] : [])], { detached: true, stdio: 'ignore' });
  firefox.unref();

  // 1) 安装 XPI：使用一次性 BiDi 会话，装完释放，随后由代理接管。
  const installer = await connectBiDi(biDiPort);
  let installId = 1;
  const installPending = new Map();
  installer.addEventListener('message', (event) => {
    let msg; try { msg = JSON.parse(String(event.data)); } catch { return; }
    if (msg.id && installPending.has(msg.id)) { installPending.get(msg.id)(msg); installPending.delete(msg.id); }
  });
  const installCall = (method, params = {}) => new Promise((resolve, reject) => {
    const id = installId++;
    const timer = setTimeout(() => { installPending.delete(id); reject(new Error('BiDi 安装超时：' + method)); }, 30000);
    installPending.set(id, (msg) => { clearTimeout(timer); msg.type === 'error' ? reject(new Error((msg.error && msg.error.message) || 'BiDi error')) : resolve(msg.result); });
    installer.send(JSON.stringify({ id, method, params }));
  });
  await installCall('session.new', { capabilities: { alwaysMatch: {} } });
  await installCall('webExtension.install', { extensionData: { type: 'path', path: xpi } });
  await installCall('session.end', {}).catch(() => {});
  try { installer.close(); } catch { /* ignore */ }
  await sleep(500);

  // 2) 代理持有 Enhanced BiDi 会话。
  const bidi = await connectBiDi(biDiPort);
  let bidiNextId = 1;
  const bidiPending = new Map();
  const eventListeners = new Set();
  bidi.addEventListener('message', (event) => {
    let msg; try { msg = JSON.parse(String(event.data)); } catch { return; }
    if (msg.id && bidiPending.has(msg.id)) {
      const entry = bidiPending.get(msg.id);
      bidiPending.delete(msg.id);
      entry(msg);
      return;
    }
    if (msg.method) {
      for (const listener of eventListeners) {
        try { listener(msg); } catch { /* ignore */ }
      }
    }
  });
  const bidiCall = (method, params = {}) => new Promise((resolve, reject) => {
    const id = bidiNextId++;
    const timer = setTimeout(() => { bidiPending.delete(id); reject(new Error('BiDi 超时：' + method)); }, 30000);
    bidiPending.set(id, (msg) => { clearTimeout(timer); msg.type === 'error' ? reject(new Error(JSON.stringify(msg.error || msg))) : resolve(msg.result); });
    bidi.send(JSON.stringify({ id, method, params }));
  });
  // 关键：unhandledPromptBehavior=ignore，避免 BiDi 会话自动 dismiss 原生 prompt（beforeunload 等），
  // 让扩展先收到 browsingContext.userPromptOpened 再决定 accept/dismiss。
  await bidiCall('session.new', {
    capabilities: {
      alwaysMatch: {
        unhandledPromptBehavior: {
          default: 'ignore',
          alert: 'ignore',
          confirm: 'ignore',
          prompt: 'ignore',
          beforeUnload: 'ignore',
        },
      },
    },
  });
  await bidiCall('session.subscribe', { events: ['browsingContext.userPromptOpened', 'log.entryAdded', 'browsingContext.contextCreated', 'browsingContext.contextDestroyed'] }).catch(() => {});

  // 3) 极简 WebSocket 服务端（扩展只连本机回环）。
  const clients = new Set();
  function wsFrame(opcode, payload) {
    const data = Buffer.isBuffer(payload) ? payload : Buffer.from(String(payload), 'utf8');
    const len = data.length;
    let header;
    if (len < 126) { header = Buffer.from([0x80 | opcode, len]); }
    else if (len < 65536) { header = Buffer.alloc(4); header[0] = 0x80 | opcode; header[1] = 126; header.writeUInt16BE(len, 2); }
    else { header = Buffer.alloc(10); header[0] = 0x80 | opcode; header[1] = 127; header.writeBigUInt64BE(BigInt(len), 2); }
    return Buffer.concat([header, data]);
  }
  function sendClient(socket, text) {
    try { socket.write(wsFrame(1, text)); } catch { /* ignore */ }
  }
  function handleClientMessage(socket, text) {
    let msg; try { msg = JSON.parse(text); } catch { return; }
    const id = msg.id;
    const reply = (payload) => sendClient(socket, JSON.stringify(payload));
    if (msg.method === 'session.new') { reply({ type: 'success', id, result: { sessionId: 'bridge-bidi-proxy' } }); return; }
    if (msg.method === 'session.end') { reply({ type: 'success', id, result: {} }); return; }
    if (msg.method === 'session.subscribe') { reply({ type: 'success', id, result: {} }); return; }
    // 其余命令转发给 RemoteAgent（保留扩展请求 id，事件广播给所有扩展连接）。
    bidiCall(msg.method, msg.params || {}).then(
      (result) => reply({ type: 'success', id, result }),
      (error) => reply({ type: 'error', id, error: { code: 'bidi_error', message: String((error && error.message) || error) } }),
    );
  }
  // 原生 BiDi screencast（Firefox 158+ WebM 文件）由 helper 读写文件，扩展经本地 HTTP 调用。
  const nativeVideoDir = path.join(os.tmpdir(), 'bridge-native-videos');
  try { fs.mkdirSync(nativeVideoDir, { recursive: true }); } catch { /* ignore */ }
  const readBody = (req) => new Promise((resolve) => {
    let text = '';
    req.on('data', (chunk) => { text += String(chunk); });
    req.on('end', () => resolve(text));
  });
  const server = http.createServer(async (req, res) => {
    if (req.method === 'POST' && (req.url === '/native-video/start' || req.url === '/native-video/stop')) {
      const send = (payload) => {
        res.writeHead(200, { 'content-type': 'application/json; charset=utf-8', 'access-control-allow-origin': '*' });
        res.end(JSON.stringify(payload));
      };
      try {
        const body = JSON.parse((await readBody(req)) || '{}');
        if (req.url === '/native-video/start') {
          const frameRate = Math.max(1, Math.min(30, Number(body.frameRate) || 15));
          const build = (folder) => ({ context: body.context, video: { frameRate }, ...(folder ? { destinationFolder: folder } : {}) });
          let result;
          try {
            result = await bidiCall('browsingContext.startScreencast', build(nativeVideoDir));
          } catch (error) {
            const message = String((error && error.message) || error);
            if (/invalid argument/i.test(message)) {
              result = await bidiCall('browsingContext.startScreencast', build(null));
            } else {
              throw error;
            }
          }
          const filePath = result && (result.path || result.filePath || null);
          const screencast = result && (result.screencast || result.id || null);
          if (!filePath || !screencast) throw new Error('原生 screencast 未返回 path/screencast：' + JSON.stringify(result || {}));
          send({ ok: true, path: filePath, screencast, frameRate, context: body.context });
          return;
        }
        // stop：Firefox 162 需要 screencast id（与外部实现一致）；停止后等待文件落盘。
        const stopParams = body.screencast ? { screencast: body.screencast } : { context: body.context };
        await bidiCall('browsingContext.stopScreencast', stopParams).catch(() => {});
        const filePath = String(body.path || '');
        let bytes = Buffer.alloc(0);
        for (let i = 0; i < 20; i += 1) {
          if (filePath && fs.existsSync(filePath)) {
            const size = fs.statSync(filePath).size;
            if (size > 0) { bytes = fs.readFileSync(filePath); break; }
          }
          await sleep(150);
        }
        send({ ok: bytes.length > 0, size: bytes.length, bytesBase64: bytes.toString('base64'), mime: 'video/webm', path: filePath, error: bytes.length ? null : '原生录制文件为空或不存在' });
      } catch (error) {
        send({ ok: false, error: String((error && error.message) || error) });
      }
      return;
    }
    res.writeHead(200, { 'content-type': 'text/plain; charset=utf-8' });
    res.end('BridgeDeck Firefox enhanced BiDi proxy\n');
  });
  server.on('upgrade', (req, socket) => {
    const key = req.headers['sec-websocket-key'];
    if (!key) { socket.destroy(); return; }
    const accept = crypto.createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
    socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + '\r\n\r\n');
    clients.add(socket);
    let buffer = Buffer.alloc(0);
    socket.on('data', (chunk) => {
      buffer = Buffer.concat([buffer, chunk]);
      while (buffer.length >= 2) {
        const b0 = buffer[0]; const b1 = buffer[1];
        const opcode = b0 & 0x0f;
        const masked = (b1 & 0x80) !== 0;
        let len = b1 & 0x7f;
        let offset = 2;
        if (len === 126) { if (buffer.length < 4) return; len = buffer.readUInt16BE(2); offset = 4; }
        else if (len === 127) { if (buffer.length < 10) return; len = Number(buffer.readBigUInt64BE(2)); offset = 10; }
        const maskLen = masked ? 4 : 0;
        if (buffer.length < offset + maskLen + len) return;
        const mask = masked ? buffer.subarray(offset, offset + 4) : null;
        const payload = Buffer.from(buffer.subarray(offset + maskLen, offset + maskLen + len));
        if (mask) for (let i = 0; i < payload.length; i += 1) payload[i] ^= mask[i % 4];
        buffer = buffer.subarray(offset + maskLen + len);
        if (opcode === 8) { try { socket.end(wsFrame(8, Buffer.alloc(0))); } catch { /* ignore */ } clients.delete(socket); return; }
        if (opcode === 9) { try { socket.write(wsFrame(10, payload)); } catch { /* ignore */ } continue; }
        if (opcode === 1) handleClientMessage(socket, payload.toString('utf8'));
      }
    });
    socket.on('close', () => clients.delete(socket));
    socket.on('error', () => clients.delete(socket));
  });
  eventListeners.add((msg) => {
    for (const client of clients) sendClient(client, JSON.stringify(msg));
  });
  await new Promise((resolve, reject) => server.listen(proxyPort, '127.0.0.1', resolve).once('error', reject));
  if (statePath) {
    try {
      fs.mkdirSync(path.dirname(path.resolve(statePath)), { recursive: true });
      fs.writeFileSync(path.resolve(statePath), JSON.stringify({
        pid: process.pid,
        firefoxPid: firefox.pid,
        profile,
        biDiPort,
        proxyPort,
        daemonPort,
        xpi,
        firefox: firefoxBin,
        userProfile: arg('profile') !== '',
        startedAt: Date.now(),
      }, null, 2) + '\n', 'utf8');
    } catch {
      // 状态文件失败不影响代理
    }
  }
  console.log(JSON.stringify({
    ok: true,
    enhanced: true,
    firefox: firefoxBin,
    profile,
    biDiPort,
    proxyPort,
    daemonPort,
    xpi,
    note: 'Enhanced 代理已就绪：扩展连 ws://127.0.0.1:' + proxyPort + '/bidi；CLI 仍需 daemon 运行（bridge status 自动拉起）。保持本进程运行。',
  }, null, 2));
}

main().catch((error) => {
  console.error('Firefox Enhanced 启动失败：' + ((error && error.stack) || error));
  process.exit(1);
});
