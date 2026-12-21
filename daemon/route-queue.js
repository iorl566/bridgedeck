// daemon/route-queue.js —— 按会话/tab 串行队列派发命令。
//
// 首个分支：注入 commandQueue 时走 daemon/command-queue.js（session 串行 + tab 轮转公平 + 上限/诊断）；
// 未注入时保持 0.3.0 的两层 FIFO 行为（sessionQueue → tabQueue），旧调用点/单测零改动。
//
// C#12（0.7 基线 对齐）：Intent WAL 的 begin（预写）与 settle（结算）必须在队列临界区内完成：
// - begin 在真正轮到这条命令执行、且 tab/会话锁已到手时进行，WAL 写失败直接失败关闭、不派发；
// - settle 在 run 返回/抛错之后、队列槽位释放之前进行，并发调用方只能看到已结算的 UNKNOWN，
//   不会出现“队列已空闲但冻结尚未写入”而绕过 checkReplay 的窗口。
// submit.js 通过 route[INTENT_QUEUE_HOOK] 挂上 begin/settle；未挂钩子的旧调用点行为不变。
import { SESSION_METHODS } from '../lib/methods.mjs';

/** submit.js 与 route-queue.js 之间传递 WAL 生命周期钩子的共享 symbol（挂在单次 route 上）。 */
export const INTENT_QUEUE_HOOK = Symbol.for('bridgedeck.intentQueueHook');

export async function runInQueues({ route, method, run, sessionQueue, tabQueue, bypass, commandQueue = null }) {
  const session = route && route.session ? route.session : null;
  const bypassed = Boolean(bypass && typeof bypass.has === 'function' && bypass.has(method));
  const hook = route && route[INTENT_QUEUE_HOOK] ? route[INTENT_QUEUE_HOOK] : null;

  /**
   * 队列临界区内的实际执行体：
   * 1) 排队期间会话 tab 可能被替换（tabs.onReplaced）或重绑（session.rebind）：派发前把
   *    route.params.tabId 同步为会话当前 tabId，避免持旧 tabId 派发到已失效的标签页；
   * 2) 再执行 WAL begin → run → settle（成功 done / 失败按 no-effect/unknown 分类结算）。
   */
  const execute = async () => {
    // 只对“会话作用域”方法同步 tabId：prepareRoute 对它们强制 params.tabId === session.tabId，
    // 排队期间若发生 tab 替换/rebind，派发目标应跟随会话当前 tab。实例方法（tab.close/tab.new 等）
    // 允许显式指定别的 tabId，绝不改写。
    if (route && route.session && route.params && typeof route.params === 'object' && SESSION_METHODS.has(method)) {
      const currentTabId = Number(route.session.tabId);
      if (Number.isInteger(currentTabId) && currentTabId > 0
        && route.params.tabId !== undefined && route.params.tabId !== null
        && Number(route.params.tabId) !== currentTabId) {
        route.params.tabId = currentTabId;
      }
    }
    if (!hook || typeof hook.enter !== 'function') return run();
    // begin 抛错（如 E_LEDGER_WAL_IO）时直接失败关闭：run 不会执行，队列由外层 finally 释放。
    const intent = hook.enter();
    let value;
    try {
      value = await run();
    } catch (error) {
      if (typeof hook.settle === 'function') {
        try { hook.settle(error, intent); } catch { /* 结算失败不得覆盖原始派发错误 */ }
      }
      throw error;
    }
    if (typeof hook.settle === 'function') hook.settle(null, intent);
    return value;
  };

  if (commandQueue && typeof commandQueue.dispatch === 'function') {
    const sessionId = session ? session.sessionId : null;
    const tabKey = session ? 'tab:' + session.tabId : null;
    return commandQueue.dispatch({ sessionId, tabKey, method, run: execute, bypass: bypassed });
  }
  let result;
  if (route.session && !bypass.has(method)) {
    const tabKey = 'tab:' + route.session.tabId;
    // 控制权判定必须在 tab 队列内：两个会话同时写时，先到者认领租约，后到者才会被拒。
    result = await sessionQueue.enqueue(
      route.session.sessionId,
      () => tabQueue.enqueue(tabKey, execute),
    );
  } else {
    result = await execute();
  }
  return result;
}
