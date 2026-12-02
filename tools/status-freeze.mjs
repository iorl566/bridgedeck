// tools/status-freeze.mjs —— daemon `status` 三块（auth / recovery / compatibility）契约冻结
// （Phase 3 / P3.2）。
//
// 背景：Rust `bb-daemon` 的 `/rpc status` 之前只能派生 service/version/protocol/pid/port/
// uptimeMs/browsers/sessions/inflight/queues，因此 Node `buildStatus()` 的 auth / recovery /
// compatibility 只能进 allowlist（"Rust 显式省略"）。本脚本把这三块**真实输出**冻结成
// `protocol/status-template.json`，Rust 侧用 `include_str!` 嵌入：
//   - auth：空闲 daemon 恒为 {tracked:0, blocked:[]}（Node `authGuard.snapshot()`）；
//   - compatibility：静态特性矩阵（协议元数据派生，与运行时无关）；browsers 必须是
//     **当前真实扩展连接**，Rust 不接扩展 => 运行时覆盖为 []；
//   - recovery：结构固定、空闲态数值近零的启动恢复快照；其中 7 个字段随进程/时间变化，
//     抓取时替换成占位符，由 Rust 在响应时用**本进程真实值**替换回填：
//       <at>              -> 当前 epoch ms
//       <startedAt>       -> 进程启动 epoch ms
//       <uptimeMs>        -> 当前 - 启动
//       <ledger.at>       -> 启动时刻 ISO 8601（UTC）
//       <leaseReconcile.at> / <report.at> -> 启动 epoch ms（Node 在启动时产出的证据时间）
//       <report.generatedAt>              -> 启动时刻 ISO 8601（UTC）
//     后三个不是任务简报里列的 4 个之一，但实测 Node 的 recovery 里确实存在且每次都变；
//     不冻结它们 `--check` 必然抖动，因此一并占位（细节见交付报告）。
//
// 为什么不用 import 重新拼装：`/rpc status` 的这三块由 daemon 现场派生（featureMatrix、
// recoverLedgerOnStartup、sessionRecovery.snapshot…），重新实现一遍等于把 Node 逻辑抄进
// 生成器，Node 一改就静默漂移。这里直接**起一个隔离 Node daemon 抓真实响应**。
//
// 用法：
//   node tools/status-freeze.mjs            # 生成 protocol/status-template.json（并自检确定性）
//   node tools/status-freeze.mjs --check    # 漂移门禁：重新抓取并逐字节比对
//
// 退出码：0 一致；1 无输出文件 / 漂移 / 抓取失败 / 自检失败。
//
// 约束：
// - 不引第三方库；只写 protocol/status-template.json；
// - daemon 状态目录固定放在**仓库内** `.tmp/status-freeze-*`（本机沙箱只允许子进程写
//   工作区；写 %TEMP% 会 EPERM），用完即删；
// - 生成物不得含 token / pid / 端口 / 临时绝对路径（抓完自检，见 assertNoSensitive）。

import { createHash } from 'node:crypto';
import { spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import net from 'node:net';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT = path.join(ROOT, 'protocol', 'status-template.json');
const TMP_ROOT = path.join(ROOT, '.tmp');
const CHECK = process.argv.includes('--check');
const SCHEMA = 'bridge.status-template/1';

/** recovery 里随进程/时间变化的字段 -> 占位符（顺序无关，用于生成/自检/Rust 模板对照）。 */
const DYNAMIC_PLACEHOLDERS = Object.freeze({
  at: '<at>',
  startedAt: '<startedAt>',
  uptimeMs: '<uptimeMs>',
  'ledger.at': '<ledger.at>',
  'leaseReconcile.at': '<leaseReconcile.at>',
  'report.at': '<report.at>',
  'report.generatedAt': '<report.generatedAt>',
});

const PROTOCOL_FILE = 'protocol/status-template.json';
const SOURCE = [
  'daemon/server.mjs（--foreground 实起）',
  'daemon/health.js（buildStatus）',
  'daemon/auth-guard.snapshot() -> lib/auth-guard.mjs',
  'daemon/session-recovery.snapshot() -> daemon/session-recovery.js',
  'featureMatrix() -> lib/protocol-features.mjs',
];

function log(message) {
  process.stderr.write(`[status-freeze] ${message}\n`);
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

/** 最小 HTTP 客户端（与 tools/migration/diff-daemon.mjs 同款，刻意不引依赖）。 */
function httpCall({ port, method, urlPath, token, body }) {
  return new Promise((resolve) => {
    const payload = body === undefined ? null : JSON.stringify(body);
    const headers = {};
    if (payload !== null) {
      headers['content-type'] = 'application/json';
      headers['content-length'] = Buffer.byteLength(payload);
    }
    if (token) headers['x-bridge-token'] = token;
    const request = http.request(
      { host: '127.0.0.1', port, method, path: urlPath, headers, timeout: 20000 },
      (response) => {
        const chunks = [];
        response.on('data', (chunk) => chunks.push(chunk));
        response.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try {
            json = JSON.parse(text);
          } catch {
            json = null;
          }
          resolve({ status: response.statusCode, json, text });
        });
      },
    );
    request.on('error', (error) => resolve({ status: 0, json: null, text: String(error.message || error) }));
    request.on('timeout', () => {
      request.destroy();
      resolve({ status: 0, json: null, text: 'timeout' });
    });
    if (payload !== null) request.write(payload);
    request.end();
  });
}

/** 稳定序列化：对象键递归排序，保证逐字节可复现。 */
function stable(value) {
  if (Array.isArray(value)) return value.map(stable);
  if (value && typeof value === 'object') {
    const out = {};
    for (const key of Object.keys(value).sort()) out[key] = stable(value[key]);
    return out;
  }
  return value;
}

function isPlainObject(value) {
  return Boolean(value) && typeof value === 'object' && !Array.isArray(value);
}

function readPath(object, dotted) {
  let cursor = object;
  for (const part of dotted.split('.')) {
    if (!isPlainObject(cursor) || !Object.prototype.hasOwnProperty.call(cursor, part)) return undefined;
    cursor = cursor[part];
  }
  return cursor;
}

function writePath(object, dotted, value) {
  const parts = dotted.split('.');
  let cursor = object;
  for (const part of parts.slice(0, -1)) {
    cursor = cursor[part];
    if (!isPlainObject(cursor)) throw new Error(`占位符路径不存在：${dotted}`);
  }
  cursor[parts[parts.length - 1]] = value;
}

/** 起一个隔离 Node daemon，抓 `/rpc status.result` 的三块；任何一步失败都抛错（不静默跳过）。 */
async function captureBlocks() {
  fs.mkdirSync(TMP_ROOT, { recursive: true });
  const home = fs.mkdtempSync(path.join(TMP_ROOT, 'status-freeze-'));
  if (!home.startsWith(TMP_ROOT + path.sep)) {
    throw new Error(`临时状态目录不在仓库 .tmp 下：${home}`);
  }
  let child = null;
  let port = 0;
  let stderr = '';
  try {
    port = await freePort();
    child = spawn(
      process.execPath,
      [path.join(ROOT, 'daemon', 'server.mjs'), '--foreground', '--port', String(port)],
      {
        cwd: ROOT,
        env: {
          ...process.env,
          BB_HOME: home,
          BB_NO_PROBE: '1',
          BB_DAEMON_TRACE: '0',
        },
        stdio: ['ignore', 'pipe', 'pipe'],
      },
    );
    child.stderr.on('data', (chunk) => {
      stderr += chunk;
    });
    child.stdout.on('data', () => {});

    const deadline = Date.now() + 30000;
    let token = null;
    let healthy = false;
    while (Date.now() < deadline) {
      const health = await httpCall({ port, method: 'GET', urlPath: '/health' });
      if (health.status === 200) {
        healthy = true;
        // token 只在 daemon.json 里；拿到健康响应后再读，避免读到半写文件。
        try {
          const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
          token = typeof info.token === 'string' && info.token ? info.token : null;
        } catch {
          token = null;
        }
        if (token) break;
      }
      if (child.exitCode !== null) break;
      await sleep(120);
    }
    if (!healthy || !token) {
      throw new Error(
        `隔离 Node daemon 未就绪（healthy=${healthy} token=${Boolean(token)}），stderr 尾部：${stderr.split(/\r?\n/).filter(Boolean).slice(-6).join(' | ')}`,
      );
    }
    const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
    const response = await httpCall({
      port,
      method: 'POST',
      urlPath: '/rpc',
      token,
      body: { method: 'status', params: {} },
    });
    if (response.status !== 200 || !response.json || response.json.ok !== true) {
      throw new Error(`POST /rpc status 失败：http=${response.status} body=${response.text.slice(0, 300)}`);
    }
    const result = response.json.result;
    if (!isPlainObject(result)) throw new Error('status.result 不是对象');
    for (const key of ['auth', 'recovery', 'compatibility']) {
      if (!Object.prototype.hasOwnProperty.call(result, key)) {
        throw new Error(`status.result 缺少顶层键 ${key}（Node 版本/实现已变化）`);
      }
    }

    // auth：空闲 daemon（无 extension 连接、无配对/设备）恒为 {tracked:0, blocked:[]}。
    // 若 Node 行为变了就大声失败，而不是把变化静默冻进模板。
    const auth = result.auth;
    if (!isPlainObject(auth)) throw new Error('status.result.auth 不是对象');
    if (JSON.stringify(stable(auth)) !== JSON.stringify({ blocked: [], tracked: 0 })) {
      throw new Error(`空闲 daemon 的 auth 不是 {tracked:0,blocked:[]}：${JSON.stringify(auth)}`);
    }

    // compatibility：本脚本不连扩展，browsers 必须为空数组（Rust 运行时也覆盖为空）。
    const compatibility = result.compatibility;
    if (!isPlainObject(compatibility)) throw new Error('status.result.compatibility 不是对象');
    if (!Array.isArray(compatibility.browsers) || compatibility.browsers.length !== 0) {
      throw new Error(`compatibility.browsers 应为空数组（无扩展连接），实际：${JSON.stringify(compatibility.browsers)}`);
    }
    const features = compatibility.daemon && compatibility.daemon.features;
    if (!isPlainObject(features) || Object.keys(features).length !== 15) {
      throw new Error(`compatibility.daemon.features 应为 15 个 feature，实际：${features ? Object.keys(features).length : '非对象'}`);
    }

    // recovery：结构固定；先核对每个动态字段真实存在，再替换为占位符。
    const recovery = result.recovery;
    if (!isPlainObject(recovery)) throw new Error('status.result.recovery 不是对象');
    const recoveryTemplate = structuredClone(recovery);
    for (const [dotted, placeholder] of Object.entries(DYNAMIC_PLACEHOLDERS)) {
      const value = readPath(recoveryTemplate, dotted);
      if (value === undefined) throw new Error(`recovery 缺少动态字段 ${dotted}（Node 形状变化，需更新占位规则）`);
      writePath(recoveryTemplate, dotted, placeholder);
    }

    return {
      home,
      token,
      pid: info.pid,
      port,
      auth: stable(auth),
      compatibility: stable(compatibility),
      recoveryTemplate: stable(recoveryTemplate),
    };
  } finally {
    // 先优雅停（daemon.stop），再兜底 kill；最后删临时目录。
    try {
      const info = JSON.parse(fs.readFileSync(path.join(home, 'daemon.json'), 'utf8'));
      if (info.token && port) {
        await httpCall({
          port,
          method: 'POST',
          urlPath: '/rpc',
          token: info.token,
          body: { method: 'daemon.stop', params: {} },
        });
      }
    } catch {
      /* daemon 可能已退出/daemon.json 已删，忽略 */
    }
    const stopDeadline = Date.now() + 8000;
    while (child && child.exitCode === null && Date.now() < stopDeadline) await sleep(100);
    if (child && child.exitCode === null) {
      try {
        child.kill();
      } catch {
        /* ignore */
      }
    }
    try {
      fs.rmSync(home, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }
}

/** 收集 JSON 里疑似未占位的动态值：>= 1e12 的数字（epoch ms）与 ISO 时间串。 */
function findDynamicLeftovers(value, pointer = '', out = []) {
  if (Array.isArray(value)) {
    value.forEach((item, index) => findDynamicLeftovers(item, `${pointer}/${index}`, out));
    return out;
  }
  if (isPlainObject(value)) {
    for (const [key, item] of Object.entries(value)) findDynamicLeftovers(item, `${pointer}/${key}`, out);
    return out;
  }
  if (typeof value === 'number' && Math.abs(value) >= 1e12) {
    out.push(`${pointer || '/'}=${value}（疑似 epoch ms，未占位）`);
  }
  if (typeof value === 'string' && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z$/.test(value)) {
    out.push(`${pointer || '/'}=${value}（疑似 ISO 时间，未占位）`);
  }
  return out;
}

/** 生成物敏感自检：token / pid / 端口 / 临时绝对路径都不得出现。返回问题列表（空 = 通过）。 */
function assertNoSensitive(text, payload, { token, port, home }) {
  const problems = [];
  const escaped = (value) => JSON.stringify(value).slice(1, -1);
  if (!token) problems.push('未取到 token，无法自检（抓取异常）');
  else if (text.includes(token)) problems.push('生成物包含 daemon token');
  if (/"pid"\s*:/.test(text)) problems.push('生成物包含 pid 字段');
  if (/"port"\s*:/.test(text)) problems.push('生成物包含 port 字段');
  if (text.includes('127.0.0.1')) problems.push('生成物包含回环地址/端口');
  if (port && new RegExp(`:\\s*${port}\\b`).test(text)) problems.push('生成物包含本次监听端口');
  for (const [label, value] of [['仓库根', ROOT], ['临时状态目录', home]]) {
    if (value && (text.includes(value) || text.includes(escaped(value)))) {
      problems.push(`生成物包含绝对路径（${label}）`);
    }
  }
  if (text.includes('\\')) problems.push('生成物包含反斜杠路径分隔符（疑似绝对路径）');
  // 占位符必须在文本里出现，防"看起来稳定其实没占位"。
  for (const placeholder of Object.values(DYNAMIC_PLACEHOLDERS)) {
    if (!text.includes(placeholder)) problems.push(`占位符缺失：${placeholder}`);
  }
  // 生成文本必须能解析回与 payload 相同的结构（避免手拼 JSON 造成转义错误）。
  try {
    const reparsed = JSON.parse(text);
    if (JSON.stringify(stable(reparsed)) !== JSON.stringify(stable(payload))) {
      problems.push('生成文本与 payload 结构不一致（序列化 bug）');
    }
  } catch (error) {
    problems.push(`生成文本不是合法 JSON：${error.message}`);
  }
  return problems;
}

function buildPayload(capture) {
  return {
    schema: SCHEMA,
    generator: 'tools/status-freeze.mjs',
    source: SOURCE,
    note:
      '从隔离 Node daemon（BB_HOME 仓库内临时目录、BB_NO_PROBE=1）的 /rpc status 实抓；'
      + 'auth/compatibility 为运行时无关的静态值（compatibility.browsers 恒为空数组，Rust 运行时按真实扩展连接覆盖）；'
      + `recoveryTemplate 中 ${Object.keys(DYNAMIC_PLACEHOLDERS).length} 个动态字段已替换为占位符`
      + `（${Object.values(DYNAMIC_PLACEHOLDERS).join(' / ')}），`
      + 'Rust 侧 bb-daemon 用本进程真实值回填：at=当前 ms、startedAt=启动 ms、uptimeMs=差值、'
      + 'ledger.at/report.generatedAt=启动时刻 ISO 8601 UTC、leaseReconcile.at/report.at=启动 ms。',
    auth: capture.auth,
    compatibility: capture.compatibility,
    recoveryTemplate: capture.recoveryTemplate,
  };
}

function renderText(payload) {
  return JSON.stringify(payload, null, 2) + '\n';
}

function firstDiffLine(current, expected) {
  const a = current.split('\n');
  const b = expected.split('\n');
  const at = a.findIndex((line, index) => line !== b[index]);
  const index = at < 0 ? Math.min(a.length, b.length) : at;
  return {
    line: index + 1,
    disk: a[index] === undefined ? '<eof>' : a[index],
    generated: b[index] === undefined ? '<eof>' : b[index],
  };
}

async function main() {
  log(CHECK ? '抓取真实 Node status（--check 漂移门禁）…' : '抓取真实 Node status（生成模板，双抓验证确定性）…');
  const first = await captureBlocks();
  const firstPayload = buildPayload(first);
  const firstText = renderText(firstPayload);

  const leftovers = findDynamicLeftovers(firstPayload);
  if (leftovers.length) {
    throw new Error(`recovery/compatibility 中仍有疑似动态字段未占位：${leftovers.slice(0, 8).join('; ')}`);
  }
  const sensitive = assertNoSensitive(firstText, firstPayload, first);
  if (sensitive.length) throw new Error(`生成物敏感自检失败：${sensitive.join('; ')}`);

  if (!CHECK) {
    // 确定性：同一份生成物必须两次抓取逐字节一致（动态字段已占位，时间/pid/端口不进模板）。
    const second = await captureBlocks();
    const secondText = renderText(buildPayload(second));
    if (secondText !== firstText) {
      const diff = firstDiffLine(secondText, firstText);
      throw new Error(
        `两次抓取不一致（模板不确定）：首个差异行 ${diff.line} 第一次=${JSON.stringify(diff.generated)} 第二次=${JSON.stringify(diff.disk)}`,
      );
    }
    log(`确定性自检 OK：两次独立抓取逐字节一致（${Buffer.byteLength(firstText)} 字节）`);
  }

  const digest = createHash('sha256').update(firstText).digest('hex');
  const featureCount = Object.keys(first.compatibility.daemon.features).length;
  const summary =
    `auth.tracked=${first.auth.tracked} auth.blocked=${first.auth.blocked.length} `
    + `compatibility.features=${featureCount} compatibility.browsers=${first.compatibility.browsers.length} `
    + `recovery.placeholders=${Object.keys(DYNAMIC_PLACEHOLDERS).length}`;

  if (CHECK) {
    if (!fs.existsSync(OUT)) {
      console.error(`status-freeze --check: 缺少 ${PROTOCOL_FILE}，先运行 node tools/status-freeze.mjs`);
      process.exit(1);
    }
    const current = fs.readFileSync(OUT, 'utf8');
    if (current === firstText) {
      console.log(`status-freeze --check: OK  ${summary} bytes=${Buffer.byteLength(firstText)} sha256=${digest.slice(0, 16)}…`);
      return;
    }
    const diff = firstDiffLine(current, firstText);
    console.error(`status-freeze --check: DRIFT 首个差异行 ${diff.line}`);
    console.error(`  磁盘: ${JSON.stringify(diff.disk)}`);
    console.error(`  生成: ${JSON.stringify(diff.generated)}`);
    console.error('  修复：node tools/status-freeze.mjs');
    process.exit(1);
  }

  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, firstText, 'utf8');
  console.log(`status-freeze: 写入 ${PROTOCOL_FILE}（${Buffer.byteLength(firstText)} 字节，sha256=${digest.slice(0, 16)}…）`);
  console.log(`status-freeze: ${summary}`);
  console.log(
    `status-freeze: 敏感自检 OK（不含 token/pid/端口/临时绝对路径；${Object.values(DYNAMIC_PLACEHOLDERS).join(' ')} 已占位）`,
  );
}

main().catch((error) => {
  console.error(`status-freeze: FATAL ${error && error.stack ? error.stack : error}`);
  process.exit(1);
});
