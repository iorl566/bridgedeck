// F23（BSK 0.7.1 #23）真实 Chromium DOM 夹具：池化虚拟列表滚动回收。
//
// 场景：5 个固定行槽位按 scrollTop 重新绑定到不同记录（复用同一批 DOM 节点）。
// 1) observe 记下 ref 与行锚点；滚动/回收后同一 ref 指向的槽位已是另一条记录：
//    page-lib 的 click/fill/select 必须在改页面之前拒绝（E_TARGET_MISMATCH / virtual_row_recycled）；
//    row-anchor 只读探针读到新行身份，compareRowAnchor 拒绝且证据不泄漏行正文。
// 2) 同一条记录仅被滚动/平移（transform + containerScrollTop 变化）时行身份字段不变：
//    这解释了扩展侧滚动后复核为什么只比行身份、忽略布局漂移。
// 3) 重新 observe 刷新 ref 后，动作恢复正常。
import { compareRowAnchor, normalizeRowAnchor } from '/extension/src/lib/virtual-row-guard.js';

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
let passed = 0;
function fail(message) { throw new Error(message); }
function expect(value, message) {
  if (!value) fail(message);
  passed += 1;
}

const records = Array.from({ length: 40 }, (_, index) => ({
  index,
  key: 'order-' + String(index).padStart(4, '0'),
  text: 'ORD-' + String(index).padStart(4, '0') + ' 客户' + index + ' 待处理',
}));
const vlist = document.getElementById('vlist');
const rows = Array.from(vlist.querySelectorAll('.vrow'));
const mover = document.getElementById('mover');
const movedRow = document.getElementById('moved-row');

function rebindTo(base) {
  rows.forEach((row, slot) => {
    const record = records[(base + slot) % records.length];
    row.setAttribute('aria-rowindex', String(record.index));
    row.setAttribute('data-index', String(record.index));
    row.setAttribute('data-row-key', record.key);
    row.querySelector('.txt').textContent = record.text;
    row.dataset.recordKey = record.key;
  });
}
// 行槽位的重新绑定由测试显式驱动（等价于虚拟列表在滚动后同步重渲染）：
// 不依赖 scroll 事件时序，避免 headless 下事件是否已派发造成结果漂移。

// 点击恢复验证用：记录槽位 0 的按钮点击次数。
const clicks = [];
for (const row of rows) {
  row.querySelector('button').addEventListener('click', () => clicks.push(row.dataset.recordKey));
}

rebindTo(0);
await sleep(80);

for (let index = 0; index < 200; index += 1) {
  if (globalThis.__BB_PAGE__ && typeof globalThis.__BB_PAGE__.handle === 'function') break;
  await sleep(20);
}
if (!globalThis.__BB_PAGE__ || typeof globalThis.__BB_PAGE__.handle !== 'function') fail('page-lib 未加载');

async function rawCall(name, args) {
  return globalThis.__BB_PAGE__.handle(name, args || {});
}
async function call(name, args) {
  const reply = await rawCall(name, args);
  if (!reply || reply.ok !== true) throw new Error(name + ' 失败：' + JSON.stringify((reply && reply.error) || reply));
  return reply.result;
}

async function observeNodes() {
  const observed = await call('observe', { collectNodes: true, vom: true, force: true });
  const nodes = Array.isArray(observed.nodes) ? observed.nodes : [];
  return (domId) => nodes.find((node) => node && node.id === domId);
}

async function main() {
  // ---------- 1) 初始 observe：记录 ref 与行锚点（槽位 0 = ORD-0000） ----------
  let nodeFor = await observeNodes();
  const input0 = nodeFor('vr-input-0');
  const select0 = nodeFor('vr-select-0');
  const btn0 = nodeFor('vr-btn-0');
  const movedInput = nodeFor('moved-input');
  expect(Boolean(input0 && input0.ref), 'observe 缺少 vr-input-0 ref');
  expect(Boolean(select0 && select0.ref), 'observe 缺少 vr-select-0 ref');
  expect(Boolean(btn0 && btn0.ref), 'observe 缺少 vr-btn-0 ref');
  expect(Boolean(movedInput && movedInput.ref), 'observe 缺少 moved-input ref');

  const inputBefore = normalizeRowAnchor((await call('row-anchor', { ref: input0.ref })).anchor);
  const movedBefore = normalizeRowAnchor((await call('row-anchor', { ref: movedInput.ref })).anchor);
  expect(inputBefore && inputBefore.ariaRowIndex === 0 && inputBefore.rowKey === 'order-0000', '初始槽位 0 行锚点不对：' + JSON.stringify(inputBefore));
  expect(movedBefore && movedBefore.ariaRowIndex === 30 && movedBefore.rowKey === 'order-0030', '移动行初始锚点不对：' + JSON.stringify(movedBefore));

  // ---------- 2) 池化列表滚动 → 槽位 0 被回收成 ORD-0004（ref 仍指向同一 DOM 节点） ----------
  vlist.scrollTop = 144;
  rebindTo(4);
  await sleep(80);
  expect(rows[0].getAttribute('data-row-key') === 'order-0004', '回收夹具未生效：' + rows[0].getAttribute('data-row-key'));

  // row-anchor 只读探针：读到新行身份 + recycled。
  const inputAfter = normalizeRowAnchor((await call('row-anchor', { ref: input0.ref })).anchor);
  expect(inputAfter && inputAfter.ariaRowIndex === 4 && inputAfter.rowKey === 'order-0004', '回收后 row-anchor 未读到新行：' + JSON.stringify(inputAfter));
  expect(inputAfter.recycled === true, '回收后 row-anchor 未标 recycled');
  const compared = compareRowAnchor(inputBefore, inputAfter);
  expect(compared.ok === false && compared.code === 'E_TARGET_MISMATCH', 'compareRowAnchor 未拒绝回收行');
  expect(compared.guard === 'virtual-row' && compared.evidence.guard === 'virtual-row', '拒绝证据缺少 virtual-row');
  expect(JSON.stringify(compared.evidence).includes('客户0') === false, '拒绝证据泄漏了行正文');

  // ---------- 3) 同一 ref 的 click/fill/select 必须在改动页面之前拒绝 ----------
  const clickReply = await rawCall('click', { ref: btn0.ref });
  expect(clickReply && clickReply.ok === false, '回收行 click 不应成功');
  expect(clickReply.error && clickReply.error.code === 'E_TARGET_MISMATCH', '回收行 click code=' + JSON.stringify(clickReply.error && clickReply.error.code));
  expect(String(clickReply.error && clickReply.error.data && clickReply.error.data.reason) === 'virtual_row_recycled', '回收行 click reason=' + JSON.stringify(clickReply.error && clickReply.error.data));
  expect(clicks.length === 0, '回收行 click 不应触发任何点击，实际 ' + JSON.stringify(clicks));

  const fillReply = await rawCall('fill', { ref: input0.ref, value: '新值' });
  expect(fillReply && fillReply.ok === false && fillReply.error.code === 'E_TARGET_MISMATCH', '回收行 fill 未被拒绝：' + JSON.stringify(fillReply && fillReply.error));
  expect(document.getElementById('vr-input-0').value === '', '回收行 fill 改动了输入框，实际=' + document.getElementById('vr-input-0').value);

  const selectReply = await rawCall('select', { ref: select0.ref, value: 'done' });
  expect(selectReply && selectReply.ok === false && selectReply.error.code === 'E_TARGET_MISMATCH', '回收行 select 未被拒绝：' + JSON.stringify(selectReply && selectReply.error));
  expect(document.getElementById('vr-select-0').value === 'open', '回收行 select 改动了选项，实际=' + document.getElementById('vr-select-0').value);

  // ---------- 4) 同一条记录只滚动/平移 → 行身份字段不变（扩展侧复核只比身份） ----------
  mover.scrollTop = 64;
  // 与虚拟列表的 scroll 处理器等价：同一条记录只被平移（这里同步模拟，避免依赖 scroll 事件时序）。
  movedRow.style.transform = 'translateY(-64px)';
  await sleep(80);
  const movedAfter = normalizeRowAnchor((await call('row-anchor', { ref: movedInput.ref })).anchor);
  expect(movedAfter && movedAfter.rowKey === movedBefore.rowKey, '平移后 rowKey 变了：' + movedAfter.rowKey);
  expect(movedAfter.ariaRowIndex === movedBefore.ariaRowIndex && movedAfter.dataIndex === movedBefore.dataIndex, '平移后行号变了');
  expect(movedAfter.rowText === movedBefore.rowText, '平移后行文本变了');
  expect(movedAfter.transform.y !== movedBefore.transform.y, '夹具未产生 transform 平移（' + movedBefore.transform.y + ' → ' + movedAfter.transform.y + '；scrollTop=' + mover.scrollTop + '，style=' + movedRow.style.transform + '，raw=' + movedAfter.transform.raw + '）');
  expect(movedAfter.containerScrollTop !== movedBefore.containerScrollTop, '夹具未产生容器滚动');
  expect(movedAfter.recycled === true, '布局变化应被页面侧标 recycled（这正是只比身份的原因）');
  const layoutOnly = compareRowAnchor(movedBefore, movedAfter);
  expect(layoutOnly.ok === false, 'compareRowAnchor 对布局漂移仍应保守拒绝（扩展侧改用 compareRowIdentity 放行同记录）');

  // ---------- 5) 重新 observe 刷新 ref 后，动作恢复 ----------
  nodeFor = await observeNodes();
  const btnNew = nodeFor('vr-btn-0');
  expect(Boolean(btnNew && btnNew.ref), '重新 observe 后应得到 vr-btn-0 ref');
  const refreshed = normalizeRowAnchor((await call('row-anchor', { ref: btnNew.ref })).anchor);
  expect(refreshed && refreshed.rowKey === 'order-0004', '重新 observe 后锚点应为 ORD-0004：' + JSON.stringify(refreshed));
  const okClick = await rawCall('click', { ref: btnNew.ref });
  expect(okClick && okClick.ok === true, '重新 observe 后 click 应成功：' + JSON.stringify(okClick && okClick.error));
  expect(clicks.length === 1 && clicks[0] === 'order-0004', '重新 observe 后点击应落到 ORD-0004，实际 ' + JSON.stringify(clicks));

  return passed;
}

main().then((count) => {
  document.title = 'ROW_RECYCLE_OK:' + count;
}).catch((error) => {
  const message = String((error && error.message) || error).replace(/\s+/g, ' ').slice(0, 300);
  document.title = 'ROW_RECYCLE_FAIL:' + message;
});
