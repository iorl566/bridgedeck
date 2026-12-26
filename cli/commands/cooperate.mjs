// cli/commands/cooperate.mjs —— cooperate/operation（从 bridge 拆出）。
import fs from 'node:fs';
import path from 'node:path';
import { assertUsableOut } from '../lib/output-target.mjs';
import { COOPERATE_SYNC_FILTER_FLAGS } from '../lib/command-specs.mjs';
import { presentObservation, presentationMeta } from '../lib/observe-presentation.mjs';
import { applyIncrementalVomDiff } from '../lib/vom-diff.mjs';

/**
 * `--match-text` 可重复（兼容外部协议）。cli/main.mjs 的 parseArgs 只把 REPEATABLE_FLAGS
 * 里的 flag 收集成数组，match-text 目前只保留最后一次；这里从原始 argv 回扫补齐全部出现
 * （含 `--match-text=值` 写法），解析器已经给出数组时直接采用。空串按“未给”处理。
 */
function collectMatchText(flags) {
  const values = [];
  const parsed = flags['match-text'];
  if (Array.isArray(parsed)) values.push(...parsed);
  else {
    const argv = Array.isArray(process.argv) ? process.argv.slice(2) : [];
    for (let index = 0; index < argv.length; index += 1) {
      const arg = String(argv[index]);
      if (arg === '--match-text') {
        if (index + 1 < argv.length) {
          values.push(argv[index + 1]);
          index += 1;
        }
        continue;
      }
      const prefix = '--match-text=';
      if (arg.startsWith(prefix)) values.push(arg.slice(prefix.length));
    }
    if (!values.length && parsed !== undefined) values.push(parsed);
  }
  return values.map((value) => String(value)).filter((value) => value !== '');
}

export function createCooperateCommands(ctx) {
  const { callRpc, withControl, timeoutOf, outputFailure, outputJsonBody, print, isJson, intFlag, parseDurationMs, ArgError, BridgeError, requirePos, HOME_DIR } = ctx;

async function cmdCooperate(flags, pos) {
    const sub = pos[1];
    if (sub === 'sync') {
      const params = withControl(flags, {});
      if (flags.policy !== undefined) params.policy = String(flags.policy);
      if (flags['probe-hover'] === true) params.probeHover = true;
      const matchText = collectMatchText(flags);
      const maxMatchText = COOPERATE_SYNC_FILTER_FLAGS['match-text'].maxItems;
      if (matchText.length > maxMatchText) throw new ArgError('--match-text 最多 ' + maxMatchText + ' 个');
      // 单串仍发 string（旧扩展的 foldObservation 直接 String(needle)，保持向后兼容）；
      // 多串发 string[]，由扩展侧逐个匹配。
      if (matchText.length) params.matchText = matchText.length === 1 ? matchText[0] : matchText;
      if (flags['context-lines'] !== undefined) {
        const bounds = COOPERATE_SYNC_FILTER_FLAGS['context-lines'];
        const contextLines = intFlag(flags, 'context-lines', { min: bounds.min });
        if (contextLines > bounds.max) throw new ArgError('--context-lines 必须在 ' + bounds.min + '..' + bounds.max);
        params.contextLines = contextLines;
      }
      const body = await callRpc('cooperate.sync', params, timeoutOf(flags));
      if (!body.ok) return outputFailure(body);
      const result = body.result || {};
      // 与外部 0.7.x 对齐：target 策略同文档默认输出 `@vom-diff 1` 增量；--full 或首次/换文档输出完整。
      const diffInfo = flags.__syncAlias === true
        ? applyIncrementalVomDiff({
          homeDir: HOME_DIR,
          sessionId: flags.session || result.sessionId || result.session_id,
          result,
          flags,
        })
        : { applied: false };
      // 与外部 0.7.x 对齐：sync 默认 compact（4KiB 软限 / 6KiB 硬限）；--full 展开；diff 不再二次压缩。
      const syncMode = (flags.full === true || diffInfo.applied) ? 'full' : 'compact';
      if (result.observation && typeof result.observation === 'object' && typeof result.observation.text === 'string') {
        const pres = presentObservation(result.observation.text, { mode: syncMode });
        result.observation.text = pres.text;
        if (syncMode !== 'full') result.observation.presentation = presentationMeta(pres);
      }
      if (isJson()) return outputJsonBody(body);
      print('control_policy: ' + result.control_policy);
      print('context_id: ' + result.context_id);
      print('observation_id: ' + result.observation_id);
      print('');
      print('url: ' + (result.url || ''));
      print('title: ' + (result.title || ''));
      if (result.cooperation) {
        const coop = result.cooperation;
        const fields = Array.isArray(coop.fields) ? coop.fields : [];
        const media = Array.isArray(coop.media) ? coop.media : [];
        print('cooperation: fields=' + fields.length + ' media=' + media.length +
          ' editing=' + (coop.editing === true) + ' focus=' + (coop.focus || '-') +
          ' human=' + ((coop.activity && coop.activity.lastKind) || '-') +
          ' mode=' + (coop.mode || '-') + ' rev=' + (coop.revision ?? '-'));
      }
      print('');
      print(result.observation && result.observation.text ? result.observation.text : '');
      return 0;
    }
    if (sub === 'hold') {
      const held = flags.release !== true;
      const body = await callRpc('cooperate.hold', withControl(flags, { held }), timeoutOf(flags));
      if (!body.ok) return outputFailure(body);
      if (isJson()) return outputJsonBody(body);
      print(held ? '已人工接管（held）：Agent 动作会被 E_SESSION_PAUSED 拒绝' : '已交回 Agent（held=false）');
      return 0;
    }
    if (sub === 'handback') {
      const body = await callRpc('cooperate.handback', withControl(flags, {}), timeoutOf(flags));
      if (!body.ok) return outputFailure(body);
      if (isJson()) return outputJsonBody(body);
      print('已交回控制权（agent 可继续操作）');
      return 0;
    }
    if (sub === 'wait') {
      const params = withControl(flags, {});
      if (flags.timeout !== undefined) params.timeoutMs = parseDurationMs(flags.timeout, 0);
      const body = await callRpc('cooperate.wait', params, Math.max(timeoutOf(flags), (params.timeoutMs || 0) + 5000));
      if (!body.ok) return outputFailure(body);
      if (isJson()) return outputJsonBody(body);
      const result = body.result || {};
      print('state: ' + ((result.state && result.state.mode) || 'unknown') + '（ready=' + Boolean(result.ready) + '，waited=' + (result.waitedMs || 0) + 'ms）');
      if (result.context_id) print('context_id: ' + result.context_id);
      return 0;
    }
    throw new ArgError('用法：bridge cooperate sync [--policy auto|strict] [--probe-hover] [--match-text <t> ...] [--context-lines 0..20] | cooperate wait');
  }
async function cmdOperation(flags, pos) {
    const sub = pos[1];
    if (sub === 'await') {
      const id = requirePos(pos, 2, '<operationId>');
      if (flags.out !== undefined) assertUsableOut(flags.out);
      const timeoutMs = Math.max(1000, parseDurationMs(flags.timeout, 60000));
      const body = await callRpc('operation.await', withControl(flags, { id, timeoutMs }), timeoutMs + 5000);
      if (!body.ok) return outputFailure(body);
      if (flags.out !== undefined) {
        const file = path.resolve(process.cwd(), String(flags.out));
        if (fs.existsSync(file) && flags.overwrite !== true) throw new ArgError('目标文件已存在：' + file + '（加 --overwrite 覆盖）');
        fs.mkdirSync(path.dirname(file), { recursive: true });
        fs.writeFileSync(file, JSON.stringify(body.result || {}, null, 2), 'utf8');
        if (isJson()) return outputJsonBody({ ok: true, result: { out: file, bytes: Buffer.byteLength(JSON.stringify(body.result || {})) } });
        print('已写入：' + file);
        return 0;
      }
      if (isJson()) return outputJsonBody(body);
      const result = body.result || {};
      print('operation ' + id + '：' + (result.state || 'unknown'));
      if (result.state === 'completed') {
        print(JSON.stringify(result.result === undefined ? {} : result.result).slice(0, 2000));
        return 0;
      }
      if (result.state === 'failed') {
        process.stderr.write(JSON.stringify(result.error || {}).slice(0, 1000) + '\n');
        return 1;
      }
      return 0;
    }
    if (sub === 'cancel') {
      const id = requirePos(pos, 2, '<operationId>');
      const body = await callRpc('operation.cancel', withControl(flags, { id }), timeoutOf(flags));
      if (!body.ok) return outputFailure(body);
      if (isJson()) return outputJsonBody(body);
      print('已取消 operation ' + id);
      return 0;
    }
    throw new ArgError('用法：bridge operation await <id> [--timeout 60s] | operation cancel <id>');
  }
  return { cmdCooperate, cmdOperation };
}
