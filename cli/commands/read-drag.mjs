// cli/commands/read-drag.mjs —— read/drag/wheel/blur（从 bridge 拆出）。
// read 人类可读表格默认 8KiB 上限（--full 取消 / --out 保存完整文本 / --json 完整）。
import { OUTPUT_LIMITS, capHumanText, formatBytesShort, humanBudget } from '../lib/output-budget.mjs';
import { assertUsableOut, writeFileNoReplace } from '../lib/output-target.mjs';

export function createReadDragCommands(ctx) {
  const { callRpc, withControl, timeoutOf, outputFailure, outputJsonBody, print, isJson, renderPageBody, renderTable, truncateText, resolveTarget, requirePos, targetOf, parseModifiers, parseDurationMs, intFlag, defaultInputMode, ArgError } = ctx;

function fieldFlags(field) {
    const flags = [];
    if (field.disabled) flags.push('disabled');
    if (field.readonly) flags.push('readonly');
    if (field.required) flags.push('required');
    if (field.checked === true) flags.push('checked');
    return flags.join(',');
  }
  
  function maskFieldValue(field) {
    if (field.type === 'password') return '********';
    if (Array.isArray(field.selectedOptions) && field.selectedOptions.length) {
      return field.selectedOptions.map((item) => item.label || item.value).join(' | ');
    }
    if (Array.isArray(field.files) && field.files.length) return field.files.join(' | ');
    return truncateText(String(field.value == null ? '' : field.value), 60);
  }
  
  
  
  
  
  async function cmdRead(flags, pos) {
    if (flags['closed-shadow-text'] !== undefined) {
      const body = await callRpc('shadow.read', withControl(flags, { text: String(flags['closed-shadow-text']) }), timeoutOf(flags));
      if (!body.ok) return outputFailure(body);
      if (isJson()) return outputJsonBody(body);
      print((body.result && body.result.matched) || '');
      return 0;
    }
    const params = withControl(flags, {});
 // --out 目标在触达 daemon 前本地校验（坏路径/目录直接报 E_BAD_ARG，不发 RPC）。
    const outTarget = flags.out !== undefined ? assertUsableOut(flags.out) : null;
 // 兼容参数 read --max-nodes / --max-bytes：真实进入 read 协议参数（daemon 侧按上限截断结果）。
    if (flags['max-nodes'] !== undefined) params.maxNodes = intFlag(flags, 'max-nodes', { min: 1 });
    if (flags['max-bytes'] !== undefined) params.maxBytes = intFlag(flags, 'max-bytes', { min: 1 });
    if (flags['expect-revision'] !== undefined) {
      const revision = Number(flags['expect-revision']);
      if (!Number.isInteger(revision) || revision < 0) throw new ArgError('--expect-revision 需要 ≥0 的整数（取自 observe/read 的 revision）');
      params.expectRevision = revision;
    }
    if (flags.all === true) {
      params.all = true;
    } else {
      const target = resolveTarget(flags, pos, 1, { required: false });
      if (target) Object.assign(params, target);
    }
    if (flags['fields-json'] !== undefined) {
      let fields;
      try {
        fields = JSON.parse(String(flags['fields-json']));
      } catch (error) {
        throw new ArgError('--fields-json 不是合法 JSON：' + error.message);
      }
      if (!Array.isArray(fields) || !fields.length) throw new ArgError('--fields-json 需要非空数组');
      const target = resolveTarget(flags, pos, 1, { required: true });
      params.fields = fields;
      Object.assign(params, target);
    }
    const body = await callRpc('read', params, timeoutOf(flags));
    if (!body.ok) return outputFailure(body);
    // --json 未配 --out：保持现有完整 JSON 输出（--max-nodes/--max-bytes 语义不变）。
    if (isJson() && outTarget === null) return outputJsonBody(body);
    const result = body.result || {};
    const fields = Array.isArray(result.fields) ? result.fields : [];
    const tableText = fields.length
      ? renderTable(
        ['ref', 'tag', 'type', 'name', 'value', 'flags'],
        fields.map((field) => [
          field.ref || '',
          field.tag || '',
          field.type || '',
          truncateText(field.name || '', 20),
          maskFieldValue(field),
          fieldFlags(field),
        ]),
      )
      : '(没有可读字段)';
    if (outTarget !== null) {
      // --out 把完整人类文本（不套 8KiB 上限）落盘，stdout 只打印保存路径/摘要。
      const content = tableText + '\n';
      const written = writeFileNoReplace(outTarget, content, {
        overwrite: flags.overwrite === true,
        makeError: (message) => new ArgError(message),
      });
      const omittedNodes = Number(result.omittedNodes) > 0 ? Number(result.omittedNodes) : 0;
      const receipt = {
        path: written,
        bytes: Buffer.byteLength(content, 'utf8'),
        rows: fields.length,
        truncated: result.truncated === true || omittedNodes > 0,
        ...(omittedNodes ? { omittedNodes } : {}),
      };
      if (isJson()) return outputJsonBody({ ok: true, result: receipt });
      print('完整读取结果已保存：' + written + '（' + receipt.rows + ' 行，' + formatBytesShort(receipt.bytes) + '）');
      if (receipt.truncated) {
        print('注意：daemon 已在返回前截断结果（--max-nodes/--max-bytes）；--out 只保存已返回字段。');
      }
      return 0;
    }
    // 人类可读表格默认 8KiB 上限；--full 取消上限（--max-bytes 等显式参数仍照旧透传）。
    const capped = capHumanText(
      tableText,
      humanBudget(flags, OUTPUT_LIMITS.readHumanBytes),
      {
        label: 'read 输出',
        hint: '用 --full 取消上限、--out <file> 保存完整表格，或 --json 取完整 JSON',
      },
    );
    print(capped.text);
    if (result.truncated === true || Number(result.omittedNodes) > 0) {
      print('注意：daemon 已按 --max-nodes/--max-bytes 截断结果（省略 ' + (Number(result.omittedNodes) || 0) + ' 个字段）；--json 可查看 limits/omittedNodes。');
    }
    return 0;
  }
  async function cmdDrag(flags, pos) {
    const imageCapture = flags.capture !== undefined;
    const from = pos && pos[1] ? requirePos(pos, 1, '<from>') : undefined;
    if (!imageCapture && !from) {
      throw new ArgError('drag 需要 <from>，或改用 --capture 配 --image-x/--image-y（视觉坐标拖拽）');
    }
    let params = withControl(flags, {});
    if (from) params.from = targetOf(from);
    if (flags.to !== undefined) params.to = targetOf(flags.to);
    if (flags.dx !== undefined) params.dx = Number(flags.dx);
    if (flags.dy !== undefined) params.dy = Number(flags.dy);
  
 // 视觉坐标拖拽：起点用截图里的像素坐标，位移也用图片像素（--image-dx/--image-dy）。
 // 换算成页面坐标由扩展侧完成（含滚动与缩放），模型只需要"看图 → 报坐标"。
    if (imageCapture) {
      if (flags['image-x'] === undefined || flags['image-y'] === undefined) {
        throw new ArgError('drag --capture 需要同时给 --image-x 与 --image-y');
      }
      params.capture = String(flags.capture);
      params.imageX = Number(flags['image-x']);
      params.imageY = Number(flags['image-y']);
      if (flags['image-dx'] !== undefined) params.imageDx = Number(flags['image-dx']);
      if (flags['image-dy'] !== undefined) params.imageDy = Number(flags['image-dy']);
    }
  
    const hasMove = flags.to !== undefined || flags.dx !== undefined || flags.dy !== undefined
      || flags['image-dx'] !== undefined || flags['image-dy'] !== undefined;
    if (!hasMove) {
      throw new ArgError('drag 需要 --to <ref|selector>、--dx/--dy，或 --image-dx/--image-dy');
    }
    if (flags.mode !== undefined) params.mode = String(flags.mode);
 // 兼容参数 drag --observation-id：显式观察基线（visual/untargeted 动作），并复用为 strict 策略的
 // observation 上下文（扩展 control.js 只认 params.observation）。
    if (flags['observation-id'] !== undefined) {
      const observationId = String(flags['observation-id']);
      params.observationId = observationId;
      if (params.observation === undefined) params.observation = observationId;
    }
 // 兼容参数 drag --button：left|middle|right，真实进入 drag 协议参数（扩展 trusted 路径按 button 分流）。
    if (flags.button !== undefined) {
      const button = String(flags.button).toLowerCase();
      if (!['left', 'middle', 'right'].includes(button)) {
        throw new ArgError('--button 只支持 left|middle|right，收到 "' + flags.button + '"');
      }
      params.button = button;
    }
    if (flags.modifiers !== undefined) params.modifiers = parseModifiers(flags.modifiers);
    if (flags.html5 === true) { params.html5 = true; params.trusted = true; }
    const steps = intFlag(flags, 'steps', { min: 2 });
    if (steps !== undefined) params.steps = steps;
    params.holdMs = parseDurationMs(flags.hold, 0);
    params.durationMs = parseDurationMs(flags.duration, 0);
    params = defaultInputMode(params, flags);
    if (flags.force === true) params.force = true;
    for (const key of ['from-offset-x', 'from-offset-y', 'to-offset-x', 'to-offset-y']) {
      if (flags[key] !== undefined) {
        const map = {
          'from-offset-x': 'fromOffsetX',
          'from-offset-y': 'fromOffsetY',
          'to-offset-x': 'toOffsetX',
          'to-offset-y': 'toOffsetY',
        };
        params[map[key]] = Number(flags[key]);
      }
    }
    const body = await callRpc('drag', params, timeoutOf(flags));
    return renderPageBody(body, (result) => {
      print('ok（' + (result.mode || 'hold') + '，' + (result.points || 0) + ' 个移动点）');
    });
  }
  
  async function cmdWheel(flags, pos) {
    const deltaY = intFlag(flags, 'delta-y', { min: -1000000 });
    const deltaX = intFlag(flags, 'delta-x', { min: -1000000 });
    if (deltaY === undefined && deltaX === undefined) throw new ArgError('wheel 需要 --delta-y 或 --delta-x');
    const params = withControl(flags, {});
    if (deltaY !== undefined) params.deltaY = deltaY;
    if (deltaX !== undefined) params.deltaX = deltaX;
    if (flags.trusted === true) params.trusted = true;
    const target = resolveTarget(flags, pos, 1, { required: false });
    if (target) Object.assign(params, target);
    const body = await callRpc('wheel', params, timeoutOf(flags));
    return renderPageBody(body, (result) => {
      print('scrollY=' + (result.scrollY || 0) + (result.synthetic ? '（合成事件未触发页面滚动，已退化为 scrollBy）' : ''));
    });
  }
  
  async function cmdBlur(flags, pos) {
    const params = withControl(flags, {});
    const target = resolveTarget(flags, pos, 1, { required: false });
    if (target) Object.assign(params, target);
    const body = await callRpc('blur', params, timeoutOf(flags));
    return renderPageBody(body, () => print('ok'));
  }
  return { cmdRead, cmdDrag, cmdWheel, cmdBlur };
}
