// tests/unit/mcp-write-guard.test.mjs —— MCP 落盘工具的覆盖保护（reports/gap/mcp.json M7-P0）。
//
// browser_screenshot / browser_pdf / browser_longshot_recover 过去先 RPC 再无条件
// writeFileSync，目标已存在时会静默覆盖；调用方也无法表达“不覆盖”。
// 现在三个工具都有 overwrite 入参，且必须在触达 RPC 之前预检目标文件。
// 本测试用临时目录 + 假 rpc，不依赖真实 daemon/浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { createCoreBTools } from '../../mcp/tools-core-b.mjs';

function makeTools() {
  const calls = [];
  const ensureSessionCalls = [];
  const rpc = async (method, params) => {
    calls.push({ method, params });
    if (method === 'screenshot') {
      return { dataUrl: 'data:image/png;base64,' + Buffer.from('new-shot').toString('base64'), width: 10, height: 20 };
    }
    if (method === 'pdf') {
      return { base64: Buffer.from('new-pdf').toString('base64') };
    }
    if (method === 'longshot.recover') {
      return { dataUrl: 'data:image/png;base64,' + Buffer.from('new-longshot').toString('base64'), width: 30, height: 40, tiles: 2, complete: true };
    }
    throw new Error('unexpected rpc: ' + method);
  };
  const tools = createCoreBTools({
    rpc,
    ensureSession: async () => {
      ensureSessionCalls.push(true);
      return 's-test';
    },
    withSession: (sessionId, params) => ({ session: sessionId, ...params }),
    parseDurationMs: (value) => Number(value),
    runCliJson: async () => ({}),
    HOME: 'D:/tmp',
  });
  return { byName: new Map(tools.map((tool) => [tool.name, tool])), calls, ensureSessionCalls };
}

function tempDir(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'bb-mcp-out-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

const CASES = [
  {
    tool: 'browser_screenshot',
    method: 'screenshot',
    args: (out) => ({ out }),
    existing: 'old-shot.png',
    expected: 'new-shot',
  },
  {
    tool: 'browser_pdf',
    method: 'pdf',
    args: (out) => ({ out }),
    existing: 'old.pdf',
    expected: 'new-pdf',
  },
  {
    tool: 'browser_longshot_recover',
    method: 'longshot.recover',
    args: (out) => ({ longshot_id: 'ls-1', out }),
    existing: 'old-long.png',
    expected: 'new-longshot',
  },
];

test('三个落盘工具的 inputSchema 都声明 overwrite:boolean', () => {
  const { byName } = makeTools();
  for (const item of CASES) {
    const schema = byName.get(item.tool).inputSchema;
    assert.equal(schema.properties.overwrite && schema.properties.overwrite.type, 'boolean', item.tool + ' 缺少 overwrite');
  }
});

for (const item of CASES) {
  test(item.tool + '：目标已存在且未给 overwrite 时抛 E_EXISTS，且不触达 rpc', async (t) => {
    const dir = tempDir(t);
    const out = path.join(dir, item.existing);
    fs.writeFileSync(out, 'old-content');

    const { byName, calls, ensureSessionCalls } = makeTools();
    await assert.rejects(byName.get(item.tool).run(item.args(out)), (error) => {
      assert.equal(error.code, 'E_EXISTS', item.tool + ' 错误码');
      assert.match(String(error.hint), /overwrite/, item.tool + ' hint 应提示 overwrite:true');
      return true;
    });
    assert.equal(calls.length, 0, item.tool + ' 不应调用 rpc');
    assert.equal(ensureSessionCalls.length, 0, item.tool + ' 不应先建会话');
    assert.equal(fs.readFileSync(out, 'utf8'), 'old-content', item.tool + ' 不应改动已存在文件');
  });

  test(item.tool + '：overwrite:true 时照常调用 rpc 并写入', async (t) => {
    const dir = tempDir(t);
    const out = path.join(dir, item.existing);
    fs.writeFileSync(out, 'old-content');

    const { byName, calls } = makeTools();
    const result = await byName.get(item.tool).run({ ...item.args(out), overwrite: true });
    assert.equal(calls.length, 1, item.tool + ' 应调用一次 rpc');
    assert.equal(calls[0].method, item.method);
    assert.equal(result.ok, true);
    assert.equal(result.path, out);
    assert.equal(fs.readFileSync(out, 'utf8'), item.expected, item.tool + ' 应写入新内容');
  });
}
