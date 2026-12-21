// daemon/extension-events.js —— 扩展事件（设置/人工输入/接管/tab 关闭与替换）。
//
// 标签生命周期对齐 0.7 基线（session.tab_closed / session.tab_replaced 的 daemon 侧语义）：
// - 事件来源必须是该会话所属连接实例（owner 校验），tabId 必须是正整数，未知/非法事件忽略；
// - tab-replaced：先迁 IntentLedger（WAL 冻结先落到新 tab），再迁 session.tabId/runLog/
//   租约/预占/控制权/队列键，最后立即落盘 sessions.json；
// - tab-closed/tab-removed：同一 tab 上的会话（含共享参与者）逐个释放并清死缓存；重复事件幂等。
// 我们的会话模型是“单 tab 会话”（session.tabId 固定），关闭会话 tab 即结束会话（等价于 0.7 基线
// active_tab_id=None 后的会话驱逐）；窗口整体关闭（isWindowClosing=true）时因为本 daemon 没有
// 独立的 window-closed 事件通道，仍按 tab 事件逐个清理，避免会话泄漏（清理是幂等的）。

function positiveTabId(value) {
  const id = Number(value);
  return Number.isInteger(id) && id > 0 ? id : null;
}

function nonNegativeInt(value, fallback = null) {
  const number = Number(value);
  return Number.isInteger(number) && number >= 0 ? number : fallback;
}

export function createExtensionEventHandler(ctx) {
  const {
    normalizeSettings, log, humanEventSeen, sessions, sendInstanceEvent, stopSession, aliases,
    releaseTransfersForSession, sessionState, sessionQueue, tabQueue, saveSessions, sessionLeases = null,
    // 标签生命周期迁移所需的额外依赖：旧调用点/单测不传时优雅降级（只迁会话记录本身）。
    intentLedger = null, tabControl = null, tabReservations = null,
  } = ctx;

  /** 同一 tab 上的租约整体搬到新 tab：保留 holder 与共享参与者顺序，先清旧键再重建新键。 */
  function migrateLeases(removedTabId, addedTabId, sessionIds) {
    if (!sessionLeases || typeof sessionLeases.status !== 'function' || typeof sessionLeases.release !== 'function') return null;
    let before = null;
    try { before = sessionLeases.status(removedTabId); } catch { before = null; }
    if (!before) return null;
    const wanted = new Set(sessionIds);
    const holder = before.holder && wanted.has(String(before.holder)) ? String(before.holder) : null;
    const participants = Array.isArray(before.participants)
      ? before.participants.map((item) => String(item.sessionId)).filter((id) => wanted.has(id))
      : [];
    const ordered = holder ? [holder, ...participants.filter((id) => id !== holder)] : [...new Set(participants)];
    // 非 holder 先释放（只摘自己），holder 最后释放（清空旧键），避免触发无谓的晋升/换代。
    for (const sessionId of ordered) {
      if (sessionId === holder) continue;
      try { sessionLeases.release(removedTabId, sessionId, { reason: 'tab-replaced' }); } catch { /* 忽略 */ }
    }
    if (holder) {
      try { sessionLeases.release(removedTabId, holder, { reason: 'tab-replaced' }); } catch { /* 忽略 */ }
    }
    let restored = null;
    for (const sessionId of ordered) {
      try {
        if (!restored) restored = sessionLeases.acquire(addedTabId, sessionId, { reason: 'tab-replaced' });
        else sessionLeases.join(addedTabId, sessionId, { reason: 'tab-replaced' });
      } catch { /* 忽略 */ }
    }
    return { holder, participants: ordered, restored: Boolean(restored) };
  }

  /** 同一 tab 上的共享控制记录搬到新 tab（保留 mode/primary/holder）；失败时由下一次命令的 syncTabControl 自愈。 */
  function migrateTabControl(removedTabId, addedTabId, sessionIds) {
    if (!tabControl || typeof tabControl.status !== 'function' || typeof tabControl.sync !== 'function') return null;
    let before = null;
    try { before = tabControl.status(removedTabId); } catch { before = null; }
    try { if (typeof tabControl.forget === 'function') tabControl.forget(removedTabId); } catch { /* 忽略 */ }
    if (!before) return null;
    const wanted = new Set(sessionIds);
    const ids = sessionIds.filter((id) => wanted.has(id));
    if (!ids.length) return null;
    const primary = before.primary && wanted.has(String(before.primary)) ? String(before.primary) : ids[0];
    const ordered = [primary, ...ids.filter((id) => id !== primary)];
    try {
      // 先 attach 主会话（新 entry 的 holder 默认=首个 attach 的会话），再 sync 对齐 primary/mode。
      for (const sessionId of ordered) {
        if (typeof tabControl.attach === 'function') tabControl.attach(addedTabId, sessionId, { mode: before.mode });
      }
      const view = tabControl.sync(addedTabId, ids, { mode: before.mode, primary });
      const holder = before.holder && wanted.has(String(before.holder)) ? String(before.holder) : null;
      const currentHolder = view && view.holder ? String(view.holder) : null;
      if (holder && currentHolder && holder !== currentHolder && typeof tabControl.handoff === 'function') {
        try { tabControl.handoff(addedTabId, currentHolder, holder); } catch { /* 忽略 */ }
      }
    } catch (error) {
      log('tab 替换后迁移共享控制记录失败（忽略，下一次命令会自愈）：' + ((error && error.message) || error));
    }
    return { primary, holder: before.holder || null, mode: before.mode || null };
  }

  /**
   * 处理 Chrome 标签页替换（tabs.onReplaced → tab-replaced 事件）。
   * 只迁移当前实例拥有且 tabId 命中 removedTabId 的会话（共享同一 tab 的会话一并迁移）。
   */
  function handleTabReplaced(instance, params) {
    const removedTabId = positiveTabId(params.removedTabId !== undefined ? params.removedTabId : params.removed_tab_id);
    const addedTabId = positiveTabId(params.addedTabId !== undefined ? params.addedTabId : params.added_tab_id);
    const instanceId = instance && instance.instanceId;
    if (!instanceId || removedTabId === null || addedTabId === null || removedTabId === addedTabId) {
      log(`忽略 tab-replaced 事件（非法 id 或来源）：instance=${instanceId || '?'} removed=${params.removedTabId ?? params.removed_tab_id} added=${params.addedTabId ?? params.added_tab_id}`);
      return;
    }
    // owner 校验：只认当前连接实例拥有的会话，伪造/串实例事件不会迁移到别人的会话。
    const affected = [];
    for (const [sessionId, session] of sessions) {
      if (!session || session.instanceId !== instanceId) continue;
      if (Number(session.tabId) !== removedTabId) continue;
      affected.push({ sessionId, session });
    }
    if (!affected.length) {
      log(`tab-replaced 事件没有匹配的会话（instance=${instanceId} tab ${removedTabId}→${addedTabId}），忽略`);
      return;
    }
    const sessionIds = affected.map((item) => item.sessionId);
    // 1) 先迁 Intent WAL：无论条目此刻是 active 还是 UNKNOWN，冻结/在途状态都先绑定到新 tab。
    let ledgerMigration = null;
    if (intentLedger && typeof intentLedger.replaceTab === 'function') {
      try {
        ledgerMigration = intentLedger.replaceTab(removedTabId, addedTabId, { sessionIds });
        if (ledgerMigration && ledgerMigration.persisted === false) {
          log('tab 替换后 Intent WAL replace 帧写入失败（degraded）：内存冻结已迁到新 tab，但重启后可能丢失，请检查账本目录可写性');
        }
      } catch (error) {
        log('tab 替换后迁移意图账本失败（继续迁移会话；旧 tab 冻结保留）：' + ((error && error.message) || error));
      }
    }
    // 2) 再迁会话记录 / runLog / 租约 / 预占 / 控制权 / 队列键。
    const windowId = nonNegativeInt(params.windowId !== undefined ? params.windowId : params.window_id, null);
    const url = typeof params.url === 'string' ? params.url : '';
    const title = typeof params.title === 'string' ? params.title : '';
    let runLogMoved = 0;
    for (const { session } of affected) {
      session.tabId = addedTabId;
      if (windowId !== null) session.windowId = windowId;
      if (url) session.url = url;
      if (title) session.title = title;
      // 旧 tab 的观测缓存/上下文绑定到旧 tabId：替换后失效，下一次 observe/sync 重新采集。
      session.observation = null;
      if (session.runLog && typeof session.runLog.replaceTab === 'function') {
        try { runLogMoved += session.runLog.replaceTab(removedTabId, addedTabId) || 0; } catch { /* 忽略 */ }
      }
    }
    const leaseMigration = migrateLeases(removedTabId, addedTabId, sessionIds);
    const controlMigration = migrateTabControl(removedTabId, addedTabId, sessionIds);
    let reservationOwner = null;
    if (tabReservations && typeof tabReservations.owner === 'function') {
      try {
        reservationOwner = tabReservations.owner(removedTabId) || null;
        if (reservationOwner !== null) {
          tabReservations.release(removedTabId, reservationOwner);
          tabReservations.reserve(addedTabId, reservationOwner);
        }
      } catch { /* 忽略 */ }
    }
    // 队列键：旧 tab 的排队/在途命令与后续命令合并到新 tab 键；不支持替换键的旧队列实现则丢弃旧键。
    let queueResult = null;
    const queues = [sessionQueue, tabQueue].filter((item, index, list) => item && list.indexOf(item) === index);
    for (const queue of queues) {
      try {
        if (typeof queue.replaceTabKey === 'function') {
          const result = queue.replaceTabKey('tab:' + removedTabId, 'tab:' + addedTabId);
          if (!queueResult) queueResult = result;
        } else if (typeof queue.drop === 'function') {
          queue.drop('tab:' + removedTabId);
        }
      } catch { /* 忽略 */ }
    }
    // 带会话 tabId 的实例事件（接管浮层/提示）以新 tab 为准重新对齐；旧 tab 的资源已由扩展侧清理。
    if (windowId !== null && typeof sendInstanceEvent === 'function') {
      const primary = affected.find((item) => item.session.shared !== true) || affected[0];
      // 仅在对该实例有可见 UI 时才发（错误被忽略，不阻塞迁移）。
      try {
        sendInstanceEvent(instance, 'takeover.state', {
          tabId: addedTabId,
          sessionId: primary.sessionId,
          paused: primary.session.paused === true,
          pausedBy: primary.session.pausedBy || null,
          borrowed: primary.session.borrowed === true,
          controller: primary.session.controller ?? null,
          project: primary.session.controller?.project ?? null,
        });
      } catch { /* 忽略 */ }
    }
    saveSessions({ immediate: true });
    log(`tab 替换 ${removedTabId}→${addedTabId}（instance=${instanceId}）：迁移 ${sessionIds.length} 个会话（${sessionIds.join(',')}），` +
      `runLog 步骤=${runLogMoved}，账本=${ledgerMigration && ledgerMigration.migrated !== undefined ? ledgerMigration.migrated : 'n/a'}，` +
      `租约=${leaseMigration ? '已迁移' : '无'}，控制=${controlMigration ? '已迁移' : '无'}，预占=${reservationOwner !== null ? '已迁移' : '无'}，` +
      `队列=${queueResult ? JSON.stringify(queueResult) : '无'}`);
  }

  /**
   * 处理标签页关闭（tab-removed 兼容旧扩展 / tab-closed / session.tab_closed）。
   * - owner 校验：只清理当前连接实例拥有且 tabId 命中的会话（共享会话逐个清理）；
   * - tabId 非正整数忽略；未知会话忽略；重复事件幂等（第二次不再 saveSessions）。
   */
  function handleTabClosed(instance, params, eventName) {
    const tabId = positiveTabId(params.tabId !== undefined ? params.tabId : params.tab_id);
    const instanceId = instance && instance.instanceId;
    if (!instanceId || tabId === null) {
      log(`忽略 ${eventName} 事件（非法 tabId 或来源）：instance=${instanceId || '?'} tabId=${params.tabId ?? params.tab_id}`);
      return;
    }
    const windowId = nonNegativeInt(params.windowId !== undefined ? params.windowId : params.window_id, null);
    const isWindowClosing = params.isWindowClosing === true || params.isWindowClosing === 'true'
      || params.is_window_closing === true;
    let removed = 0;
    for (const [sessionId, session] of [...sessions.entries()]) {
      if (!session || session.instanceId !== instanceId || Number(session.tabId) !== tabId) continue;
      sessions.delete(sessionId);
      aliases.clear(sessionId);
      releaseTransfersForSession(sessionId);
      if (sessionLeases) {
        try { sessionLeases.release(tabId, sessionId, { reason: 'tab-closed' }); } catch { /* 忽略 */ }
      }
      if (tabControl && typeof tabControl.unregister === 'function') {
        try { tabControl.unregister(tabId, sessionId); } catch { /* 忽略 */ }
      }
      if (tabReservations && typeof tabReservations.release === 'function') {
        try { tabReservations.release(tabId, sessionId); } catch { /* 忽略 */ }
      }
      sessionState.finish(sessionId);
      sessionQueue.drop(sessionId);
      removed += 1;
    }
    if (!removed) {
      log(`tab ${tabId} 已关闭（${eventName}），未匹配到本实例会话，忽略`);
      return;
    }
    // 队列/租约/控制键按 tabId 全局记账（不含实例）：同一数字 tabId 仍被其它实例的会话占用时，
    // 不关掉共享的 tab 队列键，避免误伤别的浏览器的在途命令。
    if (tabQueue && typeof tabQueue.drop === 'function') {
      let occupiedByOther = false;
      for (const session of sessions.values()) {
        if (Number(session.tabId) === tabId) { occupiedByOther = true; break; }
      }
      if (!occupiedByOther) {
        try { tabQueue.drop('tab:' + tabId); } catch { /* 忽略 */ }
      }
    }
    saveSessions();
    log(`tab ${tabId} 已关闭（${eventName}${windowId !== null ? ' window=' + windowId : ''}${isWindowClosing ? ' isWindowClosing=true' : ''}），移除 ${removed} 个 session`);
  }

  return function handleExtensionEvent(instance, msg) {
    if (msg.event === 'settings' && msg.params && typeof msg.params === 'object') {
      const params = msg.params;
      instance.label = typeof params.label === 'string' ? params.label.trim().slice(0, 40) : '';
      instance.settings = normalizeSettings(params);
      log(`实例 ${instance.instanceId} 设置已更新 label="${instance.label}" borrowConfirm=${instance.settings.borrowConfirm} allowHelp=${instance.settings.allowHelp}`);
      return;
    }
    if ((msg.event === 'human.input' || msg.event === 'human.blur') && msg.params && Number.isInteger(msg.params.tabId)) {
      const tabId = msg.params.tabId;
      const now = Date.now();
      if (now - (humanEventSeen.get(tabId) || 0) < 200) return;
      humanEventSeen.set(tabId, now);
      for (const [sessionId, session] of sessions) {
        if (session.instanceId !== instance.instanceId || session.tabId !== tabId) continue;
        session.lastHumanInputAt = now;
        if (msg.event === 'human.input' && session.paused !== true) {
          session.paused = true;
          session.pausedBy = 'auto';
          session.pausedAt = now;
          // 生命周期状态机同步：ready → paused（人类接管），供 session.list.evidence 查询。
          try { sessionState.pause(sessionId, { reason: 'human-input-auto', by: 'auto' }); } catch { /* 忽略 */ }
          sendInstanceEvent(instance, 'takeover.state', { tabId, sessionId, paused: true, pausedBy: 'auto', borrowed: session.borrowed === true, controller: session.controller ?? null, project: session.controller?.project ?? null });
          log('session ' + sessionId + ' 人类输入 → 自动暂停');
        }
        break;
      }
      return;
    }
    if (msg.event === 'takeover.pause' && msg.params && Number.isInteger(msg.params.tabId)) {
      const tabId = msg.params.tabId;
      for (const [sessionId, session] of sessions) {
        if (session.instanceId === instance.instanceId && session.tabId === tabId) {
          session.paused = msg.params.paused === true;
          try {
            if (session.paused) sessionState.pause(sessionId, { reason: 'takeover-pause', by: 'human' });
            else sessionState.resume(sessionId, { reason: 'takeover-resume' });
          } catch { /* 忽略 */ }
          log('接管浮层切换暂停 session=' + sessionId + ' paused=' + session.paused);
          sendInstanceEvent(instance, 'takeover.state', { tabId, sessionId, paused: session.paused, borrowed: session.borrowed === true });
          break;
        }
      }
      return;
    }
    if (msg.event === 'takeover.stop' && msg.params && Number.isInteger(msg.params.tabId)) {
      const tabId = msg.params.tabId;
      for (const [sessionId, session] of sessions) {
        if (session.instanceId === instance.instanceId && session.tabId === tabId) {
          log('用户从接管浮层收回控制 session=' + sessionId + ' tab=' + tabId);
          stopSession({ sessionId }, 5000).catch((error) => log('收回控制失败：' + ((error && error.message) || error)));
          break;
        }
      }
      return;
    }
    if (msg.event === 'tab-replaced' || msg.event === 'session.tab_replaced') {
      handleTabReplaced(instance, msg.params && typeof msg.params === 'object' ? msg.params : {});
      return;
    }
    if (msg.event === 'tab-removed' || msg.event === 'tab-closed' || msg.event === 'session.tab_closed') {
      handleTabClosed(instance, msg.params && typeof msg.params === 'object' ? msg.params : {}, msg.event);
      return;
    }
    log(`忽略扩展事件 event=${msg.event}`);
  };
}
