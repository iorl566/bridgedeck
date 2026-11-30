// cli/lib/output-target.mjs —— --out 目标预校验：在触达 daemon/采集前拒绝不可用路径。
import fs from 'node:fs';
import path from 'node:path';
import { ArgError } from './args.mjs';

/**
 * 校验 --out 目标：
 * - 空路径、以分隔符结尾、已存在目录 → 拒绝；
 * - 父目录不存在或不是目录 → 拒绝；
 * - 已存在普通文件由调用方的 --overwrite 语义决定（这里不处理）。
 */
export function assertUsableOut(out, flag = '--out') {
  const text = out === undefined || out === null ? '' : String(out);
  if (!text.trim()) throw outError(flag + ' 需要非空路径');
  if (/[\\/]$/.test(text)) throw outError(flag + ' 不能以目录分隔符结尾：' + text);
  const target = path.resolve(process.cwd(), text);
  let stat = null;
  try { stat = fs.statSync(target); } catch { /* 不存在是正常情况 */ }
  if (stat && stat.isDirectory()) throw outError(flag + ' 指向目录，需要文件路径：' + text);
  const parent = path.dirname(target);
  let parentStat = null;
  try { parentStat = fs.statSync(parent); } catch { /* 下面统一报错 */ }
  if (!parentStat || !parentStat.isDirectory()) {
    throw outError(flag + ' 的父目录不存在或不是目录：' + parent);
  }
  return target;
}

function outError(message) {
  const error = new ArgError(message);
  error.code = 'E_BAD_ARG';
  error.hint = '换成已存在目录下的可写文件路径，或先创建父目录。';
  error.usage = '--out <path>';
  return error;
}
