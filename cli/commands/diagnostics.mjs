// cli/commands/diagnostics.mjs —— `bridge diagnostics export --output diagnostics.zip`
// 对齐 外部 main Unreleased：导出脱敏后的 CLI/daemon 检查结果与近期日志，扩展断开时也可用。
import fs from 'node:fs';
import path from 'node:path';
import zlib from 'node:zlib';

const CRC_TABLE = new Int32Array(256).map((_, n) => {
  let c = n;
  for (let k = 0; k < 8; k += 1) c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
  return c;
});
function crc32(buffer) {
  let c = 0xffffffff;
  for (let i = 0; i < buffer.length; i += 1) c = CRC_TABLE[(c ^ buffer[i]) & 0xff] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}
function makeZip(entries) {
  const chunks = [];
  const central = [];
  let offset = 0;
  const now = new Date();
  const time = ((now.getHours() << 11) | (now.getMinutes() << 5) | (now.getSeconds() >> 1)) & 0xffff;
  const day = (((now.getFullYear() - 1980) << 9) | ((now.getMonth() + 1) << 5) | now.getDate()) & 0xffff;
  for (const entry of entries) {
    const name = Buffer.from(entry.name.replace(/\\/g, '/'), 'utf8');
    const data = Buffer.from(entry.data);
    const crc = crc32(data);
    const compressed = zlib.deflateRawSync(data, { level: 9 });
    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0x0800, 6);
    local.writeUInt16LE(8, 8);
    local.writeUInt16LE(time, 10);
    local.writeUInt16LE(day, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(compressed.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    chunks.push(local, name, compressed);
    const cen = Buffer.alloc(46);
    cen.writeUInt32LE(0x02014b50, 0);
    cen.writeUInt16LE(0x0014, 4);
    cen.writeUInt16LE(20, 6);
    cen.writeUInt16LE(0x0800, 8);
    cen.writeUInt16LE(8, 10);
    cen.writeUInt16LE(time, 12);
    cen.writeUInt16LE(day, 14);
    cen.writeUInt32LE(crc, 16);
    cen.writeUInt32LE(compressed.length, 20);
    cen.writeUInt32LE(data.length, 24);
    cen.writeUInt16LE(name.length, 28);
    cen.writeUInt16LE(0, 30);
    cen.writeUInt16LE(0, 32);
    cen.writeUInt16LE(0, 34);
    cen.writeUInt16LE(0, 36);
    cen.writeUInt32LE(0, 38);
    cen.writeUInt32LE(offset, 42);
    central.push(cen, name);
    offset += 30 + name.length + compressed.length;
  }
  const centralBuf = Buffer.concat(central);
  const eocd = Buffer.alloc(22);
  eocd.writeUInt32LE(0x06054b50, 0);
  eocd.writeUInt16LE(0, 4);
  eocd.writeUInt16LE(0, 6);
  eocd.writeUInt16LE(entries.length, 8);
  eocd.writeUInt16LE(entries.length, 10);
  eocd.writeUInt32LE(centralBuf.length, 12);
  eocd.writeUInt32LE(offset, 16);
  eocd.writeUInt16LE(0, 20);
  return Buffer.concat([...chunks, centralBuf, eocd]);
}

const SECRET_KEY = /(token|secret|password|passwd|passphrase|authorization|jwt|api[_-]?key|private[_-]?key)/i;
function redactString(text) {
  return String(text)
    .replace(/\b(Bearer|JWT)\s+[A-Za-z0-9._~+/=-]{8,}/gi, '$1 [REDACTED]')
    .replace(/\b(token|secret|password|passwd|passphrase|authorization|jwt|api[_-]?key|private[_-]?key)\b(\s*[:=]\s*)("[^"]*"|'[^']*'|\S+)/gi, '$1$2[REDACTED]')
    .replace(/\b[0-9a-f]{32,}\b/gi, '[REDACTED_HEX]');
}
function redact(value, seen = new WeakSet()) {
  if (typeof value === 'string') return redactString(value);
  if (Array.isArray(value)) return value.map((item) => redact(item, seen));
  if (value && typeof value === 'object') {
    if (seen.has(value)) return '[Circular]';
    seen.add(value);
    const out = {};
    for (const [key, item] of Object.entries(value)) {
      out[key] = SECRET_KEY.test(key) ? '[REDACTED]' : redact(item, seen);
    }
    return out;
  }
  return value;
}

export function createDiagnosticsCommand(ctx) {
  const {
    HOME_DIR, LOG_PATH, REPO_ROOT, locateDaemon, postRpc, readDaemonInfo, readTailLines, emitJson, isJson, print,
  } = ctx;
  return async function cmdDiagnostics(flags, pos) {
    const sub = pos[1] || '';
    const fail = (code, message, exitCode = 2) => {
      if (isJson()) {
        emitJson({ ok: false, schema: 'bb.cli/1', command: 'diagnostics', subcommand: sub || null, error: { code, message, retry: 'no' } });
      } else {
        print('错误 ' + code + '：' + message);
      }
      return exitCode;
    };
    if (sub !== 'export') return fail('E_ARG_USAGE', '用法：bridge diagnostics export --output <diagnostics.zip>');
    const output = flags.output;
    if (!output) return fail('E_ARG_MISSING', 'diagnostics export 需要 --output <diagnostics.zip>');
    const target = path.resolve(process.cwd(), String(output));
    if (fs.existsSync(target) && flags.overwrite !== true) return fail('E_EXISTS', '目标文件已存在：' + target + '（加 --overwrite 覆盖）', 1);

    const info = readDaemonInfo();
    let health = null;
    let daemonStatus = null;
    let browsers = null;
    try {
      const found = await locateDaemon();
      if (found.health) health = found.health;
      if (found.info) {
        try { daemonStatus = redact(await postRpc(found.info, 'status', {}, 5000)); } catch { daemonStatus = null; }
        try { browsers = redact(await postRpc(found.info, 'browsers', {}, 5000)); } catch { browsers = null; }
      }
    } catch { /* daemon 不可用时仍可导出本地诊断 */ }

    let logTail = [];
    try { logTail = readTailLines(LOG_PATH, 256 * 1024).slice(-400); } catch { logTail = []; }
    const redactedLog = redactString(logTail.join('\n'));
    let packageVersion = '';
    let manifestVersion = '';
    try { packageVersion = String(JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'package.json'), 'utf8')).version || ''); } catch { /* ignore */ }
    try { manifestVersion = String(JSON.parse(fs.readFileSync(path.join(REPO_ROOT, 'extension', 'manifest.json'), 'utf8')).version || ''); } catch { /* ignore */ }
    const report = redact({
      schema: 'bridge.diagnostics/1',
      generatedAt: new Date().toISOString(),
      node: process.version,
      platform: process.platform,
      arch: process.arch,
      home: HOME_DIR,
      packageVersion,
      manifestVersion,
      daemon: {
        info: info ? { pid: info.pid, port: info.port, version: info.version || null, tls: info.tls === true } : null,
        health: health ? { pid: health.pid, port: health.port, uptimeMs: health.uptimeMs, version: health.version || null } : null,
      },
      daemonStatus,
      browsers,
      logTailLines: logTail.length,
    });
    const readme = [
      'BridgeDeck diagnostics bundle',
      'Generated: ' + report.generatedAt,
      'Redacted: tokens, secrets, passwords, authorization headers, JWT, API keys and long hex strings are replaced with [REDACTED].',
      'Files: diagnostics.json (CLI/daemon state), daemon.log (recent tail, redacted).',
    ].join('\n') + '\n';
    const entries = [
      { name: 'diagnostics.json', data: JSON.stringify(report, null, 2) + '\n' },
      { name: 'daemon.log', data: redactedLog + '\n' },
      { name: 'README.txt', data: readme },
    ];
    const zip = makeZip(entries);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, zip);
    const result = {
      ok: true,
      path: target,
      bytes: zip.length,
      files: entries.map((entry) => entry.name),
      redacted: true,
      daemonConnected: Boolean(health),
    };
    if (isJson()) return emitJson(result);
    print('已导出诊断包：' + target + '（' + zip.length + ' 字节；已脱敏）');
    return 0;
  };
}
