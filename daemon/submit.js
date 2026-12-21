// daemon/submit.js —— 落账/路由/effect_state 结算 + session scope。
//
// C#12（0.7 基线 对齐）：扩展方法的 WAL begin/settle 不再发生在队列外面：
// - submitRouted 只负责把生命周期钩子（begin/settle）挂到单次 route 上；
// - route-queue.js 在拿到会话/tab 队列槽位后调用 begin（WAL 写失败即 fail-closed，不派发），
//   在 run 返回/抛错后、队列释放前调用 settle（done/unknown/failed），因此并发调用方只能
//   看到已结算的冻结，不存在“队列已空闲、UNKNOWN 还没写入”的绕过窗口。
import { hasNoEffect, isUnknownOutcome } from '../lib/intent-ledger.mjs';
import { isMutating } from '../lib/methods.mjs';
import { INTENT_QUEUE_HOOK } from './route-queue.js';

export function createSubmit(ctx) {
  const { intentLedger, routeExtension, withEffectState, annotateEffectSuccess, sessions, resolveSessionByScope, BridgeError, ledgerTargetFromRoute } = ctx;

  /** 结算一条失败：先判“是否确定未派发”，再决定 unknown/failed；不抛错。 */
  function settleFailure(intent, method, error) {
    // 先判"是否确定未派发"，再结算：否则 E_TIMEOUT 一类会把未派发的操作记成 unknown 并冻结标签页。
    const notDispatched = Boolean(error && (error.code === 'E_TARGET_MISMATCH' || hasNoEffect(error)));
    if (isMutating(method)) withEffectState(error, notDispatched ? 'none' : 'unknown');
    const noEffect = notDispatched === true || Boolean(error && (
      error.effectState === 'none' || error.effect_state === 'none'
      || (error.data && (error.data.effect_state === 'none' || error.data.effectState === 'none'))
    ));
    // evaluate 是诊断/读取通道：超时也视为已结算，避免只读命令把标签页冻结。
    const settleUnknown = noEffect !== true && isUnknownOutcome(error) && method !== 'evaluate';
    intentLedger.finish(intent, settleUnknown ? 'unknown' : 'failed');
  }

  async function submitRouted(route, method, params, timeoutMs) {
    const state = { entered: false, settled: false, outcome: null, intent: null };
    const hook = {
      /** 队列内调用：WAL 预写。失败时抛 E_LEDGER_WAL_IO，run 不会执行。 */
      enter() {
        if (state.entered) return state.intent;
        const target = ledgerTargetFromRoute(route);
        state.intent = intentLedger.begin(method, params, target);
        state.entered = true;
        return state.intent;
      },
      /** 队列内调用（run 结束之后、队列释放之前）：结算 WAL。 */
      settle(error, intentArg) {
        if (state.settled) return;
        const intent = intentArg !== undefined ? intentArg : state.intent;
        if (!error) {
          state.settled = true;
          state.outcome = 'done';
          intentLedger.finish(intent, 'done');
          return;
        }
        state.settled = true;
        state.outcome = 'failed';
        settleFailure(intent, method, error);
      },
    };
    route[INTENT_QUEUE_HOOK] = hook;
    try {
      const result = await routeExtension(route, method, timeoutMs);
      return annotateEffectSuccess(result, method);
    } catch (error) {
      if (error && isMutating(method) && error.effectState !== 'none' && !hasNoEffect(error)) {
        if (!state.settled) {
          // 队列之前就失败（排队拒绝/能力门/路由前校验）：没有 begin，也没有派发。
          withEffectState(error, 'none');
        } else if (state.outcome === 'done') {
          // run 已成功、WAL 已记 done，但后续收尾（runLog/postProcess）抛错：调用方看不到结果，按未知标注。
          withEffectState(error, 'unknown');
        }
      }
      throw error;
    } finally {
      if (route[INTENT_QUEUE_HOOK] === hook) delete route[INTENT_QUEUE_HOOK];
    }
  }

  /** 解析 --session-scope：显式 session 优先；否则把 scope 解析成唯一 sessionId。 */
  function applySessionScope(params) {
    if (!params || params.sessionScope === undefined) return;
    const scope = params.sessionScope;
    delete params.sessionScope;
    if (params.session !== undefined || params.sessionId !== undefined) return;
    const resolved = resolveSessionByScope([...sessions.values()], scope);
    if (resolved.error) throw new BridgeError(resolved.error, resolved.message);
    params.session = resolved.session.sessionId;
  }
  return { submitRouted, applySessionScope };
}
