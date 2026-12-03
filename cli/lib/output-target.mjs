// cli/lib/output-target.mjs —— --out 目标预校验与不覆盖落盘：在触达 daemon/采集前拒绝不可用路径。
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

/**
 * 不覆盖保存：先用 "wx" 独占创建目标文件占位，成功后再把内容写进这个 fd。
 * 不用 existsSync 再写（检查与写入之间有竞态，并发时会把别人刚建的文件覆盖）。exFAT/FAT32
 * 没有硬链接，Windows 上的 rename 也没有“目标已存在即失败”的统一语义，独占创建是这两类卷
 * 同样可用的原子占位方式：EEXIST 就报 E_EXISTS，绝不动已有文件。
 *
 * data：Buffer/string，或 (fd) => void 写入器（由调用方直接把内容写进这个 fd，适合流式拷贝）。
 * options.overwrite：true 时退回普通覆盖写（"w"），保留 --overwrite 语义。
 * options.label：错误消息里的对象名，默认“目标文件”（如 .meta.json 传“元数据文件”）。
 * options.makeError：自定义错误工厂（下载/视频要 BridgeError，extract 要 ArgError）。
 */
export function writeFileNoReplace(target, data, options = {}) {
  const file = path.resolve(process.cwd(), String(target));
  const overwrite = options.overwrite === true;
  let fd;
  try {
    fd = fs.openSync(file, overwrite ? 'w' : 'wx');
  } catch (error) {
    if (!overwrite && error && error.code === 'EEXIST') throw existsError(file, options);
    throw error;
  }
  try {
    if (typeof data === 'function') data(fd);
    else fs.writeFileSync(fd, data);
  } catch (error) {
    fs.closeSync(fd);
    // 独占创建出来的半截文件要删掉，否则下次会以“目标文件已存在”挡住重试。
    if (!overwrite) {
      try { fs.unlinkSync(file); } catch { /* 清理失败不掩盖原始错误 */ }
    }
    throw error;
  }
  fs.closeSync(fd);
  return file;
}

function existsError(file, options) {
  const message = (options.label || '目标文件') + '已存在：' + file + '（加 --overwrite 覆盖）';
  if (typeof options.makeError === 'function') return options.makeError(message);
  const error = new Error(message);
  error.code = 'E_EXISTS';
  return error;
}
