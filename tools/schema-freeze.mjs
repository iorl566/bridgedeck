// tools/schema-freeze.mjs —— 冻结各方法的**参数 schema**（尤其 `required`）。
//
// 为什么需要：`protocol/methods.json` 只有方法名/归属/效果元数据，**没有参数 schema**。
// Rust daemon 转发前要按 Node 的顺序校验必填参数（缺 `url` 先报 `E_BAD_ARG`，而不是
// `E_NO_SESSION`/`E_NO_BROWSER`），否则客户端的重试/告警策略会跟着错。
//
// 单一源：`lib/schemas.mjs` 的 `METHOD_SCHEMAS`（Node daemon 校验用的同一张表）。
//
// 用法：
//   node tools/schema-freeze.mjs            # 生成 protocol/schemas.json
//   node tools/schema-freeze.mjs --check    # 漂移门禁

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..');
const OUT = path.join(ROOT, 'protocol', 'schemas.json');
const check = process.argv.includes('--check');

const { METHOD_SCHEMAS } = await import(pathToFileURL(path.join(ROOT, 'lib', 'schemas.mjs')).href);

/** 只冻结 Rust 侧需要的形状：required + 每个属性的类型/枚举/上下限。 */
function compact(schema) {
  if (!schema || typeof schema !== 'object') return null;
  const out = { required: Array.isArray(schema.required) ? [...schema.required].sort() : [] };
  const properties = schema.properties || {};
  const fields = {};
  for (const name of Object.keys(properties).sort()) {
    const property = properties[name] || {};
    const field = {};
    if (property.type) field.type = property.type;
    if (property.enum) field.enum = property.enum;
    if (property.minimum !== undefined) field.minimum = property.minimum;
    if (property.maximum !== undefined) field.maximum = property.maximum;
    fields[name] = field;
  }
  out.properties = fields;
  return out;
}

const methods = {};
for (const name of Object.keys(METHOD_SCHEMAS).sort()) {
  methods[name] = compact(METHOD_SCHEMAS[name]);
}

const payload = {
  schema: 'bridge.method-schemas/1',
  generator: 'tools/schema-freeze.mjs',
  source: ['lib/schemas.mjs'],
  counts: {
    methods: Object.keys(methods).length,
    withRequired: Object.values(methods).filter((entry) => entry && entry.required.length > 0).length,
  },
  methods,
};
payload.hash = createHash('sha256').update(JSON.stringify(methods)).digest('hex');

const text = JSON.stringify(payload, null, 2) + '\n';
if (check) {
  if (!fs.existsSync(OUT)) {
    console.error(`schema-freeze --check: 缺 ${path.relative(ROOT, OUT)}`);
    process.exit(1);
  }
  if (fs.readFileSync(OUT, 'utf8') === text) {
    console.log(`schema-freeze --check: OK  methods=${payload.counts.methods} withRequired=${payload.counts.withRequired} hash=${payload.hash.slice(0, 16)}…`);
    process.exit(0);
  }
  console.error('schema-freeze --check: DRIFT（先跑 node tools/schema-freeze.mjs）');
  process.exit(1);
}
fs.writeFileSync(OUT, text, 'utf8');
console.log(`schema-freeze: 写入 ${path.relative(ROOT, OUT)}（${Buffer.byteLength(text)} 字节）`);
console.log(`schema-freeze: methods=${payload.counts.methods} withRequired=${payload.counts.withRequired} hash=${payload.hash.slice(0, 16)}…`);
