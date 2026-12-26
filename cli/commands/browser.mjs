// cli/commands/browser.mjs —— `bridge browser enhance|status|restore-normal`（Firefox Enhanced Mode）。
//
// Enhanced Mode 通过 tools/firefox-enhance.mjs（本地 BiDi 代理 + 启动 Firefox + 安装临时 XPI）提供；
// 这些命令管理 helper 生命周期并把状态写到 BB_HOME/firefox-enhanced.json。
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { spawn, spawnSync } from 'node:child_process';

const DEFAULT_PROXY_PORT = 9346;
const DEFAULT_BIDI_PORT = 9345;
const DEFAULT_DAEMON_PORT = 52900;

function pidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try { process.kill(pid, 0); return true; } catch { return false; }
}

function tcpReachable(port, timeoutMs = 400) {
  if (!Number.isInteger(port) || port <= 0) return Promise.resolve(false);
  return new Promise((resolve) => {
    const socket = net.connect({ host: '127.0.0.1', port });
    const finish = (value) => { try { socket.destroy(); } catch { /* ignore */ } resolve(value); };
    socket.setTimeout(timeoutMs);
    socket.once('connect', () => finish(true));
    socket.once('timeout', () => finish(false));
    socket.once('error', () => finish(false));
  });
}

function readState(statePath) {
  try { return JSON.parse(fs.readFileSync(statePath, 'utf8')); } catch { return null; }
}

function killTree(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return;
  try {
    if (process.platform === 'win32') spawnSync('taskkill', ['/PID', String(pid), '/T', '/F'], { stdio: 'ignore' });
    else { try { process.kill(pid, 'SIGTERM'); } catch { /* ignore */ } }
  } catch { /* ignore */ }
}

function restoreProfile(profile) {
  if (!profile || typeof profile !== 'string') return;
  try {
    const markerPath = path.join(profile, '.bridge-enhanced-marker.json');
    if (!fs.existsSync(markerPath)) return;
    const marker = JSON.parse(fs.readFileSync(markerPath, 'utf8'));
    const userJs = path.join(profile, 'user.js');
    const backup = userJs + '.bridge-backup';
    if (marker.backup && fs.existsSync(backup)) {
      fs.copyFileSync(backup, userJs);
      fs.rmSync(backup, { force: true });
    } else if (marker.created) {
      fs.rmSync(userJs, { force: true });
    }
    fs.rmSync(markerPath, { force: true });
  } catch { /* ignore */ }
}

function launchNormal(state) {
  if (!state || state.userProfile !== true || !state.profile || !state.firefox) return;
  try {
    const child = spawn(state.firefox, ['--no-remote', '--profile', state.profile], { detached: true, stdio: 'ignore', windowsHide: false });
    child.unref();
  } catch { /* ignore */ }
}

export function createBrowserCommands(ctx) {
  const { HOME_DIR, ArgError, outputJsonBody, print, isJson, callRpc } = ctx;
  const statePath = path.join(HOME_DIR, 'firefox-enhanced.json');
  const helperPath = path.resolve(import.meta.dirname, '..', '..', 'tools', 'firefox-enhance.mjs');
  const rootDir = path.resolve(import.meta.dirname, '..', '..');

  const emit = (sub, result, text) => {
    if (isJson()) {
      outputJsonBody({ ok: true, schema: 'bb.cli/1', command: 'browser', subcommand: sub, result });
      return 0;
    }
    print(text);
    return 0;
  };

  async function enhance(flags) {
    const warnings = [];
    if (flags.profile !== undefined) {
      const prof = path.resolve(String(flags.profile));
      const prefsText = ['user.js', 'prefs.js'].map((name) => {
        const file = path.join(prof, name);
        return fs.existsSync(file) ? fs.readFileSync(file, 'utf8') : '';
      }).join('\n');
      if (/browser\.privatebrowsing\.autostart[^\n]*\btrue\b/.test(prefsText)) {
        throw new ArgError('enhance_unsupported: 永久隐私浏览（browser.privatebrowsing.autostart=true）profile 不支持 Enhanced Mode');
      }
      if (/privacy\.(clearOnShutdown|sanitize\.sanitizeOnShutdown)[^\n]*\btrue\b/.test(prefsText)) warnings.push('clear-on-shutdown');
    }
    const existing = readState(statePath);
    if (existing && pidAlive(existing.pid) && await tcpReachable(existing.proxyPort)) {
      return emit('enhance', { ok: true, already: true, mode: 'enhanced', ...existing, ...(warnings.length ? { warnings } : {}) }, 'Enhanced Mode 已在运行：proxy=' + existing.proxyPort + ' helper=' + existing.pid);
    }
    const daemonPort = Number(flags['daemon-port']) || Number(flags.port) || DEFAULT_DAEMON_PORT;
    const xpi = flags.xpi !== undefined ? String(flags.xpi) : path.join(rootDir, 'dist', 'bridge-firefox.xpi');
    const xpiResolved = path.resolve(String(xpi));
    // 若运行的是内建 Enhanced 的 daemon（单文件 Rust daemon），优先走 daemon RPC（无外部 helper 进程）。
    const rpcParams = {
      xpi: xpiResolved,
      biDiPort: flags['bidi-port'] !== undefined ? Number(flags['bidi-port']) : DEFAULT_BIDI_PORT,
      proxyPort: flags['proxy-port'] !== undefined ? Number(flags['proxy-port']) : DEFAULT_PROXY_PORT,
      daemonPort,
      headless: flags.headless === true,
      force: flags.force === true,
    };
    if (flags.profile !== undefined) rpcParams.profile = String(flags.profile);
    if (flags.firefox !== undefined) rpcParams.firefox = String(flags.firefox);
    try {
      const rpc = await callRpc('browser.enhance', rpcParams, 60000);
      if (rpc && rpc.ok === true && rpc.result && rpc.result.mode === 'enhanced') {
        const warningText = warnings.length ? '；警告：' + warnings.join('、') : '';
        return emit('enhance', { ...rpc.result, ...(warnings.length ? { warnings } : {}) }, 'Enhanced Mode 已就绪（daemon 内建）：proxy=' + rpc.result.proxyPort + ' daemon=' + daemonPort + warningText);
      }
    } catch { /* Node daemon 无该 RPC → 回退 Node helper */ }
    if (!fs.existsSync(helperPath)) throw new ArgError('找不到 tools/firefox-enhance.mjs（Enhanced Mode 需要 Node 助手）；请确认在完整仓库中运行。');
    // 先触发 daemon 自动拉起，确保扩展启动后能连上。
    try { await callRpc('status', {}, 8000); } catch { /* daemon 拉不起时由扩展重连 */ }
    const args = [helperPath];
    args.push('--xpi', xpiResolved);
    args.push('--port', String(flags['bidi-port'] !== undefined ? Number(flags['bidi-port']) : DEFAULT_BIDI_PORT));
    args.push('--proxy-port', String(flags['proxy-port'] !== undefined ? Number(flags['proxy-port']) : DEFAULT_PROXY_PORT));
    args.push('--daemon-port', String(daemonPort));
    args.push('--state', statePath);
    if (flags.headless === true) args.push('--headless');
    if (flags.profile !== undefined) args.push('--profile', String(flags.profile));
    if (flags.force === true) args.push('--force');
    if (flags.esbuild !== undefined) args.push('--esbuild', String(flags.esbuild));
    if (flags.firefox !== undefined) args.push('--firefox', String(flags.firefox));
    const child = spawn(process.execPath, args, { cwd: rootDir, env: { ...process.env }, detached: true, stdio: 'ignore', windowsHide: true });
    child.unref();
    const wait = flags.wait === true;
    const deadline = Date.now() + (wait ? 30000 : 0);
    let state = null;
    let reachable = false;
    for (;;) {
      await new Promise((resolve) => setTimeout(resolve, 300));
      state = readState(statePath);
      if (state && pidAlive(state.pid)) {
        reachable = await tcpReachable(state.proxyPort);
        if (reachable) break;
      }
      if (Date.now() >= deadline) break;
    }
    const result = {
      ok: true,
      mode: reachable ? 'enhanced' : 'starting',
      helperPid: state?.pid || child.pid || null,
      proxyPort: state?.proxyPort || (flags['proxy-port'] !== undefined ? Number(flags['proxy-port']) : DEFAULT_PROXY_PORT),
      biDiPort: state?.biDiPort || (flags['bidi-port'] !== undefined ? Number(flags['bidi-port']) : DEFAULT_BIDI_PORT),
      daemonPort,
      waitedMs: wait ? 30000 - Math.max(0, deadline - Date.now()) : 0,
      ...(warnings.length ? { warnings } : {}),
    };
    const warningText = warnings.length ? '；警告：' + warnings.join('、') : '';
    return emit('enhance', result, (reachable
      ? 'Enhanced Mode 已就绪：proxy=' + result.proxyPort + ' daemon=' + daemonPort
      : 'Enhanced helper 已启动：' + (state ? '等待代理就绪' : '尚未写出状态文件') + '（可用 bridge browser status 查看）') + warningText);
  }

  async function status() {
    const state = readState(statePath);
    const alive = Boolean(state && pidAlive(state.pid));
    const reachable = Boolean(state && alive && await tcpReachable(state.proxyPort));
    const result = {
      ok: true,
      mode: reachable ? 'enhanced' : 'normal',
      enhanced: reachable,
      helperPid: state?.pid || null,
      helperAlive: alive,
      proxyReachable: reachable,
      proxyPort: state?.proxyPort || null,
      biDiPort: state?.biDiPort || null,
      daemonPort: state?.daemonPort || null,
      ...(state?.startedAt ? { startedAt: state.startedAt } : {}),
    };
    return emit('status', result, reachable
      ? 'Enhanced Mode 运行中：proxy=' + result.proxyPort + ' helper=' + result.helperPid
      : 'Enhanced Mode 未运行（normal）');
  }

  async function restoreNormal() {
    const state = readState(statePath);
    if (state) {
      // daemon 内建会话：走 daemon RPC，避免把 daemon 进程当作 helper 杀掉。
      try {
        const daemonStatus = await callRpc('browser.status', {}, 3000);
        if (daemonStatus && daemonStatus.ok === true && daemonStatus.result?.enhanced === true && daemonStatus.result?.helper === 'daemon') {
          const restored = await callRpc('browser.restore', {}, 10000);
          if (restored && restored.ok === true && restored.result) {
            return emit('restore-normal', restored.result, '已恢复标准模式（daemon 内建 helper/Firefox 已停止）');
          }
        }
      } catch { /* 回退本地 helper 清理 */ }
      killTree(state.pid);
      if (state.firefoxPid) killTree(state.firefoxPid);
      restoreProfile(state.profile);
      await new Promise((resolve) => setTimeout(resolve, 350));
      launchNormal(state);
      try { fs.rmSync(statePath, { force: true }); } catch { /* ignore */ }
    }
    return emit('restore-normal', { ok: true, mode: 'normal', enhanced: false, restored: Boolean(state) }, state ? '已恢复标准模式（已停止 Enhanced helper/Firefox）' : '当前不在 Enhanced Mode');
  }

  async function cmdBrowser(flags, pos) {
    const sub = pos[1] || 'status';
    if (sub === 'enhance') return enhance(flags);
    if (sub === 'status') return status(flags);
    if (sub === 'restore-normal' || sub === 'restore') return restoreNormal(flags);
    throw new ArgError('browser 用法：bridge browser enhance [--wait] [--headless] [--xpi <path>] | status | restore-normal');
  }

  return { cmdBrowser };
}
