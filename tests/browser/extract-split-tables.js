// 真实 Chromium DOM 夹具：extract 双表合并（表头表+表体表 / 分组表头 / 每行 gutter）。
// 只调用页面库 __BB_PAGE__.handle('extract', …)，不启动扩展；断言计数写进 <title>。
/* eslint-disable no-undef */
(function () {
  var stage = document.getElementById('stage');
  var checks = 0;

  function check(name, condition, detail) {
    if (!condition) throw new Error(name + (detail === undefined ? '' : '（' + detail + '）'));
    checks += 1;
  }

  function okResult(response, name) {
    if (!response || response.ok !== true) {
      throw new Error(name + ' 失败：' + JSON.stringify(response && response.error));
    }
    return response.result;
  }

  function expectError(response, code, reason, name) {
    check(name + ' 应失败', response && response.ok === false, JSON.stringify(response && response.result));
    check(name + ' 错误码=' + code, response.error && response.error.code === code, JSON.stringify(response && response.error));
    if (reason) {
      check(name + ' data.reason=' + reason, response.error.data && response.error.data.reason === reason, JSON.stringify(response && response.error));
    }
  }

  function labelsOf(result) {
    return (result.columns || []).map(function (column) { return column.label; });
  }

  function valuesOf(result) {
    var columns = result.columns || [];
    return (result.rows || []).map(function (row) {
      return columns.map(function (column) { return row[column.key]; });
    });
  }

  function invoke(name, args) {
    return globalThis.__BB_PAGE__.handle(name, args || {});
  }

  function call(args) {
    return invoke('extract', args);
  }

  function load(html) {
    stage.innerHTML = html;
  }

  function bodyRows(rows, cell) {
    return rows.map(function (row) { return '<tr>' + row.map(cell).join('') + '</tr>'; }).join('');
  }

  var splitRows = [
    ['2016-05-03', 'Tom', 'No. 189, Grove St'],
    ['2016-05-02', 'Jerry', 'No. 190, Grove St'],
  ];

  // 拆分双表：表头表（thead-only）+ 表体表（tbody-only），中间隔着可见的空包装。
  function splitTable(rows) {
    return '<div class="ui-table">'
      + '  <div class="ui-table__inner-wrapper">'
      + '    <div class="hidden-columns" style="visibility: hidden; position: absolute"><div></div><div></div><div></div></div>'
      + '    <div class="ui-table__header-wrapper"><table class="ui-table__header" border="0" cellpadding="0" cellspacing="0"><thead><tr>'
      + ['Date', 'Name', 'Address'].map(function (name) {
        return '<th class="ui-table__cell is-leaf" colspan="1" rowspan="1"><div class="cell">' + name + '</div></th>';
      }).join('')
      + '</tr></thead></table></div>'
      + '    <div class="ui-table__body-wrapper"><div class="ui-scrollbar"><div class="ui-scrollbar__wrap"><div class="ui-scrollbar__view" style="display: inline-block"><table class="ui-table__body" border="0" cellpadding="0" cellspacing="0" style="table-layout: fixed"><tbody tabindex="-1">'
      + bodyRows(rows, function (value) { return '<td class="ui-table__cell" rowspan="1" colspan="1"><div class="cell">' + value + '</div></td>'; })
      + '</tbody></table></div></div><div class="ui-scrollbar__bar is-horizontal" style="display: none"><div class="ui-scrollbar__thumb"></div></div><div class="ui-scrollbar__bar is-vertical" style="display: none"><div class="ui-scrollbar__thumb"></div></div></div></div>'
      + '    <div class="ui-table__border-left-patch"></div>'
      + '  </div>'
      + '  <div class="ui-table__column-resize-proxy" style="display: none"></div>'
      + '</div>';
  }

  var groupedRows = [
    ['John Brown', 'Lake Park', 'New York'],
    ['Jim Green', 'Hyde Park', 'London'],
  ];

  // 分组表头 + scroll.y：表头多一个 rowspan 的空 gutter 单元格（滚动条占位）。
  var gutterTable = '<div class="ui-gutter-table-wrapper"><div class="ui-gutter-spin-nested-loading"><div class="ui-gutter-spin-container"><div class="ui-gutter-table ui-gutter-table-fixed-header"><div class="ui-gutter-table-container">'
    + '  <div class="ui-gutter-table-header ui-gutter-table-hide-scrollbar" style="overflow: hidden"><table style="table-layout: fixed"><thead class="ui-gutter-table-thead">'
    + '    <tr><th class="ui-gutter-table-cell" scope="col" rowspan="2">Name</th><th class="ui-gutter-table-cell" scope="colgroup" colspan="2">Address</th><th class="ui-gutter-table-cell ui-gutter-table-cell-scrollbar" rowspan="2"></th></tr>'
    + '    <tr><th class="ui-gutter-table-cell" scope="col">Street</th><th class="ui-gutter-table-cell" scope="col">City</th></tr>'
    + '  </thead></table></div>'
    + '  <div class="ui-gutter-table-body" style="overflow-y: scroll; max-height: 240px"><table style="table-layout: fixed"><tbody class="ui-gutter-table-tbody">'
    + bodyRows(groupedRows, function (value) { return '<td class="ui-gutter-table-cell">' + value + '</td>'; })
    + '</tbody></table></div>'
    + '</div></div></div></div></div>';

  // 每行 gutter：每个表头行末尾都有空 gutter 单元格。
  var groupedTable = '<div class="ui-table ui-table--group">'
    + '  <div class="hidden-columns"><div></div><div></div><div></div></div>'
    + '  <div class="ui-table__header-wrapper"><table cellspacing="0" cellpadding="0" border="0" class="ui-table__header"><thead class="is-group has-gutter">'
    + '    <tr><th colspan="1" rowspan="2" class="is-leaf"><div class="cell">Name</div></th><th colspan="2" rowspan="1"><div class="cell">Address</div></th><th class="ui-table__cell gutter"></th></tr>'
    + '    <tr><th colspan="1" rowspan="1" class="is-leaf"><div class="cell">Street</div></th><th colspan="1" rowspan="1" class="is-leaf"><div class="cell">City</div></th><th class="ui-table__cell gutter"></th></tr>'
    + '  </thead></table></div>'
    + '  <div class="ui-table__body-wrapper is-scrolling-none" style="height: 200px; overflow-y: auto"><table cellspacing="0" cellpadding="0" border="0" class="ui-table__body"><tbody>'
    + bodyRows(groupedRows, function (value) { return '<td rowspan="1" colspan="1"><div class="cell">' + value + '</div></td>'; })
    + '</tbody></table></div>'
    + '  <div class="ui-table__column-resize-proxy" style="display: none"></div>'
    + '</div>';

  // 不该被合并的独立表：中间有可见文本 / 表头比表体宽 / 表头表自带表体 / 只有表体。
  var unrelatedTables = '<h3>Pending</h3><table id="pending"><thead><tr><th>Order</th><th>Amount</th></tr></thead></table>'
    + '    <h3>Shipped</h3><table id="shipped"><tbody><tr><td>A-1</td><td>9.00</td></tr></tbody></table>'
    + '    <div><table id="archive"><thead><tr><th>Order</th><th>Amount</th><th>Note</th></tr></thead></table></div>'
    + '    <div><table id="archived"><tbody><tr><td>A-0</td><td>1.00</td></tr></tbody></table></div>'
    + '    <table id="orders"><thead><tr><th>Order</th><th>Amount</th></tr></thead><tbody><tr><td>B-1</td><td>2.00</td></tr></tbody></table><table id="totals"><tbody><tr><td>Total</td><td>2.00</td></tr></tbody></table>';

  var plainTable = '<table id="plain"><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr><tr><td>3</td><td>4</td></tr></tbody></table>';

  async function run() {
    // ---------- 1) 拆分双表：discover 只列 1 个 target，列名/预览来自表头表，行来自表体表
    load(splitTable(splitRows));
    var discovered = okResult(await call({ discover: true }), 'split discover');
    check('split discover 只有一个 target', discovered.targets.length === 1, JSON.stringify(discovered.targets));
    var splitTarget = discovered.targets[0];
    check('split target kind=table', splitTarget.kind === 'table');
    check('split target rows=2', splitTarget.rows === 2, splitTarget.rows);
    check('split target columns=3', splitTarget.columns === 3, splitTarget.columns);
    check('split preview.columns', JSON.stringify(splitTarget.preview.columns) === JSON.stringify(['Date', 'Name', 'Address']), JSON.stringify(splitTarget.preview.columns));
    check('split preview.sample', JSON.stringify(splitTarget.preview.sample) === JSON.stringify(['2016-05-03', 'Tom', 'No. 189, Grove St']), JSON.stringify(splitTarget.preview.sample));

    // target / 无 selector / .ui-table / .ui-table__body 四条入口都应读成一张表
    var splitOutcomes = [];
    splitOutcomes.push({ name: 'target', result: okResult(await call({ target: splitTarget.id }), 'split target') });
    splitOutcomes.push({ name: '无 selector', result: okResult(await call({}), 'split default') });
    splitOutcomes.push({ name: '.ui-table', result: okResult(await call({ selector: '.ui-table' }), 'split .ui-table') });
    splitOutcomes.push({ name: 'body', result: okResult(await call({ selector: 'body' }), 'split body container') });
    splitOutcomes.push({ name: 'body-table', result: okResult(await call({ selector: '.ui-table__body' }), 'split body') });
    splitOutcomes.forEach(function (outcome) {
      var result = outcome.result;
      check('split ' + outcome.name + ' 列名', JSON.stringify(labelsOf(result)) === JSON.stringify(['Date', 'Name', 'Address']), JSON.stringify(labelsOf(result)));
      check('split ' + outcome.name + ' 行', JSON.stringify(valuesOf(result)) === JSON.stringify(splitRows), JSON.stringify(valuesOf(result)));
      check('split ' + outcome.name + ' 行数', result.rowCount === 2 && result.totalRows === 2, JSON.stringify({ rowCount: result.rowCount, totalRows: result.totalRows }));
      check('split ' + outcome.name + ' 无 warning', Array.isArray(result.warnings) && result.warnings.length === 0, JSON.stringify(result.warnings));
      check('split ' + outcome.name + ' complete', result.complete === true);
    });

    // 非表包装（空 div）→ extract_structure_invalid，不再静默返回空列表
    expectError(await call({ selector: '.ui-table__border-left-patch' }), 'E_PAGE_ERROR', 'extract_structure_invalid', 'border-left-patch');

    // 只有表头表（无表体行）仍是合法空表
    load(splitTable([]));
    var emptyHeader = okResult(await call({ selector: '.ui-table__header' }), 'empty header');
    check('空表头表列名', JSON.stringify(labelsOf(emptyHeader)) === JSON.stringify(['Date', 'Name', 'Address']), JSON.stringify(labelsOf(emptyHeader)));
    check('空表头表 0 行', emptyHeader.rows.length === 0 && emptyHeader.rowCount === 0);

    // ---------- 2) 分组表头 + 滚动条 gutter
    load(gutterTable);
    discovered = okResult(await call({ discover: true }), 'gutter discover');
    check('gutter discover 只有一个 target', discovered.targets.length === 1, JSON.stringify(discovered.targets));
    check('gutter target columns=3（gutter 不算列）', discovered.targets[0].columns === 3, discovered.targets[0].columns);
    check('gutter preview.columns', JSON.stringify(discovered.targets[0].preview.columns) === JSON.stringify(['Name', 'Address / Street', 'Address / City']), JSON.stringify(discovered.targets[0].preview.columns));
    var gutterResult = okResult(await call({ selector: '.ui-gutter-table' }), 'gutter extract');
    check('gutter 列名', JSON.stringify(labelsOf(gutterResult)) === JSON.stringify(['Name', 'Address / Street', 'Address / City']), JSON.stringify(labelsOf(gutterResult)));
    check('gutter 行', JSON.stringify(valuesOf(gutterResult)) === JSON.stringify(groupedRows), JSON.stringify(valuesOf(gutterResult)));
    check('gutter 无 warning', gutterResult.warnings.length === 0, JSON.stringify(gutterResult.warnings));
    check('gutter 默认入口同结果', JSON.stringify(valuesOf(okResult(await call({}), 'gutter default'))) === JSON.stringify(groupedRows));

    // ---------- 3) 每行末尾空 gutter
    load(groupedTable);
    discovered = okResult(await call({ discover: true }), 'grouped discover');
    check('grouped discover 只有一个 target', discovered.targets.length === 1, JSON.stringify(discovered.targets));
    check('grouped preview.columns', JSON.stringify(discovered.targets[0].preview.columns) === JSON.stringify(['Name', 'Address / Street', 'Address / City']), JSON.stringify(discovered.targets[0].preview.columns));
    var groupedResult = okResult(await call({ selector: '.ui-table' }), 'grouped extract');
    check('grouped 列名', JSON.stringify(labelsOf(groupedResult)) === JSON.stringify(['Name', 'Address / Street', 'Address / City']), JSON.stringify(labelsOf(groupedResult)));
    check('grouped 行', JSON.stringify(valuesOf(groupedResult)) === JSON.stringify(groupedRows), JSON.stringify(valuesOf(groupedResult)));

    // ---------- 4) 不相关表保持分开
    load(unrelatedTables);
    discovered = okResult(await call({ discover: true }), 'unrelated discover');
    check('unrelated discover 6 个 target', discovered.targets.length === 6, JSON.stringify(discovered.targets.map(function (t) { return t.label + ':' + t.rows + ':' + t.columns; })));
    check('unrelated pending 列名', JSON.stringify(discovered.targets[0].preview.columns) === JSON.stringify(['Order', 'Amount']), JSON.stringify(discovered.targets[0].preview.columns));
    check('unrelated archive 列名', JSON.stringify(discovered.targets[2].preview.columns) === JSON.stringify(['Order', 'Amount', 'Note']), JSON.stringify(discovered.targets[2].preview.columns));
    expectError(await call({ selector: 'body' }), 'E_OPTION_AMBIGUOUS', 'extract_target_ambiguous', 'unrelated body');
    var archive = okResult(await call({ selector: '#archive' }), 'unrelated #archive');
    check('#archive 是合法空表', archive.rows.length === 0 && JSON.stringify(labelsOf(archive)) === JSON.stringify(['Order', 'Amount', 'Note']), JSON.stringify(labelsOf(archive)));
    var pending = okResult(await call({ selector: '#pending' }), 'unrelated #pending');
    check('#pending 是合法空表', pending.rows.length === 0 && JSON.stringify(labelsOf(pending)) === JSON.stringify(['Order', 'Amount']));
    var orders = okResult(await call({ selector: '#orders' }), 'unrelated #orders');
    check('#orders 自带表体不并入后表', JSON.stringify(valuesOf(orders)) === JSON.stringify([['B-1', '2.00']]) && JSON.stringify(labelsOf(orders)) === JSON.stringify(['Order', 'Amount']), JSON.stringify(labelsOf(orders)) + ' / ' + JSON.stringify(valuesOf(orders)));
    var shipped = okResult(await call({ selector: '#shipped' }), 'unrelated #shipped');
    check('#shipped 是独立表体表（cN + warning）', JSON.stringify(valuesOf(shipped)) === JSON.stringify([['A-1', '9.00']]) && shipped.warnings.length === 1, JSON.stringify(shipped.warnings) + ' / ' + JSON.stringify(labelsOf(shipped)));
    check('#shipped 列名没有借用 #pending', JSON.stringify(labelsOf(shipped)) === JSON.stringify(['c1', 'c2']), JSON.stringify(labelsOf(shipped)));
    var archived = okResult(await call({ selector: '#archived' }), 'unrelated #archived');
    check('#archived 是独立表体表', JSON.stringify(valuesOf(archived)) === JSON.stringify([['A-0', '1.00']]) && archived.warnings.length === 1);
    var totals = okResult(await call({ selector: '#totals' }), 'unrelated #totals');
    check('#totals 是独立表体表', JSON.stringify(valuesOf(totals)) === JSON.stringify([['Total', '2.00']]) && totals.warnings.length === 1);

    // 表头比表体宽 / 表头表自带表体 → 不配对（discover 已证明 6 个），这里再验证 #shipped 没被并入 #pending。
    // 表头表隐藏时也不配对
    load('<table id="h1"><thead><tr><th>A</th></tr></thead></table><div style="display:none"><p>Hidden</p></div><table id="b1"><tbody><tr><td>1</td></tr></tbody></table>');
    discovered = okResult(await call({ discover: true }), 'hidden-between discover');
    check('隐藏包装隔开的双表仍配对（1 个 target）', discovered.targets.length === 1, JSON.stringify(discovered.targets));
    var hiddenBetween = okResult(await call({ selector: '#b1' }), 'hidden-between extract');
    check('隐藏包装隔开的双表合并读取', JSON.stringify(valuesOf(hiddenBetween)) === JSON.stringify([['1']]) && JSON.stringify(labelsOf(hiddenBetween)) === JSON.stringify(['A']), JSON.stringify(labelsOf(hiddenBetween)));

    // 两表之间夹可见文本 → 不配对
    load('<table id="t1"><thead><tr><th>A</th></tr></thead></table><p>Between</p><table id="t2"><tbody><tr><td>1</td></tr></tbody></table>');
    discovered = okResult(await call({ discover: true }), 'text-between discover');
    check('可见文本隔开的双表不配对（2 个 target）', discovered.targets.length === 2, JSON.stringify(discovered.targets));
    var separated = okResult(await call({ selector: '#t1' }), 'text-between extract');
    check('可见文本隔开：表头表仍是空表', separated.rows.length === 0 && JSON.stringify(labelsOf(separated)) === JSON.stringify(['A']));

    // 列数不齐 → 不配对
    load('<table id="m1"><thead><tr><th>A</th><th>B</th><th>C</th></tr></thead></table><table id="m2"><tbody><tr><td>1</td><td>2</td></tr></tbody></table>');
    discovered = okResult(await call({ discover: true }), 'mismatch discover');
    check('列数不齐的双表不配对（2 个 target）', discovered.targets.length === 2, JSON.stringify(discovered.targets));
    var mismatch = okResult(await call({ selector: '#m2' }), 'mismatch extract');
    check('列数不齐：表体表 cN', JSON.stringify(labelsOf(mismatch)) === JSON.stringify(['c1', 'c2']) && mismatch.warnings.length === 1, JSON.stringify(labelsOf(mismatch)));

    // 容器内两张无关表 → extract_target_ambiguous
    load('<div id="wrap"><table id="w1"><thead><tr><th>A</th></tr></thead><tbody><tr><td>1</td></tr></tbody></table><table id="w2"><tbody><tr><td>x</td></tr></tbody></table></div>');
    expectError(await call({ selector: '#wrap' }), 'E_OPTION_AMBIGUOUS', 'extract_target_ambiguous', 'wrapper two tables');
    // 容器内单张表 → 取该表
    load('<div id="wrap"><p>intro</p><table id="w1"><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>1</td><td>2</td></tr></tbody></table></div>');
    var wrapped = okResult(await call({ selector: '#wrap' }), 'wrapper one table');
    check('容器内单表可取', JSON.stringify(valuesOf(wrapped)) === JSON.stringify([['1', '2']]) && JSON.stringify(labelsOf(wrapped)) === JSON.stringify(['A', 'B']));

    // ---------- 5) ref 路径：observe 拿到容器 ref 后按 ref 提取（与 selector 同一分支）
    load('<div id="refwrap"><div role="button" aria-label="open table" id="refhost"><table id="reftable"><thead><tr><th>K</th><th>V</th></tr></thead><tbody><tr><td>a</td><td>b</td></tr></tbody></table></div></div>');
    var observed = okResult(await invoke('observe', { collectNodes: true, vom: true, force: true }), 'ref observe');
    var refHost = (observed.nodes || []).find(function (node) { return node && node.id === 'refhost'; });
    check('observe 给容器分配了 ref', Boolean(refHost && refHost.ref), JSON.stringify((observed.nodes || []).map(function (n) { return n && n.id; }).slice(0, 20)));
    var byRef = okResult(await call({ ref: refHost.ref }), 'ref extract');
    check('ref 指向含表容器时提取其中的表', JSON.stringify(valuesOf(byRef)) === JSON.stringify([['a', 'b']]) && JSON.stringify(labelsOf(byRef)) === JSON.stringify(['K', 'V']), JSON.stringify(labelsOf(byRef)) + ' / ' + JSON.stringify(valuesOf(byRef)));

    // ---------- 6) 普通表 / 列表回归
    load(plainTable);
    discovered = okResult(await call({ discover: true }), 'plain discover');
    check('普通表 discover 1 个 target', discovered.targets.length === 1 && discovered.targets[0].rows === 2, JSON.stringify(discovered.targets));
    var plain = okResult(await call({ selector: '#plain' }), 'plain extract');
    check('普通表提取不回归', JSON.stringify(labelsOf(plain)) === JSON.stringify(['A', 'B']) && JSON.stringify(valuesOf(plain)) === JSON.stringify([['1', '2'], ['3', '4']]) && plain.warnings.length === 0);

    load('<ul id="items"><li>Alpha</li><li>Beta</li></ul>');
    var listResult = okResult(await call({ selector: '#items' }), 'list default extract');
    check('selector 点名列表仍可导出（兼容旧 extract --selector）', listResult.kind === 'list' && listResult.rows.length === 2, JSON.stringify(listResult));
    var listMode = okResult(await call({ mode: 'list', selector: '#items' }), 'list mode');
    check('mode:list 仍可用', listMode.kind === 'list' && listMode.rows.length === 2);
    var noSelector = okResult(await call({}), 'list no selector');
    check('无 selector 的列表页面仍回落到列表', noSelector.kind === 'list' && noSelector.rows.length === 2);
  }

  run().then(function () {
    document.title = 'EXTRACT_SPLIT_OK:' + checks;
  }).catch(function (error) {
    var message = String((error && error.message) || error).replace(/[<>]/g, '[]');
    document.title = 'EXTRACT_SPLIT_FAIL:' + message;
  });
})();
