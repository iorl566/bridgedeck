// tools/lib/brand-tokens.mjs —— 仓库命名与内部引用门禁的单一词表（base64 存储，避免门禁源码自身出现被禁内容）。
// 由 tools/product-name-check.mjs、tools/check-vendor-leak.mjs、tools/release-brand-scan.mjs 共用。
// 组说明：reference = 内部对照名称；thirdParty = 第三方产品/框架/公司名称；
// process = 过程引用与内部任务编号（patterns 为正则，大小写敏感）。
export const BRAND_TOKENS_B64 = Object.freeze({
  reference: Object.freeze([
    'QlNL',
    'QnJvd3NlclNraWxs',
    'YnJvd3NlcnNraWxs',
    'YnJvd3Nlci1za2lsbA==',
    'YnJvd3Nlcl9za2lsbA==',
    'YnNrMC42',
    'VGVuY2VudA==',
    '6IW+6K6v',
    '5Y+C6ICD5a6e546w',
    '5LiK5ri45a6e546w',
  ]),
  thirdParty: Object.freeze([
    'U2hvZWxhY2U=',
    'RHJhZnQuanM=',
    'RHJhZnRqcw==',
    'RWxlbWVudCBQbHVz',
    'RWxlbWVudCBVSQ==',
    'YW50ZA==',
    'RHJ1cGFs',
    'RmFjZWJvb2s=',
    'UHJvc2VNaXJyb3I=',
    'UGxheXdyaWdodA==',
    'U2VsZW5pdW0=',
    'UHVwcGV0ZWVy',
    'UXVpbGw=',
    'Q0tFZGl0b3I=',
    'TW9uYWNv',
    'Q29kZU1pcnJvcg==',
    'QW50IERlc2lnbg==',
    'VGFpbHdpbmQ=',
  ]),
});

export const BRAND_PATTERNS_B64 = Object.freeze([
  'MFwuN1wuMQ==',
  'MFwuN1wuMA==',
  'MFwuNlwuMA==',
  'MFwuNVwuMA==',
  'MFwuN1xzKuWvuem9kA==',
  '5a+56b2QXHMqMFwuNw==',
  'MFwuNlxzKuWvuem9kA==',
  '5a+56b2QXHMqMFwuNg==',
  '5a+56b2QXHMqMFwuNQ==',
  'MFwuN1xzKuWfuue6vw==',
  'MFwuNlxzKuWfuue6vw==',
  'MFwuNFxzKuWfuue6vw==',
  '5a+56b2QXHMqMFwuNA==',
  '5YW85a6555uu5qCH',
  '5YW85a655Z+657q/',
  '5a+56b2Q5Z+657q/',
  '5a+554Wn5Z+657q/',
  'XGJGKD86MTR8MTV8MTZ8MTd8MTl8MjF8MjJ8MjN8MjQpXGI=',
  'XGJBI1xkK1thLXpdP1xi',
  'XGJCI1xkK1xi',
  'XGJDI1xkK1xi',
  'XGJEI1xkK1xi',
  'XGJNNi1QXGQrXGI=',
  'XGJNNlwuXGQrXGI=',
  'XGJNNi1jYW5jZWxcYg==',
  'XGJNNlxzKuefqemYtVxi',
  'XGJXNC1bQS1aXVxi',
  'XGJXUDAoPzpcLlxkKyk/XGI=',
  'XGJQaGFzZVxzKlxkK1xi',
  'XGJHMC0yXGI=',
  'XGJzaXRlXHMrU1xkK1xi',
  'XGJnbG9iYWxccytBXGQrXGI=',
  'IzkxM1xi',
  'XGJSKD86Nnw3fDh8OXwxXGR8MlswLTRdKVthLXpdPyg/PVvvvJo6L1xz77yM44CCXSk=',
]);

const decode = (value) => Buffer.from(value, 'base64').toString('utf8');

/** 解码后的词表（顺序与 BRAND_TOKENS_B64 一致）。 */
export const BRAND_TERMS = Object.freeze({
  reference: Object.freeze(BRAND_TOKENS_B64.reference.map(decode)),
  thirdParty: Object.freeze(BRAND_TOKENS_B64.thirdParty.map(decode)),
});

/** 解码后的内部引用正则（process 组）。 */
export const BRAND_PATTERNS = Object.freeze(BRAND_PATTERNS_B64.map(decode));

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** 词 → 匹配规则：ASCII 词按词边界、大小写不敏感；中文词按子串。 */
export function brandMatcher(term) {
  const escaped = escapeRegExp(term);
  if (/^[\x20-\x7E]+$/.test(term)) return new RegExp('(?<![A-Za-z0-9_])' + escaped + '(?![A-Za-z0-9_])', 'i');
  return new RegExp(escaped, 'i');
}
