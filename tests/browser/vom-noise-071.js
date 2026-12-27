// VOM noise rules added for 0.7.x parity: empty alert/status pruning, search-container
// noise suppression, container names never derived from child text.
let passed = 0;
function fail(message) { throw new Error(message); }
function expect(value, message) {
  if (!value) fail(message);
  passed += 1;
}
function pageLib() {
  const lib = globalThis.__BB_PAGE__;
  if (!lib || typeof lib.handle !== 'function') fail('page-lib 未加载');
  return lib;
}
async function call(name, args) {
  const reply = await pageLib().handle(name, args || {});
  if (!reply || reply.ok !== true) throw new Error(name + ' 失败: ' + JSON.stringify((reply && reply.error) || reply));
  return reply.result;
}

async function main() {
  const observed = await call('observe', { collectNodes: true, vom: true, force: true });
  const text = String(observed.observation || observed.text || '');
  const nodes = Array.isArray(observed.nodes) ? observed.nodes : [];
  const lines = text.split('\n');
  const dump = '\nTEXT:\n' + text + '\nNODES:\n' + nodes.map((n) => JSON.stringify({ id: n.id, role: n.role, name: n.name })).join('\n');

  // 1) Empty alert/status placeholders are pruned; a real alert remains.
  const alertLines = lines.filter((line) => /^\s*- alert\b/.test(line));
  expect(alertLines.length === 1 && text.includes('Warning: disk full'), '空告警未裁剪或真实告警缺失' + dump);
  expect(!lines.some((line) => /^\s*- status\b/.test(line)), '空 status 未裁剪' + dump);
  expect(!nodes.some((n) => n && (n.id === 'empty-alert' || n.id === 'empty-status')), '空告警仍产生节点' + dump);
  expect(nodes.some((n) => n && n.id === 'real-alert'), '真实 alert 节点缺失' + dump);

  // 2) search container names never derive from child text; aria-label survives.
  expect(!text.includes('SEARCH CHILD TEXT"') && !text.includes('search "SEARCH'), 'search 容器从子文本派生名称' + dump);
  expect(/^\s*- search(?:\s|$)/m.test(text), 'search 容器行缺失' + dump);
  expect(text.includes('Site search'), '带 aria-label 的 search 名称丢失' + dump);
  expect(!text.includes('search "Inner search text"'), 'search 名称仍拼入子文本' + dump);

  // 3) navigation container names never derive from child text.
  expect(!text.includes('navigation "NAV CHILD TEXT"'), 'navigation 从子文本派生名称' + dump);
  expect(!text.includes('NAV CHILD TEXT"'), '容器名包含子文本' + dump);

  // 4) icon-only button keeps a stable ref and a non-empty accessible name.
  const icon = nodes.find((n) => n && n.id === 'icon-btn');
  expect(Boolean(icon && icon.ref), '图标按钮缺少 ref' + dump);
  expect(icon && icon.role === 'button', '图标按钮 role 不是 button' + dump);
  expect(Boolean(icon && String(icon.name || '').trim()), '图标按钮名称为空' + dump);

  return passed;
}

main().then((count) => {
  document.title = 'VOM_NOISE_OK:' + count;
}).catch((error) => {
  const message = String((error && error.message) || error).replace(/\s+/g, ' ').slice(0, 1600);
  document.title = 'VOM_NOISE_FAIL:' + message;
});
