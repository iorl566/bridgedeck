// tools/compare/web4-tasks.mjs —— 夹具页（tests/fixtures/test.html）上的第三轮确定性任务（Z 组）。
//
// 目的：把 D8 的真实任务面从 27 扩到 40（新增 13 项）。全部任务只依赖本地夹具页，不访问外网，
// 每个任务都回答确定答案（布尔断言/文本），并对 BSK 与 BridgeDeck 两种 CLI 方言分别取值。
import fs from 'node:fs';
import path from 'node:path';

function parseJson(text) {
  const value = String(text || '');
  const start = value.indexOf('{');
  const end = value.lastIndexOf('}');
  if (start < 0 || end <= start) return null;
  try {
    return JSON.parse(value.slice(start, end + 1));
  } catch {
    return null;
  }
}

function webSession(stdout) {
  const json = parseJson(stdout);
  if (!json) return null;
  return (json.result && json.result.sessionId) || json.session_id || json.sessionId || null;
}

function withSession(args, sessionId) {
  if (!sessionId) return args;
  return [...args, '--session', String(sessionId)];
}

function brief(...texts) {
  return texts.map((text) => String(text || '').slice(0, 160)).join(' | ');
}

/** 三种 CLI 方言下取 evaluate 结果：统一做一次深度搜索找 `value` 字段，再退回布尔正则。 */
function evalValue(tool, stdout) {
  const body = parseJson(stdout);
  const stack = [body];
  while (stack.length) {
    const current = stack.pop();
    if (!current || typeof current !== 'object') continue;
    if (Object.prototype.hasOwnProperty.call(current, 'value')) return current.value;
    for (const child of Object.values(current)) {
      if (child && typeof child === 'object') stack.push(child);
    }
  }
  const text = String(stdout || '');
  if (/\btrue\b/i.test(text)) return true;
  if (/\bfalse\b/i.test(text)) return false;
  return undefined;
}

async function openFixture(tool, ctx) {
  const open = await tool.cli(['open', ctx.url, '--json']);
  const sid = webSession(open.stdout);
  return { open, sid, ok: open.code === 0 && Boolean(sid) };
}

async function probeBool(tool, ctx, sid, code) {
  const result = await tool.cli(withSession(['evaluate', code, '--json'], sid));
  return { result, value: evalValue(tool, result.stdout) };
}

function task(id, title, body) {
  return {
    id,
    phase: 'web4',
    title,
    async run(tool, ctx) {
      const opened = await openFixture(tool, ctx);
      if (!opened.ok) {
        return { ok: false, steps: 1, ms: opened.open.ms, detail: brief('open 失败', opened.open.stdout), raw: opened.open.stdout.slice(0, 800) };
      }
      try {
        return await body(tool, ctx, opened);
      } catch (error) {
        return { ok: false, steps: 2, ms: opened.open.ms, detail: '异常：' + error.message, raw: '' };
      }
    },
  };
}

export const web4Tasks = [
  task('Z1', '夹具页：<title> 含“夹具”', async (tool, ctx, { open, sid }) => {
    const probe = await probeBool(tool, ctx, sid, "document.title.includes('夹具')");
    return { ok: probe.value === true, steps: 2, ms: open.ms + probe.result.ms, detail: `title 断言=${probe.value}`, raw: probe.result.stdout.slice(0, 800) };
  }),
  task('Z2', '夹具页：读取 #out 初始文案', async (tool, ctx, { open, sid }) => {
    const read = await tool.cli(withSession(['read', '--selector', '#out', '--json'], sid));
    const pass = read.code === 0 && read.stdout.includes('未提交');
    return { ok: pass, steps: 2, ms: open.ms + read.ms, detail: pass ? '#out=未提交' : brief('读取不符', read.stdout), raw: read.stdout.slice(0, 800) };
  }),
  task('Z3', '夹具页：fill #kw 后回读 value', async (tool, ctx, { open, sid }) => {
    const fill = await tool.cli(withSession(['fill', '#kw', '--value', 'hello-z3', '--json'], sid));
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#kw').value === 'hello-z3'");
    return { ok: fill.code === 0 && probe.value === true, steps: 3, ms: open.ms + fill.ms + probe.result.ms, detail: `value 断言=${probe.value}`, raw: (fill.stdout + probe.result.stdout).slice(0, 800) };
  }),
  task('Z4', '夹具页：select #kind 后回读 value', async (tool, ctx, { open, sid }) => {
    const select = await tool.cli(withSession(['select', '#kind', '--value', 'b', '--json'], sid));
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#kind').value === 'b'");
    return { ok: select.code === 0 && probe.value === true, steps: 3, ms: open.ms + select.ms + probe.result.ms, detail: `kind 断言=${probe.value}`, raw: (select.stdout + probe.result.stdout).slice(0, 800) };
  }),
  task('Z5', '夹具页：勾选 #agree', async (tool, ctx, { open, sid }) => {
    const click = await tool.cli(withSession(['click', '#agree', '--json'], sid));
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#agree').checked === true");
    return { ok: click.code === 0 && probe.value === true, steps: 3, ms: open.ms + click.ms + probe.result.ms, detail: `checked 断言=${probe.value}`, raw: (click.stdout + probe.result.stdout).slice(0, 800) };
  }),
  task('Z6', '夹具页：get-html 含“人员表”', async (tool, ctx, { open, sid }) => {
    const html = await tool.cli(withSession(['get-html', '--json'], sid));
    const pass = html.code === 0 && html.stdout.includes('人员表');
    return { ok: pass, steps: 2, ms: open.ms + html.ms, detail: pass ? 'html 含人员表' : brief('html 不符', html.stdout), raw: html.stdout.slice(0, 800) };
  }),
  task('Z7', '夹具页：人员表行数 ≥3', async (tool, ctx, { open, sid }) => {
    const probe = await probeBool(tool, ctx, sid, "document.querySelectorAll('#people tbody tr').length >= 3");
    return { ok: probe.value === true, steps: 2, ms: open.ms + probe.result.ms, detail: `行数断言=${probe.value}`, raw: probe.result.stdout.slice(0, 800) };
  }),
  task('Z8', '夹具页：点击 #more-link 更新结果文案', async (tool, ctx, { open, sid }) => {
    const click = await tool.cli(withSession(['click', '#more-link', '--json'], sid));
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#out').textContent === 'link-clicked'");
    return { ok: click.code === 0 && probe.value === true, steps: 3, ms: open.ms + click.ms + probe.result.ms, detail: `link 断言=${probe.value}`, raw: (click.stdout + probe.result.stdout).slice(0, 800) };
  }),
  task('Z9', '夹具页：表头单元格 ≥2', async (tool, ctx, { open, sid }) => {
    const probe = await probeBool(tool, ctx, sid, "document.querySelectorAll('#people th').length >= 2");
    return { ok: probe.value === true, steps: 2, ms: open.ms + probe.result.ms, detail: `表头断言=${probe.value}`, raw: probe.result.stdout.slice(0, 800) };
  }),
  task('Z10', '夹具页：fill 两个输入框', async (tool, ctx, { open, sid }) => {
    const first = await tool.cli(withSession(['fill', '#kw', '--value', 'z10-a', '--json'], sid));
    const second = await tool.cli(withSession(['fill', '#pw', '--value', 'z10-b', '--json'], sid));
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#kw').value === 'z10-a' && document.querySelector('#pw').value === 'z10-b'");
    return { ok: first.code === 0 && second.code === 0 && probe.value === true, steps: 4, ms: open.ms + first.ms + second.ms + probe.result.ms, detail: `双框断言=${probe.value}`, raw: probe.result.stdout.slice(0, 800) };
  }),
  task('Z11', '夹具页：视口截图落盘', async (tool, ctx, { open, sid }) => {
    const out = path.join(ctx.runDir, 'shots', `z11-${tool.name}.png`);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    fs.rmSync(out, { force: true });
    let shot = await tool.cli(withSession(['screenshot', '--out', out, '--json'], sid));
    if (shot.code !== 0 && !fs.existsSync(out)) {
      // 个别后端先写临时目录再回 dataUrl：给出明确失败而不是静默空文件。
      shot = await tool.cli(withSession(['screenshot', '--out', out, '--json'], sid));
    }
    const pass = shot.code === 0 && fs.existsSync(out) && fs.statSync(out).size > 1000;
    return { ok: pass, steps: 2, ms: open.ms + shot.ms, detail: pass ? '截图落盘' : brief('截图失败', shot.stdout), raw: shot.stdout.slice(0, 800) };
  }),
  task('Z12', '夹具页：滑块默认值与列表项数', async (tool, ctx, { open, sid }) => {
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#slider').value === '0' && document.querySelectorAll('#items li').length >= 2");
    return { ok: probe.value === true, steps: 2, ms: open.ms + probe.result.ms, detail: `默认值断言=${probe.value}`, raw: probe.result.stdout.slice(0, 800) };
  }),
  task('Z13', '夹具页：点击提交按钮后结果文案变化', async (tool, ctx, { open, sid }) => {
    const click = await tool.cli(withSession(['click', '#submit-btn', '--json'], sid));
    const probe = await probeBool(tool, ctx, sid, "document.querySelector('#out').textContent.startsWith('clicked:')");
    return { ok: click.code === 0 && probe.value === true, steps: 3, ms: open.ms + click.ms + probe.result.ms, detail: `提交断言=${probe.value}`, raw: (click.stdout + probe.result.stdout).slice(0, 800) };
  }),
];
