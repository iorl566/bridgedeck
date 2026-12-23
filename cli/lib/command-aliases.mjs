// cli/lib/command-aliases.mjs —— 0.7.1 对齐（C7）：CLI 命令别名（纯函数，便于单测）。
// 0.7.1 对齐：goto→navigate、eval/js→evaluate、scroll→scroll-to、wait→wait-for-element、
// back→navigate-back、forward→navigate-forward、tab ls/rm/switch→list/close/select。
// 只做命令/子命令名归一，不改参数；别名不进入 COMMAND_SPECS/冻结命令表（避免把 112 条命令面再膨胀）。
export const COMMAND_ALIASES = Object.freeze({
  goto: 'navigate',
  eval: 'evaluate',
  js: 'evaluate',
  scroll: 'scroll-to',
  wait: 'wait-for-element',
  back: 'navigate-back',
  forward: 'navigate-forward',
});

export const TAB_SUB_ALIASES = Object.freeze({
  ls: 'list',
  rm: 'close',
  switch: 'select',
});

/** 返回归一后的 pos 副本（不改入参）。 */
export function normalizeCommandAliases(pos) {
  const list = Array.isArray(pos) ? [...pos] : [];
  if (!list.length) return list;
  const command = String(list[0]);
  if (Object.prototype.hasOwnProperty.call(COMMAND_ALIASES, command)) list[0] = COMMAND_ALIASES[command];
  if (list[0] === 'tab' && list[1] && Object.prototype.hasOwnProperty.call(TAB_SUB_ALIASES, String(list[1]))) {
    list[1] = TAB_SUB_ALIASES[String(list[1])];
  }
  return list;
}

/** `bridge help <topic>` 也接受别名（如 help goto）。 */
export function normalizeHelpTopic(topic) {
  const text = String(topic == null ? '' : topic);
  return Object.prototype.hasOwnProperty.call(COMMAND_ALIASES, text) ? COMMAND_ALIASES[text] : text;
}
