import test from 'node:test';
import assert from 'node:assert/strict';
import { createDialogCommand } from '../../cli/commands/dialog.mjs';

function makeCtx(captured) {
  class ArgError extends Error {}
  return {
    withControl: (_flags, params) => params,
    dialogPolicy: () => ({}),
    callRpc: async (method, params) => {
      captured.push({ method, params });
      return { ok: true, result: { ok: true } };
    },
    timeoutOf: () => 1000,
    outputFailure: (body) => body,
    outputJsonBody: () => 0,
    renderPageBody: (_body, render) => { render(); return 0; },
    isJson: () => true,
    print: () => {},
    renderTable: () => '',
    truncateText: (value) => String(value),
    requirePos: (pos, index, label) => {
      const value = pos[index];
      if (value === undefined) throw new ArgError('缺少参数 ' + label);
      return value;
    },
    ArgError,
  };
}

test('dialog handle --accept --prompt-text 透传 promptText', async () => {
  const captured = [];
  const command = createDialogCommand(makeCtx(captured));
  const code = await command({ accept: true, 'prompt-text': '端到端输入' }, ['dialog', 'handle', '7']);
  assert.equal(code, 0);
  assert.equal(captured[0].method, 'dialog.handle');
  assert.equal(captured[0].params.id, '7');
  assert.equal(captured[0].params.accept, true);
  assert.equal(captured[0].params.promptText, '端到端输入');
});

test('dialog handle --dismiss 不带 promptText', async () => {
  const captured = [];
  const command = createDialogCommand(makeCtx(captured));
  const code = await command({ dismiss: true }, ['dialog', 'handle', '9']);
  assert.equal(code, 0);
  assert.equal(captured[0].params.accept, false);
  assert.equal(captured[0].params.promptText, undefined);
});
