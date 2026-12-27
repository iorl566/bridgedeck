// web5-tasks.mjs — 控制面差异任务（8 项）：队列公平性、租约仲裁、批处理配额/状态、传输诊断、daemon 自检。
// 这些能力在对照工具 0.7.1 的 daemon 子命令中不存在（daemon 仅有 start/stop/restart/pair/devices/revoke/rotate/trust-local）。

function parseJson(text) {
  const value = String(text || '');
  const start = value.indexOf('{');
  const end = value.lastIndexOf('}');
  if (start < 0 || end <= start) return null;
  try { return JSON.parse(value.slice(start, end + 1)); } catch { return null; }
}

function controlTask(id, title, args, accept) {
  return {
    id,
    phase: 'web5',
    title,
    async run(tool) {
      const result = await tool.cli(args);
      const json = parseJson(result.stdout);
      const ok = result.code === 0 && Boolean(json && json.ok === true && accept(json.result || {}));
      return {
        ok,
        steps: 1,
        ms: result.ms,
        detail: ok ? '控制面 JSON 正常' : `退出码 ${result.code}；输出 ${String(result.stdout || result.stderr || '').slice(0, 180)}`,
        raw: String(result.stdout || result.stderr || '').slice(0, 1200),
      };
    },
  };
}

export const web5Tasks = [
  controlTask('RC1', '控制面：daemon 队列诊断/公平性快照', ['daemon', 'queue', '--json'], (r) => r && typeof r === 'object'),
  controlTask('RC2', '控制面：租约裁决计划', ['daemon', 'lease', 'report', '--json'], (r) => r && r.kind === 'bridge/lease-arbitration'),
  controlTask('RC3', '控制面：租约冲突查询', ['daemon', 'lease', 'conflicts', '--json'], (r) => r && r.kind === 'bridge/lease-arbitration'),
  controlTask('RC4', '控制面：租约 dry-run 仲裁', ['daemon', 'lease', 'arbitrate', '--dry-run', '--json'], (r) => r && r.mode === 'plan'),
  controlTask('RC5', '控制面：批处理配额诊断', ['daemon', 'batch', 'quota', '--json'], (r) => r && Array.isArray(r.batches) && typeof r.available === 'number'),
  controlTask('RC6', '控制面：批处理 schema 目录', ['daemon', 'batch', 'schema', '--json'], (r) => r && Array.isArray(r.schemas) && r.schemas.length > 0),
  controlTask('RC7', '控制面：批处理状态/计数器', ['daemon', 'batch', 'status', '--json'], (r) => r && r.counters && typeof r.counters === 'object'),
  controlTask('RC8', '控制面：传输配额/staging 诊断', ['daemon', 'transfer', '--json'], (r) => r && typeof r === 'object'),
];
