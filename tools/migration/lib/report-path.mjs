// tools/migration/lib/report-path.mjs —— 统一处理"报告写到哪里"。
//
// 背景（round 31 发现的系统性问题）：门禁会用**并行负载**重跑 warm/startup/mcp-bench，
// 如果这些脚本总是写同一个 canonical 报告，门禁一跑就把"无负载基线"覆盖成"负载下数字"，
// 之后引用成绩单就会引用错的数。
//
// 约定：所有基准脚本支持 `--out=<相对仓库根的路径>`；门禁步骤必须传 --out 写到
// `reports/gate/` 下，canonical 报告（`reports/phase*/`）只由**单独运行**产生。

import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..', '..');

/**
 * 从 argv 取 `--out=<path>`；没给则返回 defaultRel。
 * 相对路径按仓库根解析；绝对路径原样使用。
 */
export function reportPath(defaultRel, argv = process.argv.slice(2)) {
  const flag = argv.find((item) => item.startsWith('--out='));
  if (!flag) return path.join(ROOT, defaultRel);
  const value = flag.slice('--out='.length);
  return path.isAbsolute(value) ? value : path.join(ROOT, value);
}
