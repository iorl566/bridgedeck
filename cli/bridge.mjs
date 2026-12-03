#!/usr/bin/env node
// CLI 入口快路径：--version 不加载主模块；`status --json` 走内联最小 HTTP/1.1 客户端，
// 其余命令动态导入 main.mjs。
//
// 为什么内联而不是 import cli/lib/rpc-http.mjs：该模块静态 import node:http，
// 而“动态 import 本地 .mjs → node:http”在 Windows 上实测约 +20–25ms（见 reports/gap/perf-r7-ab.json）；
// 改成 process.getBuiltinModule('node:net') + 手写最小 HTTP/1.1 后，CLI 内耗时从 ~31ms 降到 ~9ms。
// 传输契约不变：POST /rpc、x-bridge-token 鉴权、JSON 信封；任何不符（chunked/无 content-length/
// 非 2xx/超时/连接失败）一律 reject → 回退 main.mjs，行为与失败路径完全一致。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const args = process.argv.slice(2);
const isVersionArg = (arg) => ['--version', '-v', 'version'].includes(arg);
if (args.length >= 1 && isVersionArg(args[0]) && args.every((arg) => isVersionArg(arg) || arg === '--json' || arg === '--quiet')) {
  const version = JSON.parse(fs.readFileSync(path.join(path.dirname(fileURLToPath(import.meta.url)), '..', 'package.json'), 'utf8')).version;
  if (args.includes('--json')) process.stdout.write(JSON.stringify({ ok: true, result: { version } }) + '\n');
  else process.stdout.write(version + '\n');
  process.exit(0);
}

/** 只接管 `status --json`（可带 --quiet）；其余参数形态返回 false，原样交给 main.mjs。 */
function isFastStatusArgs(argv) {
  return argv[0] === 'status'
    && argv.includes('--json')
    && argv.slice(1).every((arg) => arg === '--json' || arg === '--quiet');
}

// 与 protocol/manifest.json 的 protocolCurrent 主版本保持一致；tests/unit/fastpath-protocol.test.mjs 守护漂移。
// 这里刻意不 import method-catalog：动态 import 本地模块会多付 20–25ms（见 docs/PERFORMANCE-0.4.5.md）。
const FASTPATH_PROTOCOL_MAJOR = 2;

/** 直接复用 daemon.json 的 port/token（与 main.mjs 的快路径同源），不做额外端口探测。 */
function readDaemonEndpoint() {
  const home = process.env.BB_HOME || path.join(process.env.USERPROFILE || process.env.HOME || '', '.browser-bridge');
  let info = null;
  try { info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8')); } catch { return null; }
  if (!info || !info.port || !info.token) return null;
  const port = Number(info.port);
  const token = String(info.token);
  // 端口必须是合法整数；token 只允许可见 ASCII，避免把 CR/LF 等带进请求头（异常即回退 main.mjs）。
  if (!Number.isInteger(port) || port <= 0 || port > 65535) return null;
  if (!/^[\x21-\x7e]+$/.test(token)) return null;
  // 陈旧缓存（跨主版本）不能直接信任：回退 main.mjs 走 live 探测/清理，避免对着不兼容 daemon 打 RPC。
  // 旧 daemon.json 没有 protocol 字段，按兼容处理（与 main.mjs 的 daemonInfoProtocolCompatible 一致）。
  const protocol = info.protocol === undefined || info.protocol === null ? '' : String(info.protocol);
  if (protocol) {
    const major = Number(protocol.split('.')[0]);
    if (!Number.isInteger(major) || major !== FASTPATH_PROTOCOL_MAJOR) return null;
  }
  return { port, token };
}

/**
 * 内联最小 HTTP/1.1 客户端：一次 write 写完请求头 + body，按 content-length 收齐响应体。
 * 不支持 chunked（daemon 的 sendJson 始终带 content-length，遇到 chunked 直接 reject 回退）。
 * 注意：只要读满 content-length 就 resolve，不等待对端关连接（keep-alive 也不会挂住）。
 */
function postRpcStatus(net, endpoint) {
  const payload = Buffer.from(JSON.stringify({ method: 'status', params: {} }), 'utf8');
  const head = Buffer.from(
    'POST /rpc HTTP/1.1\r\n'
    + 'Host: 127.0.0.1:' + endpoint.port + '\r\n'
    + 'content-type: application/json\r\n'
    + 'content-length: ' + payload.length + '\r\n'
    + 'x-bridge-token: ' + endpoint.token + '\r\n'
    + '\r\n',
    'latin1',
  );
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer = null;
    let buf = Buffer.alloc(0);
    let headEnd = -1;
    let bodyStart = 0;
    let contentLength = -1;
    const socket = net.connect({ host: '127.0.0.1', port: endpoint.port });
    const finish = (fn, value) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      socket.destroy();
      fn(value);
    };
    timer = setTimeout(() => finish(reject, new Error('rpc 超时')), 5000);
    // 超时计时器本身不能拖住进程退出。
    if (typeof timer.unref === 'function') timer.unref();
    socket.setNoDelay(true);
    socket.on('connect', () => { socket.write(Buffer.concat([head, payload])); });
    socket.on('data', (chunk) => {
      buf = buf.length ? Buffer.concat([buf, chunk]) : chunk;
      if (headEnd < 0) {
        headEnd = buf.indexOf('\r\n\r\n');
        if (headEnd < 0) {
          // 响应头异常巨大：不再收集，回退 main.mjs。
          if (buf.length > 65536) finish(reject, new Error('rpc 响应头过大'));
          return;
        }
        const headerText = buf.toString('latin1', 0, headEnd);
        if (!/^HTTP\/1\.[01] 2\d\d\b/.test(headerText)) return finish(reject, new Error('rpc HTTP 非 2xx'));
        if (/^transfer-encoding\s*:/im.test(headerText)) return finish(reject, new Error('rpc 响应为 chunked'));
        const match = /^content-length\s*:\s*(\d+)\s*$/im.exec(headerText);
        if (!match) return finish(reject, new Error('rpc 响应缺少 content-length'));
        contentLength = Number(match[1]);
        bodyStart = headEnd + 4;
      }
      if (buf.length < bodyStart + contentLength) return;
      let json;
      try { json = JSON.parse(buf.toString('utf8', bodyStart, bodyStart + contentLength)); } catch (err) { return finish(reject, err); }
      finish(resolve, json);
    });
    socket.on('end', () => finish(reject, new Error('rpc 连接提前结束')));
    socket.on('error', (err) => finish(reject, err));
  });
}

async function fastStatus() {
  if (!isFastStatusArgs(args)) return false;
  const endpoint = readDaemonEndpoint();
  if (!endpoint) return false;
  try {
    // process.getBuiltinModule（Node ≥22.3）同步取内建模块，省掉 Promise/加载器开销；
    // 老版本 Node 回退到 await import('node:net')（node:net 本身很轻，约 2ms）。
    const net = typeof process.getBuiltinModule === 'function'
      ? process.getBuiltinModule('node:net')
      : (await import('node:net')).default;
    const body = await postRpcStatus(net, endpoint);
    if (!body || body.ok !== true) return false;
    // Windows 管道：必须同步写完再退出，否则裸 stdout.write + exit 会截断输出。
    fs.writeSync(1, JSON.stringify({ ok: true, result: body.result }) + '\n');
    process.exit(0);
  } catch { return false; }
}

if (!(await fastStatus())) await import('./main.mjs');
