// web6-tasks.mjs — 默认观察体积对测（phase=token）：同一夹具页，默认输出 vs 完整输出。
function openArgs(tool, url, mode) {
  if (tool.name === 'bsk') {
    const args = ['open', url];
    if (mode === 'full') args.push('--full');
    args.push('--json');
    return args;
  }
  const args = ['open', url, '--observe', '--json'];
  if (mode === 'full') args.push('--full');
  if (mode === 'compact') args.push('--compact');
  return args;
}

function measureTask(id, title, mode) {
  return {
    id,
    phase: 'token',
    title,
    async run(tool, ctx) {
      const result = await tool.cli(openArgs(tool, ctx.url, mode));
      const text = String(result.stdout || '');
      let parsed = null;
      try { parsed = JSON.parse(text); } catch { parsed = null; }
      const resultText = parsed && parsed.result ? JSON.stringify(parsed.result).length : 0;
      const obs = parsed && parsed.result && parsed.result.observation ? parsed.result.observation : null;
      const obsText = obs && typeof obs.text === 'string' ? obs.text : (typeof obs === 'string' ? obs : '');
      const obsBytes = obsText.length;
      const total = text.length;
      let keyInfo = '';
      if (obs && typeof obs === 'object' && !Array.isArray(obs)) {
        keyInfo = Object.entries(obs)
          .map(([key, value]) => [key, JSON.stringify(value).length])
          .sort((a, b) => b[1] - a[1])
          .slice(0, 6)
          .map(([key, size]) => `${key}=${size}`)
          .join(' ');
      }
      return {
        ok: result.code === 0,
        steps: 1,
        ms: result.ms,
        detail: `stdout=${total} chars (~${Math.ceil(total / 4)} tok) obs=${obsBytes} chars (~${Math.ceil(obsBytes / 4)} tok) result=${resultText} chars keys{${keyInfo}}`,
        raw: text.slice(0, 300),
      };
    },
  };
}

export const web6Tasks = [
  measureTask('TKN1', '体积：默认观察输出', 'default'),
  measureTask('TKN2', '体积：完整观察输出', 'full'),
  measureTask('TKN3', '体积：紧凑观察输出', 'compact'),
];
