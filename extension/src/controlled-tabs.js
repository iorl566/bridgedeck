import { withTimeout } from './timeout.js';
import { log } from './log.js';

const CONTROLLED_KEY = 'bb.controlledTabs';

export async function readControlledTabs() {
  try {
    const stored = await withTimeout(chrome.storage.session.get(CONTROLLED_KEY), 3000, 'session tabs read');
    const list = stored ? stored[CONTROLLED_KEY] : null;
    return Array.isArray(list) ? list.filter((id) => Number.isInteger(id)) : [];
  } catch {
    return [];
  }
}

export async function writeControlledTabs(list) {
  const unique = [...new Set(list.filter((id) => Number.isInteger(id)))];
  try {
    await withTimeout(chrome.storage.session.set({ [CONTROLLED_KEY]: unique }), 3000, 'session tabs write');
  } catch (error) {
    log('保存受控标签页失败', error && error.message);
  }
  return unique;
}

export async function isControlledTab(tabId) {
  const list = await readControlledTabs();
  return list.includes(tabId);
}

/** 将 Agent 自己打开的新标签页登记为受控，避免自动跟随时再次弹借用确认。 */
export async function markControlledTab(tabId) {
  if (!Number.isInteger(tabId)) return;
  const list = await readControlledTabs();
  if (!list.includes(tabId)) await writeControlledTabs([...list, tabId]);
}

/** 取消某个 tab 的受控标记（tab 关闭/替换后清死缓存，避免 id 复用误判受控）。 */
export async function removeControlledTab(tabId) {
  if (!Number.isInteger(tabId)) return [];
  const list = await readControlledTabs();
  if (!list.includes(tabId)) return list;
  return writeControlledTabs(list.filter((id) => id !== tabId));
}

/** Chrome 标签页替换（tabs.onReplaced）：受控标记从 removed 迁到 added（先写新 id 再删旧 id）。 */
export async function replaceControlledTab(removedTabId, addedTabId) {
  if (!Number.isInteger(removedTabId) || !Number.isInteger(addedTabId)
    || removedTabId <= 0 || addedTabId <= 0 || removedTabId === addedTabId) {
    return readControlledTabs();
  }
  const list = await readControlledTabs();
  // 只有旧 tab 确实是受控标签时才迁移；否则新 tab 保持原状（不能被顺手标记成受控）。
  if (!list.includes(removedTabId)) return list;
  const next = [...new Set(list.filter((id) => id !== removedTabId && id !== addedTabId).concat([addedTabId]))];
  return writeControlledTabs(next);
}

