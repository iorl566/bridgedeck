// mcp/tools-debug-b.mjs —— MCP 工具分组。
import fs from 'node:fs';
import path from 'node:path';
import { mcpInputSchema } from '../lib/mcp-schemas.mjs';
import { readUpdateState } from '../lib/update-state.mjs';
import { parseHarReplayEntries, findHarReplayEntry } from '../lib/har-replay.mjs';
import { summarizeTrace } from '../lib/trace-summary.mjs';

export function createDebugBTools({ rpc, ensureSession, withSession, parseDurationMs, runCliJson, HOME, state = {} }) {
  const TOOLS = [
    {
      name: 'browser_network_list',
      description: '列出网络采集记录。',
      inputSchema: mcpInputSchema('network.list', { extra: { filter_text: { type: 'string', description: '按 URL 子串过滤（便捷写法）' } } }),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, {});
        if (typeof args.filter === 'string') params.filter = { urlContains: String(args.filter) };
        else if (args.filter && typeof args.filter === 'object') params.filter = args.filter;
        if (args.filter_text) params.filter = { ...(params.filter || {}), urlContains: String(args.filter_text) };
        if (args.since != null) params.since = args.since;
        if (args.limit != null) params.limit = args.limit;
        if (args.max_text_chars != null) params.maxTextChars = Math.max(1, Number(args.max_text_chars));
        return rpc('network.list', params);
      },
    },
    {
      name: 'browser_rule_list',
      description: '列出当前标签页的调试规则。',
      inputSchema: mcpInputSchema('debug.rule_list'),
      async run(args) { return rpc('debug.rule_list', withSession(await ensureSession(args), {})); },
    },
    {
      name: 'browser_rule_add',
      description: '添加调试规则（match/effect）。',
      inputSchema: mcpInputSchema('debug.rule_add', { required: ['rule'] }),
      async run(args) {
        return rpc('debug.rule_add', withSession(await ensureSession(args), { rule: args.rule }));
      },
    },
    {
      name: 'browser_rule_clear',
      description: '清空当前标签页的调试规则。',
      inputSchema: mcpInputSchema('debug.rule_clear'),
      async run(args) { return rpc('debug.rule_clear', withSession(await ensureSession(args), {})); },
    },
    {
      name: 'browser_rule_set',
      description: '启用/停用/删除调试规则：action=enable|disable|remove。',
      inputSchema: {
        type: 'object',
        properties: { action: { type: 'string', enum: ['enable', 'disable', 'remove'] }, id: { type: 'integer' }, session: { type: 'string' } },
        required: ['action', 'id'],
        additionalProperties: false,
      },
      async run(args) {
        const action = String(args.action || '');
        if (!['enable', 'disable', 'remove'].includes(action)) throw new Error('action 只能是 enable|disable|remove');
        return rpc('debug.rule_' + action, withSession(await ensureSession(args), { id: args.id }));
      },
    },
    {
      name: 'browser_video_start',
      description: '开始录制当前标签页视频。',
      inputSchema: mcpInputSchema('video.start', { extra: { duration: { type: 'string', description: '如 30s / 500ms；与 duration_ms 二选一' } } }),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, {});
        const durationMs = Number.isInteger(args.duration_ms) ? args.duration_ms : parseDurationMs(args.duration);
        if (Number.isInteger(durationMs)) params.durationMs = durationMs;
        if (args.quality) params.quality = String(args.quality);
  // R10：video.start 的协议 schema 还声明了 encoder/forceFrames 与录制预算（extension/src/video.js
  // 读取：encoder|forceFrames 决定编码路径，maxDurationMs/maxSegmentBytes/maxTotalBytes/maxConcurrent
  // 是预算），以前只转发 duration/quality（反向死参数）。未提供的保持省略。
        if (args.encoder !== undefined) params.encoder = String(args.encoder);
        if (args.force_frames !== undefined) params.forceFrames = args.force_frames === true;
        if (args.max_duration_ms !== undefined) params.maxDurationMs = Number(args.max_duration_ms);
        if (args.max_segment_bytes !== undefined) params.maxSegmentBytes = Number(args.max_segment_bytes);
        if (args.max_total_bytes !== undefined) params.maxTotalBytes = Number(args.max_total_bytes);
        if (args.max_concurrent !== undefined) params.maxConcurrent = Number(args.max_concurrent);
        return rpc('video.start', params);
      },
    },
    {
      name: 'browser_video_stop',
      description: '停止视频录制；带 out 时复用 CLI video save 把录制写成本地文件（overwrite 覆盖已存在文件）。',
      inputSchema: mcpInputSchema('video.stop', {
        extra: {
          recording_id: { type: 'string', description: '录制 id；省略则停当前录制' },
  // M-video：落盘参数属于本地 CLI（video save），不新增协议方法/工具。
          out: { type: 'string', description: '保存到本地路径（给 out 时必须同时给 recording/recording_id）' },
          overwrite: { type: 'boolean', description: '目标文件已存在时覆盖' },
        },
      }),
      async run(args) {
        const recording = args.recording || args.recording_id;
        const out = args.out !== undefined && args.out !== null ? String(args.out).trim() : '';
  // 先校验再停：没有 id 时无法 save，明确报 E_BAD_ARG，避免“停了却落不了盘”。
        if (out && !recording) {
          const e = new Error('指定 out 时必须给 recording');
          e.code = 'E_BAD_ARG';
          e.hint = '先传 recording（或用 browser_video_list 查录制 id）再给 out；只停止录制就去掉 out。';
          throw e;
        }
        const params = {};
        if (recording) params.recording = String(recording);
        const stopped = await rpc('video.stop', params);
        if (!out) return stopped;
  // video save 与 CLI 同语义：video fetch + 落盘（含 record 收尾宽限重试、faststart 重封装）。
        const cli = ['video', 'save', String(recording), '--out', out];
        if (args.overwrite === true) cli.push('--overwrite');
        const saved = await runCliJson(cli);
        return { ...stopped, saved };
      },
    },
    {
      name: 'browser_video_recover',
      description: '从已持久化的录制分片恢复视频。',
      inputSchema: { type: 'object', properties: { session: { type: 'string' } }, additionalProperties: false },
      async run(args) { return rpc('video.recover', withSession(await ensureSession(args), {})); },
    },
    {
      name: 'browser_video_status',
      description: '查看当前视频录制状态。',
      inputSchema: mcpInputSchema('video.status'),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, {});
        if (args.recording) params.recording = String(args.recording);
        return rpc('video.status', params);
      },
    },
    {
      name: 'browser_video_list',
      description: '列出已保存的视频录制。',
      inputSchema: mcpInputSchema('video.list'),
      async run(args) {
        const sessionId = args.session || state.sessionId || null;
        return rpc('video.list', sessionId ? { session: sessionId } : {});
      },
    },
    {
      name: 'browser_video_trim',
      description: '本地 MP4 裁剪（不转码）。',
      inputSchema: {
        type: 'object',
        properties: { input: { type: 'string' }, out: { type: 'string' }, start: { type: 'string' }, end: { type: 'string' } },
        required: ['input', 'out'],
        additionalProperties: false,
      },
      async run(args) {
        const cli = ['video', 'trim', String(args.input), '--out', String(args.out)];
        if (args.start) cli.push('--start', String(args.start));
        if (args.end) cli.push('--end', String(args.end));
        return runCliJson(cli);
      },
    },
    {
      name: 'browser_video_info',
      description: '本地 MP4 信息（编码/尺寸/帧数/时长）。',
      inputSchema: { type: 'object', properties: { input: { type: 'string' } }, required: ['input'], additionalProperties: false },
      async run(args) { return runCliJson(['video', 'info', String(args.input)]); },
    },
    {
      name: 'browser_video_split',
      description: '本地 MP4 按 GOP 分段。',
      inputSchema: {
        type: 'object',
        properties: { input: { type: 'string' }, out_dir: { type: 'string' }, parts: { type: 'integer', minimum: 2, maximum: 10 } },
        required: ['input', 'out_dir'],
        additionalProperties: false,
      },
      async run(args) {
        const cli = ['video', 'split', String(args.input), '--out-dir', String(args.out_dir)];
        if (args.parts) cli.push('--parts', String(args.parts));
        return runCliJson(cli);
      },
    },
    {
      name: 'browser_video_merge',
      description: '本地 MP4 合并（要求编码/分辨率一致，不转码）。',
      inputSchema: {
        type: 'object',
        properties: { inputs: { type: 'array', items: { type: 'string' }, minItems: 2 }, out: { type: 'string' } },
        required: ['inputs', 'out'],
        additionalProperties: false,
      },
      async run(args) {
        const inputs = (Array.isArray(args.inputs) ? args.inputs : []).map(String);
        if (inputs.length < 2) throw new Error('video merge 需要至少两个输入');
        return runCliJson(['video', 'merge', ...inputs, '--out', String(args.out)]);
      },
    },
    {
      name: 'browser_window',
      description: '窗口路由：action=list|focus|ensure|resize。',
      inputSchema: {
        type: 'object',
        properties: { action: { type: 'string', enum: ['list', 'focus', 'ensure', 'resize'] }, window_id: { type: 'number', minimum: 0 }, width: { type: 'number', minimum: 1 }, height: { type: 'number', minimum: 1 }, session: { type: 'string' } },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        const action = String(args.action || '');
        if (action === 'list') return rpc('window.list', {});
        if (action === 'ensure') return rpc('window.ensureAgent', withSession(await ensureSession(args), {}));
        if (action === 'focus') {
          if (!Number.isInteger(args.window_id)) throw new Error('focus 需要 window_id');
          return rpc('window.focus', { windowId: args.window_id });
        }
        if (action === 'resize') {
          if (!Number.isInteger(args.width) || !Number.isInteger(args.height)) throw new Error('resize 需要 width/height');
          const params = { width: args.width, height: args.height };
          if (Number.isInteger(args.window_id)) params.windowId = args.window_id;
          return rpc('window.resize', params);
        }
        throw new Error('action 只能是 list|focus|ensure|resize');
      },
    },
    {
      name: 'browser_wait_for',
      description: '等待元素出现/可见。',
      inputSchema: mcpInputSchema('wait-for-element'),
      async run(args) {
        const sessionId = await ensureSession(args);
  // R10：wait-for-element 的协议 schema 有 stableRef/pollMs，以前只按 ref/selector 定位、轮询间隔
  // 固定（反向死参数）。只给 stable_ref 时不再拼出 selector:"undefined"，由扩展 side 的
  // dispatch（extension/src/dispatch.js:339）把 stableRef 换成当前 ref。
        const target = args.ref
          ? { ref: args.ref }
          : (args.selector !== undefined ? { selector: args.selector } : {});
        const params = withSession(sessionId, { ...target, timeoutMs: args.timeout_ms || 5000 });
        if (args.state) params.state = String(args.state);
        if (args.operation_id) params.operationId = String(args.operation_id);
        if (args.stable_ref !== undefined) params.stableRef = String(args.stable_ref);
        if (args.poll_ms !== undefined) params.pollMs = Number(args.poll_ms);
        return rpc('wait-for-element', params);
      },
    },
    {
      name: 'browser_cooperate_sync',
      description: '签发 context/observation 收据。match_text 支持单串或多串（多串命中任一即折叠）。',
      inputSchema: {
        type: 'object',
        properties: {
          session: { type: 'string' },
          policy: { type: 'string', enum: ['auto', 'strict', 'target'] },
 // A6（外部协议对齐）：match_text 允许单串 string 或多串 string[]（最多 20 串），原样转发给
 // cooperate.sync 的 matchText（扩展侧 foldObservation 支持两种形态）。
          match_text: { type: ['string', 'array'], items: { type: 'string' }, maxItems: 20 },
          context_lines: { type: 'integer', minimum: 0, maximum: 20 },
          wait_for: { type: 'string' }, wait_not: { type: 'string' },
          timeout_ms: { type: 'integer', minimum: 1, maximum: 120000 },
 // cooperate.max_tokens：返回体 token 预算（近似 4 字符≈1 token）
          max_tokens: { type: 'integer', minimum: 1 },
          settle: { type: 'boolean' },
        },
        additionalProperties: false,
      },
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = { session: sessionId };
        if (args.policy) params.policy = String(args.policy);
        if (Array.isArray(args.match_text)) {
          const needles = args.match_text.map((value) => String(value)).filter((value) => value !== '');
          if (needles.length) params.matchText = needles;
        } else if (args.match_text) {
          params.matchText = String(args.match_text);
        }
        if (Number.isInteger(args.context_lines)) params.contextLines = Math.max(0, Math.min(20, args.context_lines));
        if (Number.isInteger(args.max_tokens)) params.maxTokens = Math.max(1, args.max_tokens);
        const deadline = Date.now() + (Number.isInteger(args.timeout_ms) ? Math.max(1, Math.min(120000, args.timeout_ms)) : 5000);
  // A5：timeout_ms 是整体预算，也要约束每次 rpc 的传输超时。此前不传第三参，
  // 传输层按默认 60s 掐断，调用方给 120s 也只能等 60s。每次取剩余预算（留 1s 余量），
  // 单次上限 60s、下限 1s（不把 0/负数传给传输层），三处 rpc 共用。
        const rpcTimeoutMs = () => Math.max(1000, Math.min(60000, deadline - Date.now() - 1000));
        let last = null;
        for (let attempt = 0; attempt < 3; attempt += 1) {
          try { last = await rpc('cooperate.sync', params, rpcTimeoutMs()); break; } catch (error) {
            if (args.settle !== true || attempt === 2) throw error;
            await new Promise((resolve) => setTimeout(resolve, 200));
          }
        }
        const waitFor = args.wait_for === undefined ? null : String(args.wait_for);
        const waitNot = args.wait_not === undefined ? null : String(args.wait_not);
        if (waitFor === null && waitNot === null) return last;
        while (Date.now() < deadline) {
          const text = String((last && last.observation && last.observation.text) || (last && last.text) || JSON.stringify(last || ''));
          if (waitFor !== null && !text.includes(waitFor)) { await new Promise((resolve) => setTimeout(resolve, 200)); last = await rpc('cooperate.sync', params, rpcTimeoutMs()); continue; }
          if (waitNot !== null && text.includes(waitNot)) { await new Promise((resolve) => setTimeout(resolve, 200)); last = await rpc('cooperate.sync', params, rpcTimeoutMs()); continue; }
          last.wait_satisfied = true;
          return last;
        }
        last.wait_satisfied = false;
        return last;
      },
    },
    {
      name: 'browser_dialog',
      description: '处理原生对话框：action=status|accept|dismiss|arm|list。',
      inputSchema: {
        type: 'object',
        properties: {
          action: { type: 'string', enum: ['status', 'accept', 'dismiss', 'arm', 'list'] },
          id: { type: 'number', minimum: 1 }, text: { type: 'string' }, session: { type: 'string' },
          alert: { type: 'string' }, confirm: { type: 'string' }, prompt: { type: 'string' }, prompt_text: { type: 'string' }, queue: { type: 'boolean' },
        },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        const sessionId = await ensureSession(args);
        const action = String(args.action);
        if (action === 'status') return rpc('dialog.status', { session: sessionId });
        if (action === 'list') return rpc('dialog.list', { session: sessionId });
        if (action === 'arm') {
          const params = { session: sessionId };
          for (const key of ['alert', 'confirm', 'prompt']) if (args[key]) params[key] = String(args[key]);
          if (args.prompt_text) params.promptText = String(args.prompt_text);
          if (args.queue === true) params.queue = true;
          return rpc('dialog.arm', params);
        }
        const method = action === 'accept' ? 'dialog.accept' : 'dialog.dismiss';
        return rpc(method, { session: sessionId, id: args.id, text: args.text });
      },
    },
    {
      name: 'browser_ledger',
      description: '查看/确认预写意图账本：action=status|resolve。',
      inputSchema: {
        type: 'object',
        properties: {
          action: { type: 'string', enum: ['status', 'resolve'] },
          id: { type: 'string' }, outcome: { type: 'string', enum: ['confirmed', 'not-applied'] },
        },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        const action = String(args.action);
        if (action === 'status') return runCliJson(['ledger', 'status', '--json']);
        if (!args.id) throw new Error('ledger resolve 需要 id');
        if (!['confirmed', 'not-applied'].includes(String(args.outcome))) throw new Error('outcome 只能是 confirmed|not-applied');
        return runCliJson(['ledger', 'resolve', String(args.id), '--outcome', String(args.outcome), '--json']);
      },
    },
    {
      name: 'browser_wait_ms',
      description: '等待指定毫秒（本地 sleep，不触达页面）。',
      inputSchema: { type: 'object', properties: { ms: { type: 'number', minimum: 0 } }, required: ['ms'], additionalProperties: false },
      async run(args) {
        const ms = Math.max(0, Math.min(600000, Number(args.ms) || 0));
        await new Promise((resolve) => setTimeout(resolve, ms));
        return { ok: true, waitedMs: ms };
      },
    },
    {
      name: 'browser_view',
      description: '查看本地保存的观察/证据文本，可带 find 过滤。',
      inputSchema: {
        type: 'object',
        properties: { file: { type: 'string' }, find: { type: 'string' } },
        required: ['file'],
        additionalProperties: false,
      },
      async run(args) {
        const argv = ['view', String(args.file), '--json'];
        if (args.find) argv.push('--find', String(args.find));
        return runCliJson(argv);
      },
    },
  ];
  return TOOLS;
}
