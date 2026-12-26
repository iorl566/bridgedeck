// src/eval-main.js —— 页面主世界 evaluate 的注入函数（仅 Edge/Chrome 构建使用）。
// Firefox 构建会用零 eval 的 stub 替换本文件；Firefox Enhanced 的 evaluate 走 BiDi script.evaluate。
/** 注入函数：在主世界执行表达式（evaluate 命令）。 */
export function evalMainFunc(expression) {
  try {
    if (typeof expression !== 'string' || !expression.trim()) {
      return { ok: false, error: { code: 'E_BAD_ARG', message: 'expression 不能为空' } };
    }
    // 间接 eval 在页面主世界作用域执行，可访问页面的全局变量
    const value = (0, eval)(expression);
    if (value === undefined) {
      return { ok: true, value: null, note: '表达式结果为 undefined' };
    }
    const seen = new WeakSet();
    const json = JSON.stringify(value, (key, item) => {
      if (typeof item === 'bigint') return `${item}n`;
      if (typeof item === 'function') return undefined;
      if (typeof item === 'symbol') return undefined;
      if (item && typeof item === 'object') {
        if (seen.has(item)) return '[Circular]';
        seen.add(item);
      }
      return item;
    });
    if (json === undefined) {
      return { ok: true, value: null, note: '结果不可 JSON 序列化（function/symbol）' };
    }
    return { ok: true, value: JSON.parse(json) };
  } catch (error) {
    const firstLine = String((error && error.stack) || error).split('\n')[0];
    return { ok: false, error: { code: 'E_JS_ERROR', message: firstLine } };
  }
}
