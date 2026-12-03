// cli/lib/rpc-http.mjs —— 带 node:http 的 RPC 传输（agent:false、无 keep-alive）。
//
// 语义与 cli/main.mjs 的 requestJson（:432-465）一致：POST 一次 /rpc，读完响应就 resolve/destroy，
// 但不保留任何套接字，所以调用方可以写完输出后直接 process.exit()。
//
// R7 起 cli/bridge.mjs 的 `status --json` 快路径不再用它（动态 import 会加载 node:http，实测约 +20–25ms），
// 改为入口内联的 node:net 客户端；本模块保留给 tools/perf-0.4.5.mjs（daemon.stop）与单测使用。
import http from 'node:http';

/**
 * POST /rpc 并返回解析后的 JSON 信封（{ ok: true, result } / { ok: false, error }）。
 *
 * - 非 2xx → reject（err.status / err.code = E_RPC）
 * - 非 JSON → reject（err.code = E_BAD_JSON）
 * - 超时 → destroy 套接字并 reject（err.code = E_DAEMON_TIMEOUT）
 *
 * @param {{ port: number, token: string, method: string, params?: unknown, timeoutMs?: number, host?: string }} options
 * @returns {Promise<object>}
 */
export function postRpcJson({ port, token, method, params, timeoutMs = 5000, host = '127.0.0.1' } = {}) {
  return new Promise((resolve, reject) => {
    const payload = Buffer.from(JSON.stringify({ method, params: params === undefined ? {} : params }), 'utf8');
    let settled = false;
    let timer = null;

    const settle = (fn, value) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      fn(value);
    };

    const req = http.request({
      host,
      port,
      path: '/rpc',
      method: 'POST',
      // 一次性连接：请求结束即释放，不留下让进程无法退出的 keep-alive 套接字。
      agent: false,
      headers: {
        'content-type': 'application/json',
        'content-length': payload.length,
        'x-bridge-token': String(token == null ? '' : token),
      },
    }, (res) => {
      const chunks = [];
      res.on('data', (chunk) => { chunks.push(chunk); });
      res.on('end', () => {
        const text = Buffer.concat(chunks).toString('utf8');
        if (res.statusCode < 200 || res.statusCode > 299) {
          const err = new Error('rpc HTTP ' + res.statusCode);
          err.code = 'E_RPC';
          err.status = res.statusCode;
          err.text = text;
          settle(reject, err);
          return;
        }
        let json;
        try { json = JSON.parse(text); } catch { json = undefined; }
        if (!json || typeof json !== 'object' || Array.isArray(json)) {
          const err = new Error('rpc 响应不是 JSON 对象');
          err.code = 'E_BAD_JSON';
          err.text = text;
          settle(reject, err);
          return;
        }
        settle(resolve, json);
      });
      res.on('error', (err) => settle(reject, err));
    });

    timer = setTimeout(() => {
      const err = new Error('rpc 超时（' + timeoutMs + 'ms）');
      err.code = 'E_DAEMON_TIMEOUT';
      req.destroy(err);
      settle(reject, err);
    }, timeoutMs);
    // 超时计时器本身不能拖住进程退出。
    if (typeof timer.unref === 'function') timer.unref();

    req.on('error', (err) => settle(reject, err));
    req.write(payload);
    req.end();
  });
}
