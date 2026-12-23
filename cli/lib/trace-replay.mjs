// cli/lib/trace-replay.mjs —— Trace v3 → plan steps 的纯函数转换（replay 命令用）。
//
// 只做“读入 trace.json → plan 可执行 steps”的确定性映射，便于单测与 dry-run：
// - 输入：record export 的 Trace v3（{version:3, steps:[{op, target, value, key,...}]}）或
//   record-step 形状（{kind, method, params, target,...}）或 steps 数组；
// - 输出：{ steps: [{ method, params }], skipped: [{reason, index, kind}] }；
// - 规则：method 形状只回放 action/observe/wait；Trace v3 形状映射 click/hover/fill/press/select；
//   human-gate/branch/switch_tab/敏感字段/缺目标等跳过并给出原因；
// - target.ref/selector 在 params 缺 ref/selector 时回填（记录时的 @eN 可能过期，回放前需人工确认，
//   dry-run 会提示）。
function traceTargetParams(step, method) {
  const target = step.target && typeof step.target === 'object' ? step.target : null;
  if (target) {
    if (typeof target.ref === 'string' && target.ref) return { ref: target.ref };
    if (typeof target.selector === 'string' && target.selector) return { selector: target.selector };
    if (method === 'click' && typeof target.name === 'string' && target.name) return { text: target.name };
  }
  return null;
}

/** Trace v3（{op,...}）单步 → {method, params} 或 {skip: reason}。 */
function traceStepToReplay(step) {
  const op = String(step.op || '');
  const method = { click: 'click', hover: 'hover', fill: 'fill', press: 'press', select: 'select' }[op] || '';
  if (!method) return { skip: op === 'switch_tab' ? '切换标签页步骤无法按 trace 回放（缺少 tab 标识）' : '不支持的 Trace 步骤：' + (op || '(空)') };
  const target = traceTargetParams(step, method);
  if (!target) return { skip: '缺少可回放目标（ref/selector）' };
  const params = { ...target };
  if (method === 'fill') {
    if (step.redacted === true) return { skip: '敏感字段已脱敏，回放前需要人工补值' };
    params.value = String(step.value === undefined || step.value === null ? '' : step.value);
  } else if (method === 'press') {
    const key = String(step.key === undefined || step.key === null ? '' : step.key);
    if (!key) return { skip: 'press 步骤缺少 key' };
    params.key = key;
    if (Array.isArray(step.modifiers) && step.modifiers.length) {
      const modifiers = step.modifiers.filter((item) => ['ctrl', 'alt', 'shift', 'meta'].includes(String(item)));
      if (modifiers.length) params.modifiers = modifiers;
    }
  } else if (method === 'select') {
    const value = Array.isArray(step.selection) && step.selection[0] && step.selection[0].value !== undefined
      ? step.selection[0].value
      : step.value;
    if (value === undefined || value === null) return { skip: 'select 步骤缺少 value' };
    params.value = String(value);
  }
  return { method, params };
}

export function normalizeTraceSteps(input) {
  const source = Array.isArray(input) ? input : (input && Array.isArray(input.steps) ? input.steps : null);
  if (!source) {
    throw new Error('trace 缺少 steps 数组（期望 {version:3, steps:[...]}）');
  }
  const replayableKinds = new Set(['action', 'observe', 'wait']);
  const steps = [];
  const skipped = [];
  source.forEach((step, index) => {
    if (!step || typeof step !== 'object') {
      skipped.push({ index, reason: 'step 不是对象' });
      return;
    }
    // Trace v3：{op, target, value/key, ...}（bridge record export 的 trace.json 形状）。
    if (typeof step.op === 'string' && step.op) {
      const mapped = traceStepToReplay(step);
      if (mapped.skip) skipped.push({ index, reason: mapped.skip, kind: step.op });
      else steps.push(mapped);
      return;
    }
    const method = typeof step.method === 'string' ? step.method : '';
    if (!method) {
      skipped.push({ index, reason: '缺少 method', kind: step.kind || null });
      return;
    }
    const kind = typeof step.kind === 'string' ? step.kind : 'action';
    if (!replayableKinds.has(kind)) {
      skipped.push({ index, reason: '非可回放步骤（' + kind + '）', kind });
      return;
    }
    const params = { ...(step.params && typeof step.params === 'object' ? step.params : {}) };
    const target = step.target && typeof step.target === 'object' ? step.target : null;
    if (target) {
      if (params.ref === undefined && typeof target.ref === 'string' && target.ref) params.ref = target.ref;
      if (params.selector === undefined && typeof target.selector === 'string' && target.selector) params.selector = target.selector;
      if (params.url === undefined && typeof target.url === 'string' && target.url) params.url = target.url;
    }
    steps.push({ method, params });
  });
  return { steps, skipped };
}

/** 回放前的 dry-run 摘要（不触达浏览器）。 */
export function summarizeReplayPlan(normalized, options = {}) {
  const { steps, skipped } = normalized || { steps: [], skipped: [] };
  const refs = steps
    .map((step, index) => (step.params && step.params.ref ? { index, ref: step.params.ref, method: step.method } : null))
    .filter(Boolean);
  return {
    source: options.source || null,
    totalSteps: steps.length,
    skipped: skipped.length,
    skippedReasons: skipped.slice(0, 20),
    methods: steps.map((step) => step.method),
    staleRefWarning: refs.length
      ? refs.slice(0, 10).map((item) => item.method + ' 使用记录时的 @ref ' + item.ref + '；回放前请确认目标仍在原位置')
      : [],
  };
}
