// 真实 Chromium DOM 夹具：VOM token 折叠（C5 的可落地子集）——
// 1) 单值原生 <select> 的 <option> 已汇总进 [options: ...]，不再逐项输出 option 行；
// 2) 只包一个交互控件的被动 listitem 包装折叠，保留控件 ref/名字；
// 3) 空被动结构容器（空 nav/form）不输出；带 aria-label 的空 region 仍保留。
// 成功 title = VOM_FOLD_OK:<断言数>；失败 = VOM_FOLD_FAIL:<信息>。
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
  if (!reply || reply.ok !== true) throw new Error(name + ' 失败：' + JSON.stringify((reply && reply.error) || reply));
  return reply.result;
}

async function main() {
  const observed = await call('observe', { collectNodes: true, vom: true, force: true });
  const text = String(observed.observation || observed.text || '');
  const nodes = Array.isArray(observed.nodes) ? observed.nodes : [];
  const lines = text.split('\n');

  // ---------- 1) <option> 折叠：单值 select 不再输出 option 行，信息在 [options: ...]；多选 listbox 仍逐项可点 ----------
  const optionLines = lines.filter((line) => /^\s*- option\b/.test(line));
  expect(optionLines.length === 2 && optionLines.every((line) => /"M[12]"/.test(line)), '选项行应只来自多选 listbox：' + JSON.stringify(optionLines));
  expect(text.includes('[options: ny="New York" | la="Los Angeles"*]'), '单值 select 选项标记缺失：' + text);
  expect(text.includes('[options: cn="China"*]'), '带 aria-label 的 select 选项标记缺失：' + text);
  const optionNodes = nodes.filter((node) => node && node.role === 'option');
  expect(optionNodes.length === 2 && optionNodes.every((node) => /M[12]/.test(String(node.name))), 'VOM 节点里的 option 应只来自多选 listbox：' + JSON.stringify(optionNodes.map((n) => n.name)));
  const city = nodes.find((node) => node && node.id === 'city');
  expect(Boolean(city && city.ref), 'select 自身没有 ref');
  expect(city && city.role === 'combobox', 'select 节点角色不是 combobox：' + JSON.stringify(city && city.role));

  // ---------- 2) 单控件 listitem 折叠：Alpha/Beta 包装消失，控件保留；带 aria-selected 的包装保留 ----------
  expect(!text.includes('- listitem: Alpha'), '单控件 listitem（Alpha）未折叠：' + text);
  expect(!text.includes('- listitem: Beta'), '单控件 listitem（Beta）未折叠：' + text);
  expect(/^\s*- button "Alpha" \[@e1\]/m.test(text), '折叠后 Alpha 按钮行缺失或缩进错误：' + text);
  expect(/^\s*- link "Beta" \[@e2\]/m.test(text), '折叠后 Beta 链接行缺失或缩进错误：' + text);
  expect(text.includes('- listitem: Selected Option'), '带 aria-selected 的 listitem 应保留：' + text);
  expect(text.includes('- listitem: Gamma 纯文本项'), '纯文本 listitem 应保留：' + text);
  const lb1 = nodes.find((node) => node && node.id === 'lb1');
  const la1 = nodes.find((node) => node && node.id === 'la1');
  expect(Boolean(lb1 && lb1.ref) && Boolean(la1 && la1.ref), '折叠后按钮/链接 ref 丢失');
  // Alpha/Beta 的 li 包装不应产生节点；Selected Option/Gamma 的 li 仍应存在。
  const liNodes = nodes.filter((node) => node && node.tag === 'li' && node.role === 'listitem');
  expect(liNodes.length === 2, 'listitem 节点数应为 2（Selected Option + Gamma），实际 ' + liNodes.length);

  // ---------- 3) 空被动容器剪枝：空 nav/form 不输出；非空 main 保留 ----------
  expect(!text.includes('- navigation'), '空 nav 仍输出：' + text);
  expect(!text.includes('- form'), '空 form 仍输出：' + text);
  expect(text.includes('- main'), 'main 容器应保留：' + text);
  expect(!nodes.some((node) => node && (node.id === 'empty-nav' || node.id === 'empty-form')), '空容器仍产生节点');
  expect(text.includes('- heading "VOM 折叠夹具"'), '标题行缺失：' + text);

  return passed;
}

main().then((count) => {
  document.title = 'VOM_FOLD_OK:' + count;
}).catch((error) => {
  const message = String((error && error.message) || error).replace(/\s+/g, ' ').slice(0, 800);
  document.title = 'VOM_FOLD_FAIL:' + message;
});
