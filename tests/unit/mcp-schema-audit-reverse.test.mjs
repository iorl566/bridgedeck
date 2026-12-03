// tests/unit/mcp-schema-audit-reverse.test.mjs —— R9 SCHEMA 的反向审计：schema 声明了但 run 从不消费。
//
// 背景（reports/gap/mcp.json M8）：schema-audit 原来只查“run 读了 schema 没声明”（runtime-arg），
// 不查反方向“schema 声明了、run 从不读”。本文件锁定四件事：
//   1. 真实 100 工具集反向审计 clean（0 finding），且 forwardProtocolArgs 泛化转发被正确识别；
//   2. 构造一个“声明了没读”的假工具，审计必须拦住（runtime-arg，反向死参数）；
//   3. 白名单逐条写 kind + reason，整工具豁免（'*' / true / 字符串）会被拒绝；
//   4. 白名单不能整工具豁免：同一工具里新增未登记入参照样被拦；陈旧条目不阻断、只进 stale 提示。
import test from 'node:test';
import assert from 'node:assert/strict';
import { TOOLS, TOOL_CONTRACT_AUDIT } from '../../mcp/server.mjs';
import { TOOL_METHODS } from '../../mcp/tool-methods.mjs';
import { TOOL_CONTRACTS } from '../../mcp/tool-contracts.mjs';
import {
  GENERIC_MCP_ARGS,
  UNCONSUMED_ARG_ALLOWLIST,
  UNCONSUMED_KINDS,
  auditToolArgConsumption,
  auditToolContracts,
  collectForwardedMcpArgs,
  validateUnconsumedAllowlist,
} from '../../mcp/schema-audit.mjs';

const cloneTools = () => TOOLS.map((tool) => ({ ...tool, inputSchema: structuredClone(tool.inputSchema) }));
const reverseErrors = (report) => report.errors.filter((error) => error.message.includes('反向死参数'));

test('真实 100 工具集：反向审计 0 finding，工具数仍是 100', () => {
  const report = auditToolContracts({ tools: TOOLS, toolMethods: TOOL_METHODS });
  assert.equal(report.stats.tools, 100);
  assert.equal(report.ok, true, report.errors.map((error) => error.code + ':' + error.tool + ':' + error.message).join('\n'));
  assert.equal(report.errors.length, 0);
  assert.equal(report.stats.unconsumedArgs, 0);
  assert.equal(reverseErrors(report).length, 0);
  // 消费侧的统计非空：绝大多数入参是靠读/动态表/泛化转发被识别的。
  assert.ok(report.stats.consumedArgs >= 300, '消费入参 ' + report.stats.consumedArgs);
  assert.ok(report.reverse.allowlisted.length >= 10, '白名单条目 ' + report.reverse.allowlisted.length);
  assert.equal(TOOL_CONTRACT_AUDIT.ok, true);
});

test('forwardProtocolArgs 泛化转发被识别：单方法工具不靠 args.X 也不误报', () => {
  const press = TOOLS.find((tool) => tool.name === 'browser_press');
  const forwarded = collectForwardedMcpArgs(press, TOOL_METHODS.browser_press);
  // wait_timeout → waitTimeoutMs 是别名（snakeName 与 mcpInputSchema 同源），必须命中。
  assert.ok(forwarded.has('wait_timeout'), JSON.stringify([...forwarded]));
  const consumption = auditToolArgConsumption(press, { methods: TOOL_METHODS.browser_press });
  assert.deepEqual(consumption.unconsumed, []);
  const waitTimeout = consumption.args.find((item) => item.arg === 'wait_timeout');
  assert.equal(waitTimeout.mode, 'forward');

  // 手写 mapping 表（observe）走动态消费：probe_hover 不是 args.X，但确实被转发。
  const observe = TOOLS.find((tool) => tool.name === 'browser_observe');
  const observeConsumption = auditToolArgConsumption(observe, { methods: TOOL_METHODS.browser_observe });
  const probe = observeConsumption.args.find((item) => item.arg === 'probe_hover');
  assert.equal(probe.mode, 'dynamic');
});

test('假工具“声明了没读”：反向死参数被拦（runtime-arg）', () => {
  const tools = cloneTools();
  const observe = tools.find((tool) => tool.name === 'browser_observe');
  // 只读一个参数：其余 schema 声明全部变成“声明了没读”。源码里也不再出现它们的名字。
  observe.run = async (args) => ({ value: args.vom });
  const report = auditToolContracts({ tools, toolMethods: TOOL_METHODS });
  assert.equal(report.ok, false);
  const reverse = reverseErrors(report).filter((error) => error.tool === 'browser_observe');
  assert.ok(reverse.length > 0, '应报出反向死参数');
  assert.ok(reverse.some((error) => error.message.includes('args.probe_hover')), reverse.map((error) => error.message).join('\n'));
  assert.equal(reverse.every((error) => error.code === 'runtime-arg'), true);
  // R10：debt 已清零，observe 的 vom_weights 现在由 run() 的手写 mapping 真转发；
  // 假 run 把它丢掉以后必须照常报出来（不再有任何白名单兜底）。
  assert.ok(reverse.some((error) => error.message.includes('args.vom_weights')), 'vom_weights 不该再被放行：' + reverse.map((error) => error.message).join('\n'));
});

test('白名单逐条写理由：每个条目都有 kind + reason', () => {
  assert.deepEqual(validateUnconsumedAllowlist(UNCONSUMED_ARG_ALLOWLIST), []);
  const debtEntries = [];
  for (const [toolName, entries] of Object.entries(UNCONSUMED_ARG_ALLOWLIST)) {
    assert.equal(typeof entries, 'object', toolName);
    assert.equal(Array.isArray(entries), false, toolName);
    for (const [arg, entry] of Object.entries(entries)) {
      assert.ok(UNCONSUMED_KINDS.includes(entry.kind), toolName + '.' + arg + ' kind=' + entry.kind);
      assert.equal(typeof entry.reason, 'string', toolName + '.' + arg);
      assert.ok(entry.reason.trim().length >= 8, toolName + '.' + arg + ' 理由太短');
      // 理由必须点名“为什么还没接线/由谁消费”，不能是“整工具豁免”这种空话。
      assert.ok(/run|helper|mapping|schema|转发|消费/.test(entry.reason), toolName + '.' + arg + ' 理由缺少机制说明');
      if (entry.kind === 'debt') debtEntries.push(toolName + '.' + arg);
    }
  }
  // R10 起 debt 必须清零：死参数只能靠真转发解决，白名单里不许再挂 kind=debt。
  assert.equal(debtEntries.length, 0, 'R10 起 debt 必须清零（不许挂账）：' + debtEntries.join(', '));
  // 白名单里的机制条目分类正确：emulate 的 device 由 helper 消费。
  const emulate = UNCONSUMED_ARG_ALLOWLIST.browser_assist_emulate;
  assert.equal(emulate.device.kind, 'mechanism');
});

test('白名单拒绝整工具豁免与缺理由条目', () => {
  const star = validateUnconsumedAllowlist({ browser_snapshot: { '*': { kind: 'debt', reason: '整工具豁免' } } });
  assert.ok(star.length > 0, '整工具豁免必须被拒');
  const stringEntry = validateUnconsumedAllowlist({ browser_snapshot: { max_tokens: '已知死参数' } });
  assert.ok(stringEntry.length > 0, '裸字符串条目必须被拒');
  const missingReason = validateUnconsumedAllowlist({ browser_snapshot: { max_tokens: { kind: 'debt' } } });
  assert.ok(missingReason.length > 0, '缺 reason 必须被拒');
  const badKind = validateUnconsumedAllowlist({ browser_snapshot: { max_tokens: { kind: 'whatever', reason: '随便写的理由不够' } } });
  assert.ok(badKind.length > 0, '未知 kind 必须被拒');

  assert.throws(
    () => auditToolContracts({
      tools: TOOLS,
      toolMethods: TOOL_METHODS,
      unconsumedAllowlist: { browser_snapshot: { max_tokens: { kind: 'debt' } } },
    }),
    /反向审计白名单不合法/,
  );
});

test('白名单不能整工具豁免：同一工具里新增未登记入参照样被拦', () => {
  const tools = cloneTools();
  const snapshot = tools.find((tool) => tool.name === 'browser_snapshot');
  // browser_snapshot 的 max_tokens/max_depth 已在白名单里（已知债）；新增一个未登记的入参必须被拦。
  snapshot.inputSchema.properties.extra_probe = { type: 'string', description: '测试用：声明了但 run 不读' };
  const contracts = {
    ...TOOL_CONTRACTS,
    browser_snapshot: { ...(TOOL_CONTRACTS.browser_snapshot || {}), local: { extra_probe: 'extra' } },
  };
  const report = auditToolContracts({ tools, toolMethods: TOOL_METHODS, contracts });
  assert.equal(report.ok, false);
  const reverse = reverseErrors(report).filter((error) => error.tool === 'browser_snapshot');
  assert.equal(reverse.length, 1, reverse.map((error) => error.message).join('\n'));
  assert.ok(reverse[0].message.includes('args.extra_probe'));
  // 同工具的既有白名单条目（max_tokens/max_depth）不该被重复报。
  assert.equal(reverse.some((error) => error.message.includes('args.max_tokens')), false);
});

test('陈旧白名单条目不阻断：只进 reverse.stale 提示，便于清理', () => {
  const allowlist = {
    ...UNCONSUMED_ARG_ALLOWLIST,
    browser_snapshot: {
      ...UNCONSUMED_ARG_ALLOWLIST.browser_snapshot,
      ghost_param: { kind: 'debt', reason: '测试用陈旧条目：schema 里已经没有这个入参，应该只提示不阻断' },
    },
  };
  const report = auditToolContracts({ tools: TOOLS, toolMethods: TOOL_METHODS, unconsumedAllowlist: allowlist });
  assert.equal(report.ok, true, report.errors.map((error) => error.message).join('\n'));
  assert.ok(report.reverse.stale.some((entry) => entry.tool === 'browser_snapshot' && entry.arg === 'ghost_param'));
});

test('通用键（session/timeout）不参与反向检查，但每条都必须写理由', () => {
  for (const entry of GENERIC_MCP_ARGS) {
    assert.equal(typeof entry.reason, 'string');
    assert.ok(entry.reason.trim().length >= 8, entry.arg + ' 缺少通用键理由');
  }
  const names = GENERIC_MCP_ARGS.map((entry) => entry.arg);
  assert.ok(names.includes('timeout_ms'));
  assert.ok(names.includes('session'));
  const tool = {
    name: 'browser_fake_generic',
    inputSchema: {
      type: 'object',
      additionalProperties: false,
      properties: { session: { type: 'string' }, timeout_ms: { type: 'number' } },
    },
    run: async () => ({ ok: true }),
  };
  const consumption = auditToolArgConsumption(tool, { methods: [] });
  assert.deepEqual(consumption.unconsumed, []);
});
