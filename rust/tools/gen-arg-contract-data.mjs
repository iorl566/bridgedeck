// 生成 `rust/bb-cli/src/arg-contract-data.json`：
// 把 Node CLI 的「目标命令参数契约」（cli/lib/command-specs.mjs）冻结成 Rust 侧只读数据。
//
// 数据内容：
// - 每个命令/子命令的 usage、位置参数 min/max/labels、位置参数类型、允许的 flag 及类型约束、
//   requires / exclusive 声明；
// - 无法用声明表达的 `checks`（JSON steps、controller 信息、会话 id、策略组合等）不序列化函数，
//   只输出稳定的规则标识（见 CUSTOM_CHECKS），由 Rust `arg_contract.rs` 逐条实现。
//
// 运行：
//   node rust/tools/gen-arg-contract-data.mjs
//   node rust/tools/gen-arg-contract-data.mjs --check   # 只校验生成结果是否与现有文件一致
//
// 不触达 daemon/浏览器，不读写用户目录：只 import 纯 JS 模块并写仓库内 JSON。
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { COMMAND_SPECS, GLOBAL_FLAGS } from '../../cli/lib/command-specs.mjs';
import { COMMAND_ALIASES, TAB_SUB_ALIASES } from '../../cli/lib/command-aliases.mjs';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..');
const OUT = path.join(ROOT, 'rust', 'bb-cli', 'src', 'arg-contract-data.json');
const FLAGS = JSON.parse(fs.readFileSync(path.join(ROOT, 'protocol', 'cli-flags.json'), 'utf8'));

// 自定义 checks 的规则标识。键为 `<命令>/<子命令>`；顺序即 Node `subSpec.checks` 的执行顺序。
// 这里只登记「Node 侧用函数表达」的检查；声明式检查（requires/exclusive/位置参数/取值类型）自动生成。
const CUSTOM_CHECKS = {
  'session/start': ['controller'],
  'session/prepare': ['request-id'],
  'session/claim': ['request-id'],
  'session/cancel': ['request-id'],
  'session/request': ['request-id'],
  'session/stop': ['session-stop'],
  'session/run-log': ['session-required'],
  'session/pause': ['session-required'],
  'session/resume': ['session-required'],
  'session/rebind': ['session-required', 'session-rebind-tab'],
  'session/control': ['session-required'],
  'session/claim-control': ['session-required'],
  'session/release-control': ['session-required', 'session-release-control-absent'],
  'session/handoff': ['session-handoff'],
  'tab/move': ['require-to-window'],
  'tab/policy': ['policy-at-least-one'],
  'plan/default': ['plan-sources', 'plan-steps'],
  'plan/step': ['step-method'],
  'plan/view': ['view-mode'],
  'step/default': ['step-method'],
  'view/default': ['view-mode'],
  'recipe/save': ['require-file'],
  'recipe/draft': ['recipe-draft'],
  'recipe/approve': ['human-gate'],
  'open/default': ['open-checks'],
  'extract/default': ['extract-default'],
  'extract/discover': ['extract-discover'],
  'extract/table': ['extract-table'],
  'extract/list': ['extract-list'],
  'wait-for-element/default': ['target-source', 'control-json'],
  'video/save': ['require-out'],
  'video/merge': ['require-out'],
  'video/split': ['require-out-dir'],
  'video/trim': ['require-out'],
  'longshot/recover': ['require-out'],
  'trace/summary': ['trace-file'],
  'trace/view': ['trace-file'],
  'debug/har-import': ['har-import'],
  'debug/har': ['require-output'],
  'debug/rule_add': ['rule-add'],
  'debug/rule_export': ['require-output'],
  'debug/rule_import': ['rule-import'],
  'debug/export': ['require-output'],
  'debug/archives': ['archives-dir'],
  'debug/archive': ['require-output'],
  'debug/query': ['debug-query'],
};

function fail(message) {
  throw new Error('gen-arg-contract-data: ' + message);
}

function trimString(value) {
  return typeof value === 'string' ? value : null;
}

/** 一个 flag 定义 → 只保留校验需要的字段（不带 desc，避免把帮助文本复制两份）。 */
function serializeFlag(name, definition) {
  if (!definition || typeof definition !== 'object') fail('flag ' + name + ' 缺少定义');
  const out = { name, kind: definition.kind || 'string' };
  for (const key of ['min', 'max', 'maxLength', 'minMs']) {
    if (definition[key] !== undefined) out[key] = definition[key];
  }
  if (definition.kind === 'enum') {
    if (!Array.isArray(definition.values) || !definition.values.length) fail('enum flag ' + name + ' 缺少 values');
    out.values = definition.values.map(String);
  }
  if (definition.kind === 'url') {
    out.schemes = (definition.schemes || ['http:', 'https:']).map(String);
  }
  if (definition.repeatable === true) out.repeatable = true;
  if (definition.maxItems !== undefined) out.maxItems = definition.maxItems;
  return out;
}

function serializePositionals(definition) {
  const def = definition || {};
  const min = def.min ?? 0;
  const max = def.max ?? min;
  return {
    min,
    max,
    labels: (def.labels || []).map(String),
    hint: trimString(def.hint),
    extraHint: trimString(def.extraHint),
  };
}

function serializeSub(command, subName, subSpec) {
  // Node `validateInvocation` 的 definitions = { ...spec.flags, ...subSpec.flags }；
  // allowed = GLOBAL_FLAGS ∪ spec.flags ∪ subSpec.flags。这里合并成一份有序列表。
  const spec = COMMAND_SPECS[command];
  const merged = { ...(spec.flags || {}), ...(subSpec.flags || {}) };
  const flags = Object.entries(merged).map(([name, definition]) => serializeFlag(name, definition));
  const positionals = serializePositionals(subSpec.positionals);
  const positionalsKinds = (subSpec.positionalKinds || []).map((rule) => ({
    index: rule.index,
    kind: rule.kind,
    label: rule.label || '<arg>',
  }));
  const offset = subSpec.posOffset !== undefined ? subSpec.posOffset : (subName === 'default' ? 1 : 2);
  const requires = (subSpec.requires || []).map((rule) => {
    if (typeof rule.when === 'function') fail(command + '/' + subName + ' 的 requires.when 尚未映射');
    return { flag: rule.flag, requires: (rule.requires || []).map(String), hint: trimString(rule.hint) };
  });
  const exclusive = (subSpec.exclusive || []).map((group) => ({
    flags: (group.flags || group || []).map(String),
    hint: trimString(group.hint),
  }));
  const checkKey = command + '/' + subName;
  const checks = CUSTOM_CHECKS[checkKey] || [];
  if ((subSpec.checks || []).length > 0 && checks.length === 0) {
    fail('子命令 ' + checkKey + ' 有自定义 checks 但没有登记规则标识');
  }
  if ((subSpec.checks || []).length === 0 && checks.length > 0) {
    fail('规则表登记了 ' + checkKey + '，但 Node 侧没有对应 checks');
  }
  return {
    aliases: (subSpec.aliases || []).map(String),
    usage: String(subSpec.usage || ('bridge ' + command)),
    offset,
    positionals,
    positionalKinds: positionalsKinds,
    flags,
    requires,
    exclusive,
    checks,
  };
}

function buildData() {
  // 生成器假设：spec 级 flags / defaultSub / 函数式 checks 目前不存在；出现就显式失败，避免静默漏校验。
  for (const [name, spec] of Object.entries(COMMAND_SPECS)) {
    if (spec.flags && Object.keys(spec.flags).length) fail('命令 ' + name + ' 出现了 spec 级 flags，需要扩展数据格式');
    if (spec.checks) fail('命令 ' + name + ' 出现了 spec 级 checks，需要扩展规则表');
    if (spec.defaultSub) fail('命令 ' + name + ' 出现了 defaultSub，需要扩展子命令解析');
    if (spec.subOf) {
      // extract 的 subOf 只做「已知子命令名 → 该子命令，其余 → default」；
      // 与通用解析（先查子命令/别名，再回退 default）等价。若将来语义变化，这里显式失败。
      if (name !== 'extract') fail('命令 ' + name + ' 出现了未知的 subOf 语义');
      const probe = ['list', 'table', 'discover'];
      for (const token of probe) {
        if (!spec.subs[token]) fail('extract 的 subOf 指向不存在的子命令 ' + token);
      }
    }
  }
  for (const key of Object.keys(CUSTOM_CHECKS)) {
    const [command, sub] = key.split('/');
    if (!COMMAND_SPECS[command] || !COMMAND_SPECS[command].subs[sub]) fail('规则表引用了不存在的子命令 ' + key);
  }
  for (const topic of Object.keys(COMMAND_SPECS)) {
    const spec = COMMAND_SPECS[topic];
    for (const subName of spec.order) {
      if (!spec.subs[subName]) fail('命令 ' + topic + ' 的 order 引用了不存在的子命令 ' + subName);
    }
    for (const subName of Object.keys(spec.subs)) {
      if (!spec.order.includes(subName)) fail('命令 ' + topic + ' 的子命令 ' + subName + ' 不在 order 中');
    }
  }

  const bools = new Set(FLAGS.bools || []);
  const values = new Set([...(FLAGS.values || []), 'session-id']);
  const commands = {};
  for (const topic of Object.keys(COMMAND_SPECS)) {
    const spec = COMMAND_SPECS[topic];
    const subs = {};
    for (const subName of spec.order) {
      const subSpec = spec.subs[subName];
      subs[subName] = serializeSub(topic, subName, subSpec);
      for (const flag of subs[subName].flags) {
        if (!bools.has(flag.name) && !values.has(flag.name)) {
          fail('flag --' + flag.name + ' 不在 protocol/cli-flags.json 的全局解析集合里，参数层到不了契约校验');
        }
      }
    }
    commands[topic] = { order: [...spec.order], subs };
  }
  return {
    schema: 'bridge.arg-contract/1',
    generator: 'rust/tools/gen-arg-contract-data.mjs',
    source: 'cli/lib/command-specs.mjs',
    globalFlags: [...GLOBAL_FLAGS],
    commandAliases: { ...COMMAND_ALIASES },
    tabSubAliases: { ...TAB_SUB_ALIASES },
    commands,
  };
}

const data = buildData();
const text = JSON.stringify(data, null, 2) + '\n';
if (process.argv.includes('--check')) {
  const current = fs.existsSync(OUT) ? fs.readFileSync(OUT, 'utf8') : '';
  if (current !== text) {
    console.error('arg-contract-data.json 与 Node 契约不一致；运行 node rust/tools/gen-arg-contract-data.mjs 重新生成');
    process.exit(1);
  }
  console.log('arg-contract-data.json 与 Node 契约一致');
} else {
  fs.writeFileSync(OUT, text, 'utf8');
  const subCount = Object.values(data.commands).reduce((sum, command) => sum + command.order.length, 0);
  const flagCount = Object.values(data.commands).reduce(
    (sum, command) => sum + command.order.reduce((inner, sub) => inner + command.subs[sub].flags.length, 0),
    0,
  );
  console.log(`arg-contract-data: commands=${Object.keys(data.commands).length}, subs=${subCount}, flag defs=${flagCount}, bytes=${text.length}`);
}
