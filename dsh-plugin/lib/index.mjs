// lib/index.mjs —— DSH 插件入口：把 bridge CLI 包装成 browser_* 工具
import z from '@deepseek-ai/schemastery';
import { defineTool } from '@deepseek-ai/dsh-tools';
import { createRunner } from './bridge.mjs';
import { buildToolSpecs } from './tools.mjs';
import { renderToolResult, wrapToolExecute } from './tool-output.mjs';
import { createPluginStartJournal, defaultJournalPath, recoverOrphanStarts } from './start-journal.mjs';
import { safeRegisterBundledSkill } from './skill-register.mjs';

export const name = 'browser-bridge-tools';
export const inject = ['tools'];

export const Config = z.object({
  /** bridge CLI 的绝对路径；留空时按插件位置推导，再退回环境变量 BB_CLI。 */
  bridgeCli: z.string().default('').volatile(),
  /** 跑 CLI 的 node 可执行文件；留空用当前进程的 node。 */
  nodePath: z.string().default('').volatile(),
  /** 覆盖 BB_HOME（daemon 状态目录），便于和桌面端隔离。 */
  home: z.string().default('').volatile(),
  /** 默认会话作用域：注入 BB_SESSION_SCOPE，工具未传 sessionId 时按 controller name/project 选会话。 */
  sessionScope: z.string().default('').volatile(),
  /** 单次 CLI 调用超时。 */
  timeoutMs: z.number().default(120000).volatile(),
  /** 工具集：all（默认，37 个）| core（常用 12 个，降低上下文占用）。 */
  toolGroups: z.string().default('all').volatile(),
});

function readConfig(config, key, fallback) {
  const value = config ? config[key] : undefined;
  if (value && typeof value.get === 'function') {
    const inner = value.get();
    return inner === undefined || inner === null || inner === '' ? fallback : inner;
  }
  return value === undefined || value === null || value === '' ? fallback : value;
}

// 工具输出统一由 lib/tool-output.mjs 渲染：成功值是 JSON，失败值带错误码与下一步动作。

export function apply(ctx, config) {
  const settings = {
    bridgeCli: readConfig(config, 'bridgeCli', ''),
    nodePath: readConfig(config, 'nodePath', ''),
    home: readConfig(config, 'home', ''),
    sessionScope: readConfig(config, 'sessionScope', ''),
    timeoutMs: Number(readConfig(config, 'timeoutMs', 120000)),
  };

  // 技能注册不依赖 CLI 是否可用：即使 bridge CLI 缺失，技能目录仍应可发现。
  ctx.effect(() => safeRegisterBundledSkill(ctx), 'browser-bridge-tools:skill');
  if (typeof ctx.on === 'function') {
    const agentRegistrations = new Map();
    ctx.effect(() => {
      const stopCreated = ctx.on('agent/created', ({ agent }) => {
        if (!agent || !agent.ctx || agentRegistrations.has(agent)) return;
        agentRegistrations.set(agent, safeRegisterBundledSkill(agent.ctx));
      });
      const stopDisposed = ctx.on('agent/disposed', ({ agent }) => {
        const dispose = agentRegistrations.get(agent);
        if (dispose) dispose();
        agentRegistrations.delete(agent);
      });
      return () => {
        stopCreated();
        stopDisposed();
        for (const dispose of agentRegistrations.values()) dispose();
        agentRegistrations.clear();
      };
    }, 'browser-bridge-tools:skill-agents');
  }

  let run;
  try {
    const runnerOptions = { ...settings };
    if (settings.sessionScope) runnerOptions.env = { BB_SESSION_SCOPE: settings.sessionScope };
    run = createRunner(runnerOptions);
  } catch (error) {
    ctx.logger.warn('BridgeDeck插件未注册工具：%s', (error && error.message) || error);
    return;
  }

  const startJournal = createPluginStartJournal({ filePath: defaultJournalPath(settings.home) });
  const CORE_TOOLS = new Set([
    'browser_status', 'browser_session_start', 'browser_session_stop', 'browser_navigate',
    'browser_observe', 'browser_act', 'browser_read', 'browser_screenshot',
    'browser_dialog', 'browser_tab', 'browser_network', 'browser_debug',
  ]);
  const specs = buildToolSpecs(run, { journal: startJournal });
  const group = String(settings.toolGroups || 'all');
  // lazy：只注册 12 个核心工具 + 一个 browser_toolbox 入口；其余工具按需 list/describe/call。
  const toolboxSpec = {
    name: 'browser_toolbox',
    description: '按需访问未注册的 BridgeDeck 工具：action=list 列出全部工具，describe 查看参数，call 执行 name+args。',
    parameters: {
      action: { type: 'string', enum: ['list', 'describe', 'call'], description: 'list/describe/call' },
      name: { type: 'string', description: '目标工具名（describe/call 时需要）' },
      args: { type: 'object', additionalProperties: true, description: 'call 时的参数对象' },
    },
    async execute(args, exec) {
      const action = String((args && args.action) || 'list');
      const name = String((args && args.name) || '');
      const spec = specs.find((item) => item.name === name);
      if (action === 'list') return { tools: specs.map((item) => ({ name: item.name, description: item.description })) };
      if (!spec) throw new Error('未知工具：' + name + '（先 action=list）');
      if (action === 'describe') return { name: spec.name, description: spec.description, parameters: spec.parameters };
      if (action === 'call') return spec.execute((args && args.args) || {}, exec);
      throw new Error('未知 action：' + action);
    },
  };
  const activeSpecs = group === 'core' ? specs.filter((spec) => CORE_TOOLS.has(spec.name))
    : group === 'lazy' ? [...specs.filter((spec) => CORE_TOOLS.has(spec.name)), toolboxSpec]
      : specs;
  for (const spec of activeSpecs) {
    ctx.effect(
      () => ctx.tools.register(defineTool({
        name: spec.name,
        description: spec.description,
        parameters: spec.parameters,
        output: {
          schema: { type: 'object', additionalProperties: true },
          render: (args, value) => renderToolResult(args, value),
        },
        // 失败不抛给运行时，而是转成带恢复指引的结构化结果（见 lib/tool-output.mjs）。
        execute: wrapToolExecute(spec),
      })),
      'browser-bridge-tools:' + spec.name,
    );
  }
  ctx.logger.info('BridgeDeck已注册 %d 个工具（toolGroups=%s）', activeSpecs.length, group);
  // 后台回收上次插件崩溃/超时遗留的 starting 记录；失败不影响工具注册。
  void recoverOrphanStarts({ run, journal: startJournal })
    .then((results) => {
      if (results.length) ctx.logger.info('BridgeDeck启动回收：%s', JSON.stringify(results));
    })
    .catch(() => {});
}
