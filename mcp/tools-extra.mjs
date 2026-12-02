// mcp/tools-extra.mjs —— 补齐"协议已支持但 MCP 未暴露"的方法（2026-12-01，round 20）。
//
// 背景：`tools/migration/mcp-surface.mjs` 审计显示 4 个方法有实现却无 MCP 入口
// （`snapshot`、`wait-for-navigation`、`screenshot.read`、`screenshot.release`），
// 外加 有而我们没有的 `record_await`。对 MCP 客户端来说"有实现但没入口"等于不存在。
//
// 原则：
// 1. **纯增量**：只新增工具，不改既有工具的名字/参数/行为；
// 2. 不发明语义：4 个方法直接透传协议；`record_await` 按 `record_await` 语义用
//    `record.status` 轮询实现，并显式返回 `waited_ms` / `timed_out`，不假装"等到了"；
// 3. **只暴露协议真支持的参数**：`snapshot` 我方 schema 只有 session/tabId，
//    所以不暴露 `max_depth`/`max_tokens`（暴露了就是死参数，`mcp/schema-audit.mjs` 会拒绝启动）。

import { mcpInputSchema } from '../lib/mcp-schemas.mjs';

/** 轮询间隔（毫秒）：足够及时，又不会把 daemon 打满。 */
const AWAIT_POLL_MS = 200;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * @param {{rpc: Function, ensureSession: Function, withSession: Function}} ctx
 */
export function createExtraTools({ rpc, ensureSession, withSession }) {
  return [
    {
      name: 'browser_snapshot',
      description: '把当前页面打包成快照（结构 + 文本），用于离线复读；比 observe 更完整、更重。',
      inputSchema: mcpInputSchema('snapshot'),
      async run(args) {
        const sessionId = await ensureSession(args);
        return rpc('snapshot', withSession(sessionId, {}));
      },
    },
    {
      name: 'browser_wait_for_navigation',
      description: '等待页面导航完成（可在导航触发后调用）；超时返回 timedOut 而不是假装成功。',
      inputSchema: mcpInputSchema('wait-for-navigation'),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, {});
        if (args.wait_until !== undefined) params.waitUntil = String(args.wait_until);
        if (args.timeout_ms !== undefined) params.timeoutMs = Number(args.timeout_ms);
        return rpc('wait-for-navigation', params);
      },
    },
    {
      name: 'browser_screenshot_read',
      description: '分块读取已暂存的截图（流式截图用）：按 capture_id + offset/length 取回 base64 分片。',
      inputSchema: mcpInputSchema('screenshot.read'),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, { captureId: String(args.capture_id) });
        if (args.offset !== undefined) params.offset = Number(args.offset);
        if (args.length !== undefined) params.length = Number(args.length);
        return rpc('screenshot.read', params);
      },
    },
    {
      name: 'browser_screenshot_release',
      description: '释放已暂存的截图缓冲（流式截图收尾必调，否则扩展侧会一直占着）。',
      inputSchema: mcpInputSchema('screenshot.release'),
      async run(args) {
        const sessionId = await ensureSession(args);
        return rpc('screenshot.release', withSession(sessionId, { captureId: String(args.capture_id) }));
      },
    },
    {
      name: 'browser_record_await',
      description:
        '等待录制结束/落盘完成（对应 record_await 语义）：轮询 record.status 直到不再录制或超时。' +
        '返回最终状态并附 waited_ms；超时返回 timed_out=true，不会谎报"已完成"。',
      inputSchema: {
        type: 'object',
        properties: {
          session: { type: 'string' },
          timeout_ms: { type: 'integer', minimum: 1, maximum: 600000, description: '最长等待毫秒数，默认 30000' },
        },
        additionalProperties: false,
      },
      async run(args) {
        const sessionId = await ensureSession(args);
        const timeoutMs = args.timeout_ms === undefined ? 30000 : Number(args.timeout_ms);
        const startedAt = Date.now();
        let last = null;
        for (;;) {
          const remaining = timeoutMs - (Date.now() - startedAt);
          const callTimeout = Math.max(1000, Math.min(10000, remaining > 0 ? remaining : 1000));
          last = await rpc('record.status', withSession(sessionId, {}), callTimeout);
          const recording = last && last.recording === true;
          if (!recording) {
            return { ...(last || {}), waited_ms: Date.now() - startedAt, timed_out: false };
          }
          if (Date.now() - startedAt >= timeoutMs) {
            return { ...(last || {}), waited_ms: Date.now() - startedAt, timed_out: true };
          }
          await sleep(AWAIT_POLL_MS);
        }
      },
    },
  ];
}
