// mcp/tools-extra.mjs —— 补齐"协议已支持但 MCP 未暴露"的方法（2026-12-01，round 20）。
//
// 背景：`tools/migration/mcp-surface.mjs` 审计显示 4 个方法有实现却无 MCP 入口
// （`snapshot`、`wait-for-navigation`、`screenshot.read`、`screenshot.release`），
// 外加 有而我们没有的 `record_await`。对 MCP 客户端来说"有实现但没入口"等于不存在。
//
// 原则：
// 1. **纯增量**：只新增工具，不改既有工具的名字/参数/行为；
// 2. 不发明语义：4 个方法直接透传协议；`record_await` 自 A8 起有 `record.await` wire 方法，
//    直接转发（MCP 层只把 timeout_ms 换算成协议 timeoutMs），并保留历史输出字段
//    `waited_ms` / `timed_out`，不假装"等到了"；
// 3. **只暴露协议真支持的参数**：参数表由 mcpInputSchema(method) 从 lib/schemas.mjs 生成，
//    协议 schema 里有、run() 没有消费点的参数会被 `mcp/schema-audit.mjs` 的反向检查拦住
//    （R10 起 debt 白名单必须为 0：声明了就必须真转发，不能挂账）。

import { mcpInputSchema } from '../lib/mcp-schemas.mjs';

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
        const params = withSession(sessionId, {});
  // R10：snapshot 的协议 schema 后来补上了 maxTokens/maxDepth（lib/schemas.mjs 的 snapshot），
  // 本工具却还只发空参数（反向死参数）。未提供时保持省略，不改变既有“全量快照”语义。
        if (args.max_tokens !== undefined) params.maxTokens = Number(args.max_tokens);
        if (args.max_depth !== undefined) params.maxDepth = Number(args.max_depth);
        return rpc('snapshot', params);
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
      // A8：协议已有 record.await wire 方法（对齐 0.6 基线 tool.record_await），这里直接转发，
      // 不再在 MCP 层轮询 record.status。timeout_ms 仍是工具入参语义（本次等待预算），
      // 转成协议 timeoutMs；输出保留历史客户端依赖的 waited_ms / timed_out 字段。
      description:
        '等待录制结束/落盘完成（对应协议 record.await，对齐 record_await 语义）：' +
        '等待当前会话标签页的活跃录制结束。返回最终状态并附 waited_ms；超时返回 timed_out=true，不会谎报"已完成"。',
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
        const result = await rpc('record.await', withSession(sessionId, { timeoutMs }));
        if (!result || typeof result !== 'object') return result;
        return {
          ...result,
          waited_ms: Number(result.waitedMs) || 0,
          timed_out: result.timedOut === true,
        };
      },
    },
  ];
}
