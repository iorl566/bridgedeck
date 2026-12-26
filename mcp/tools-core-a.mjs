// mcp/tools-core-a.mjs —— MCP 工具分组。
import fs from 'node:fs';
import path from 'node:path';
import { mcpInputSchema } from '../lib/mcp-schemas.mjs';
import { readUpdateState } from '../lib/update-state.mjs';
import { parseHarReplayEntries, findHarReplayEntry } from '../lib/har-replay.mjs';
import { summarizeTrace } from '../lib/trace-summary.mjs';

export function createCoreATools({ rpc, ensureSession, withSession, parseDurationMs, runCliJson, HOME, state = {} }) {
  const TOOLS = [
    {
      name: 'browser_brief',
      description: '面向 agent 的页面简报：URL/标题、带 @eN ref 的观察、截断信息、待处理对话框与下一步建议。',
      inputSchema: {
        type: 'object',
        properties: { session: { type: 'string' } },
        additionalProperties: false,
      },
      async run(args) {
        const sessionId = await ensureSession(args);
        const observation = await rpc('observe', withSession(sessionId, { maxTokens: 1200, probeHover: false }));
        let dialog = null;
        try {
          const status = await rpc('dialog.status', withSession(sessionId, {}), 5000);
          dialog = { pending: status.pending === true, armed: status.armed === true, type: status.type || null };
        } catch {
          dialog = null;
        }
        const next = dialog && dialog.pending ? ['dialog accept', 'dialog dismiss'] : ['click @eN', 'fill @eN --value <text>', 'observe'];
        if (observation.truncated) next.push('observe --cursor <cursor>');
        return {
          session: sessionId,
          page: { url: observation.url || '', title: observation.title || '' },
          observation: {
            text: String(observation.observation || ''),
            refs: Number(observation.refs) || 0,
            truncated: observation.truncated === true,
            cursor: observation.cursor || null,
          },
          dialog,
          next,
          hint: dialog && dialog.pending ? '页面有待处理对话框，先 accept/dismiss 再继续。' : '使用 @eN ref 操作；导航后旧 ref 失效，重新 observe。',
        };
      },
    },
    {
      name: 'browser_update_state',
      description: '读取最近的 update check/fetch/stage/apply/rollback 与 auto 检查状态。',
      inputSchema: { type: 'object', properties: {}, additionalProperties: false },
      async run() {
        return readUpdateState(path.join(HOME, 'update-state.json'));
      },
    },
    {
      name: 'browser_session_start',
      description: '创建新的浏览器会话并返回 sessionId；可选 url 会在 start 后导航（wait_until 同 navigate）。',
      inputSchema: {
        type: 'object',
        properties: {
          browser: { type: 'string' },
          tab: { type: 'number' },
          focus: { type: 'boolean' },
          incognito: { type: 'boolean' },
          agent_name: { type: 'string' },
          project: { type: 'string' },
          controller_color: { type: 'string' },
          width: { type: 'integer', minimum: 1, maximum: 10000 },
          height: { type: 'integer', minimum: 1, maximum: 10000 },
          url: { type: 'string', minLength: 1 },
          wait_until: { type: 'string', enum: ['load', 'domcontentloaded', 'networkidle', 'commit'] },
        },
        additionalProperties: false,
      },
      async run(args) {
        const params = {};
        if (args.browser) params.browser = String(args.browser);
        if (args.tab) params.tab = args.tab;
        if (args.focus === true) params.noFocus = false; else params.noFocus = true;
        if (args.incognito) params.incognito = true;
        if (args.agent_name) {
          const controller = { name: String(args.agent_name) };
          if (args.project) controller.project = String(args.project);
          if (args.controller_color) controller.color = String(args.controller_color);
          params.controller = controller;
        } else if (args.project || args.controller_color) {
          throw new Error('project/controller_color 需要同时提供 agent_name');
        }
        if (args.width !== undefined) params.width = Number(args.width);
        if (args.height !== undefined) params.height = Number(args.height);
        const result = await rpc('session.start', params);
        state.sessionId = result.sessionId;
        if (!args.url) return result;
        const navParams = { url: String(args.url) };
        if (args.wait_until !== undefined) navParams.waitUntil = String(args.wait_until);
        const nav = await rpc('navigate', withSession(result.sessionId, navParams));
        return { ...result, nav };
      },
    },
    {
      name: 'browser_session_stop',
      description: '结束浏览器会话。',
      inputSchema: { type: 'object', properties: { session: { type: 'string' }, keep: { type: 'boolean' }, all: { type: 'boolean' } }, additionalProperties: false },
      async run(args) {
        if (args.all === true) {
          const result = await rpc('session.stop_all', { keep: args.keep === true });
          state.sessionId = null;
          return result;
        }
        const sessionId = args.session || state.sessionId;
        const result = await rpc('session.stop', { session: sessionId, keep: args.keep === true });
        if (state.sessionId === sessionId) state.sessionId = null;
        return result;
      },
    },
    {
      name: 'browser_audit',
      description: '读取操作审计。',
      inputSchema: { type: 'object', properties: { limit: { type: 'number', minimum: 1, maximum: 500 }, offset: { type: 'number' } }, additionalProperties: false },
      async run(args) {
        const params = {};
        if (args.limit) params.limit = args.limit;
        if (args.offset) params.offset = args.offset;
        return rpc('audit.list', params);
      },
    },
    {
      name: 'browser_settings',
      description: '读取或更新扩展设置（action=get|set）。',
      inputSchema: {
        type: 'object',
        properties: { action: { type: 'string', enum: ['get', 'set'] }, settings: { type: 'object' } },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        if (String(args.action) === 'get') return rpc('settings.get', {});
        if (String(args.action) === 'set') return rpc('settings.set', { patch: args.settings || {} });
        throw new Error('action 只能是 get|set');
      },
    },
    {
      name: 'browser_pair',
      description: '远程配对：action=create|list|redeem|revoke。',
      inputSchema: {
        type: 'object',
        properties: { action: { type: 'string', enum: ['create', 'list', 'redeem', 'revoke'] }, code: { type: 'string' }, ttl: { type: 'string' }, label: { type: 'string' } },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        const action = String(args.action || '');
        if (action === 'create') {
          const params = {};
          if (args.ttl) params.ttl = args.ttl;
          if (args.label) params.label = args.label;
          return rpc('pair.create', params);
        }
        if (action === 'list') return rpc('pair.list', {});
        if (action === 'redeem' || action === 'revoke') {
          if (!args.code) throw new Error(action + ' 需要 code');
          return rpc('pair.' + action, { code: args.code });
        }
        throw new Error('action 只能是 create|list|redeem|revoke');
      },
    },
    {
      name: 'browser_install_skill',
      description: '把内嵌技能安装到指定 Agent 目录（默认 dsh）。',
      inputSchema: {
        type: 'object',
        properties: { target: { type: 'string' }, dir: { type: 'string' }, force: { type: 'boolean' } },
        additionalProperties: false,
      },
      async run(args) {
        const argv = ['install-skill'];
        if (args.target) argv.push('--target', String(args.target));
        if (args.dir) argv.push('--dir', String(args.dir));
        if (args.force === true) argv.push('--force');
        return runCliJson(argv);
      },
    },
    {
      name: 'browser_recipe',
      description: 'Recipe：action=list|show|save|approve|run|rm。run 可传 params。',
      inputSchema: {
        type: 'object',
        properties: {
          action: { type: 'string', enum: ['list', 'show', 'save', 'approve', 'run', 'rm'] },
          name: { type: 'string' },
          file: { type: 'string' },
          params: { type: 'object' },
          confirm_human: { type: 'boolean' },
          by: { type: 'string' },
        },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        const action = String(args.action || '');
        const argv = ['recipe', action];
        if (args.name) argv.push(String(args.name));
        if (args.file) argv.push('--file', String(args.file));
        if (args.by) argv.push('--by', String(args.by));
        if (args.confirm_human === true) argv.push('--confirm-human');
        if (args.params && typeof args.params === 'object') {
          for (const [key, value] of Object.entries(args.params)) argv.push('--param', key + '=' + String(value));
        }
        return runCliJson(argv);
      },
    },
    {
      name: 'browser_update',
      description: '更新：action=state|check|fetch|auto。',
      inputSchema: {
        type: 'object',
        properties: {
          action: { type: 'string', enum: ['state', 'check', 'fetch', 'auto'] },
          source: { type: 'string' },
          out: { type: 'string' },
          key: { type: 'string' },
          enable: { type: 'boolean' },
        },
        required: ['action'],
        additionalProperties: false,
      },
      async run(args) {
        const action = String(args.action || '');
        const argv = ['update', action];
        if (args.source) argv.push('--source', String(args.source));
        if (args.out) argv.push('--out', String(args.out));
        if (args.key) argv.push('--key', String(args.key));
        if (args.enable === true) argv.push('--enable');
        if (args.enable === false) argv.push('--disable');
        return runCliJson(argv);
      },
    },
    {
      name: 'browser_record_start',
      description: '开始记录当前标签页的用户操作。',
      inputSchema: mcpInputSchema('record.start'),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, {});
        if (args.purpose) params.purpose = String(args.purpose);
        if (Number.isInteger(args.max_page_tokens)) params.maxPageTokens = args.max_page_tokens;
  // record.start 的其余协议参数此前只声明不转发（反向死参数），这里按 lib/schemas.mjs
  // 的 record.start 逐条 camelCase 透传；扩展 extension/src/dispatch.js:126 读取这些字段。
  // 未提供的保持省略，不改变既有 purpose/max_page_tokens 的省略语义。
        if (args.screenshots !== undefined) params.screenshots = args.screenshots === true;
        if (args.include_agent !== undefined) params.includeAgent = args.include_agent === true;
        if (args.capture_network !== undefined) params.captureNetwork = args.capture_network === true;
        if (args.url !== undefined) params.url = String(args.url);
        if (args.redact_values !== undefined) params.redactValues = args.redact_values === true;
        if (args.trace_version !== undefined) params.traceVersion = Number(args.trace_version);
        if (args.supports_tab_switch_steps !== undefined) params.supportsTabSwitchSteps = args.supports_tab_switch_steps === true;
        return rpc('record.start', params);
      },
    },
    {
      name: 'browser_record_stop',
      description: '停止记录并返回录制摘要。',
      inputSchema: mcpInputSchema('record.stop'),
      async run(args) {
        const sessionId = await ensureSession(args);
        return rpc('record.stop', withSession(sessionId, {}));
      },
    },
    {
      name: 'browser_record_list',
      description: '列出录制历史。',
      inputSchema: mcpInputSchema('record.list'),
      async run(args) {
        const sessionId = await ensureSession(args);
        return rpc('record.list', withSession(sessionId, {}));
      },
    },
    {
      name: 'browser_status',
      description: '查看 daemon/browser/session 状态。',
      inputSchema: { type: 'object', properties: {}, additionalProperties: false },
      async run() { return rpc('status', {}); },
    },
    {
      name: 'browser_plan',
      description: '一次串行执行多个已决定的动作；首个未完成的步骤即停止，不自动重试。',
      inputSchema: {
        type: 'object',
        properties: {
          steps: { type: 'array', description: '[{ "method": "click", "params": { "ref": "@e1" } }, ...]' },
          session: { type: 'string' },
        },
        required: ['steps'],
        additionalProperties: false,
      },
      async run(args) {
        if (!Array.isArray(args.steps) || args.steps.length === 0) throw new Error('steps 需要非空数组');
        const sessionId = await ensureSession(args);
        return rpc('plan', withSession(sessionId, { steps: args.steps }), 120000);
      },
    },
    {
      name: 'browser_observe',
      description: '观察当前页面，返回带 @eN ref 的语义树；vom=true 时额外返回结构化节点；facts=true 时附加 DOMSnapshot 几何/可见性/表单事实；ax=true 时附加 tables/unmappedAx。',
      inputSchema: mcpInputSchema('observe', { omit: ['sessionId', 'tabId'] }),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = withSession(sessionId, {});
        const mapping = {
          probe_hover: 'probeHover', debug_surfaces: 'debugSurfaces', closed_shadow: 'closedShadow',
          vom: 'vom', ax: 'ax', facts: 'facts', fallback_ax: 'fallbackAx', max_tokens: 'maxTokens', max_depth: 'maxDepth', cursor: 'cursor',
          vom_deep: 'vomDeep', vom_tree: 'vomTree', vom_rank: 'vomRank', vom_top: 'vomTop',
          vom_min_score: 'vomMinScore', vom_max_nodes: 'vomMaxNodes', vom_max_tokens: 'vomMaxTokens',
          vom_profile: 'vomProfile', vom_explain: 'vomExplain', vom_exclude_hidden: 'vomExcludeHidden', vom_per_group: 'vomPerGroup', vom_group_tokens: 'vomGroupTokens', vom_billing_model: 'vomBillingModel', vom_semantic_max_groups: 'vomSemanticMaxGroups', vom_semantic_min_score: 'vomSemanticMinScore', vom_semantic_max_tokens: 'vomSemanticMaxTokens', vom_group_context: 'vomGroupContext',
  // observe 的协议 schema 里还有这 7 个参数，此前手写 mapping 漏接线（反向死参数）。
  // 逐条补进同一张表即可生效（扩展侧 extension/src/tools/observation.js 读取这些字段）。
          vom_weights: 'vomWeights', deep_max_tokens: 'deepMaxTokens', compare_ax: 'compareAx',
          pipeline: 'pipeline', force: 'force', delta: 'delta', baseline: 'baseline',
        };
        for (const [arg, param] of Object.entries(mapping)) {
          if (args[arg] !== undefined) params[param] = args[arg];
        }
        return rpc('observe', params);
      },
    },
    {
      name: 'browser_navigate',
      description: '导航到 URL（等待加载完成）。',
      inputSchema: mcpInputSchema('navigate', { omit: ['sessionId', 'tabId'] }),
      async run(args) {
        const sessionId = await ensureSession(args);
        const params = { url: String(args.url) };
        if (args.wait_until !== undefined) params.waitUntil = String(args.wait_until);
        return rpc('navigate', withSession(sessionId, params));
      },
    },
    {
      name: 'browser_click',
      description: '点击元素（ref 或 CSS selector）；也可按截图坐标点击（image_x/image_y，配合 capture_id）。',
      inputSchema: mcpInputSchema('click', {
        extra: {
          capture_id: { type: 'string' },
          image_x: { type: 'integer' },
          image_y: { type: 'integer' },
        },
      }),
      async run(args) {
        const sessionId = await ensureSession(args);
 // 坐标点击： click(capture_id,image_x,image_y) 语义 → 我方已有的 click-point 方法。
 // 只在这三个参数出现时才路由，普通 ref/selector 点击行为完全不变。
        if (args.capture_id !== undefined || args.image_x !== undefined || args.image_y !== undefined) {
          const point = {};
          if (args.capture_id !== undefined) point.capture = String(args.capture_id);
          if (args.image_x !== undefined) point.imageX = Number(args.image_x);
          if (args.image_y !== undefined) point.imageY = Number(args.image_y);
          return rpc('click-point', withSession(sessionId, point));
        }
        const params = args.ref ? { ref: String(args.ref) } : { selector: String(args.selector) };
        if (args.text !== undefined) params.text = String(args.text);
        if (args.stable_ref !== undefined) params.stableRef = String(args.stable_ref);
        if (args.trusted !== undefined) params.trusted = args.trusted === true;
        if (args.force !== undefined) params.force = args.force === true;
        if (args.wait_timeout !== undefined) params.waitTimeoutMs = Number(args.wait_timeout);
        if (args.button !== undefined) params.button = String(args.button);
        if (args.click_count !== undefined) params.clickCount = Number(args.click_count);
        if (args.modifiers !== undefined) params.modifiers = args.modifiers;
  // settle_ms 是协议 click 的动作后同步预算（dispatch.js:452 统一消费），以前只声明不转发。
        if (args.settle_ms !== undefined) params.settleMs = Number(args.settle_ms);
        return rpc('click', withSession(sessionId, params));
      },
    },
    {
      name: 'browser_click_backend',
      description: '按 backendNodeId 点击 AX/DOMSnapshot 发现但没有 @eN ref 的元素（closed shadow、page-lib 漏掉的节点）。先用 observe --ax --vom 从 unmappedAx 取 backendNodeId。',
      inputSchema: mcpInputSchema('click-backend', { omit: ['sessionId', 'tabId'] }),
      async run(args) {
        const sessionId = await ensureSession(args);
        const backendId = Number(args.backend_id);
        return rpc('click-backend', withSession(sessionId, { backendId }));
      },
    },
    {
      name: 'browser_fill',
      description: '向输入框填值（ref 或 selector）。',
      inputSchema: mcpInputSchema('fill'),
      async run(args) {
        const sessionId = await ensureSession(args);
  // fill 的协议 schema 有 stableRef/settleMs；以前 run 只按 ref/selector 定位，
  // 这两个参数声明了不转发（反向死参数）。target 只在真给了对应入参时才带上，
  // 不再把缺失的 selector 拼成字符串 "undefined"。
        const target = {};
        if (args.ref) target.ref = String(args.ref);
        else if (args.selector !== undefined) target.selector = String(args.selector);
        if (args.stable_ref !== undefined) target.stableRef = String(args.stable_ref);
        const params = { ...target, value: String(args.value), noClear: args.no_clear === true };
        if (args.trusted !== undefined) params.trusted = args.trusted === true;
        if (args.force !== undefined) params.force = args.force === true;
        if (args.wait_timeout !== undefined) params.waitTimeoutMs = Number(args.wait_timeout);
        if (args.settle_ms !== undefined) params.settleMs = Number(args.settle_ms);
        return rpc('fill', withSession(sessionId, params));
      },
    },
    {
      name: 'browser_read',
      description: '读取元素文本。',
      inputSchema: mcpInputSchema('read', {
        omit: ['sessionId', 'tabId'],
        extra: {
          context: {
            type: 'string',
  // context 是 strict 策略下的合作上下文令牌（不是文本裁剪开关）。扩展在提供时校验：
  // 不匹配/已失效回 E_CONTEXT_STALE；不提供则不要求，也不消耗 strict 的一次性令牌。
            description: 'strict 策略下的合作上下文令牌；提供时由扩展校验（不匹配回 E_CONTEXT_STALE），不改变返回文本。',
          },
        },
      }),
      async run(args) {
        const sessionId = await ensureSession(args);
  // read 的协议 schema 有 stableRef；以前只按 ref/selector 定位（反向死参数）。
  // 只带 stable_ref 时不再拼出 selector:"undefined"，把定位交给扩展的 stableRef 解析
  // （extension/src/dispatch.js:339 统一把 stableRef 换成当前 ref）。
        const params = args.ref
          ? { ref: String(args.ref) }
          : (args.selector !== undefined ? { selector: String(args.selector) } : {});
        if (args.stable_ref !== undefined) params.stableRef = String(args.stable_ref);
        if (args.all !== undefined) params.all = args.all === true;
        if (args.fields_json !== undefined) {
          let fields;
          try {
            fields = JSON.parse(String(args.fields_json));
          } catch (error) {
            const e = new Error('fields_json 不是合法 JSON：' + String(error && error.message ? error.message : error));
            e.code = 'E_BAD_ARG';
            e.hint = 'fields_json 必须是 JSON 数组，例如 "[{"name":"title","selector":"h1"}]"；也可直接传 fields 数组。';
            throw e;
          }
          if (!Array.isArray(fields)) {
            const e = new Error('fields_json 解析结果不是数组');
            e.code = 'E_BAD_ARG';
            e.hint = 'fields_json 必须是 JSON 数组，例如 "[{"name":"title","selector":"h1"}]"；也可直接传 fields 数组。';
            throw e;
          }
          params.fields = fields;
        } else if (args.fields !== undefined) {
          params.fields = args.fields;
        }
        if (args.context) params.context = String(args.context);
  // max_nodes/max_bytes 是协议 read 的既有限制参数，之前 schema 有、run 没转发。
  // 只在数字 > 0 时发送，缺省保持“不限”，不改变既有的省略语义。
        if (Number(args.max_nodes) > 0) params.maxNodes = Math.trunc(Number(args.max_nodes));
        if (Number(args.max_bytes) > 0) params.maxBytes = Math.trunc(Number(args.max_bytes));
        return rpc('read', withSession(sessionId, params));
      },
    },
  ];
  return TOOLS;
}
