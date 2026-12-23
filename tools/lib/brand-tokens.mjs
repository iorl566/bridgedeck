// tools/lib/brand-tokens.mjs —— 品牌/第三方名称门禁的单一词表（base64 存储，避免门禁源码自身出现被禁名称）。
// 由 tools/product-name-check.mjs、tools/check-vendor-leak.mjs、tools/release-brand-scan.mjs 共用。
// 组说明：reference = 参考/对照实现名称与内部指代；third-party = 第三方产品/框架/公司名称。
export const BRAND_TOKENS_B64 = Object.freeze({
  reference: Object.freeze([
    'QlNL', // 3 bytes
    'QnJvd3NlclNraWxs', // 12 bytes
    'YnJvd3NlcnNraWxs', // 12 bytes
    'YnJvd3Nlci1za2lsbA==', // 13 bytes
    'YnJvd3Nlcl9za2lsbA==', // 13 bytes
    'YnNrMC42', // 6 bytes
    'VGVuY2VudA==', // 7 bytes
    '6IW+6K6v', // 6 bytes
    '5Y+C6ICD5a6e546w', // 12 bytes
    '5LiK5ri45a6e546w', // 12 bytes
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

const decode = (value) => Buffer.from(value, 'base64').toString('utf8');

/** 解码后的词表（顺序与 BRAND_TOKENS_B64 一致）。 */
export const BRAND_TERMS = Object.freeze({
  reference: Object.freeze(BRAND_TOKENS_B64.reference.map(decode)),
  thirdParty: Object.freeze(BRAND_TOKENS_B64.thirdParty.map(decode)),
});

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** 词 → 匹配规则：ASCII 词按词边界、大小写不敏感；中文词按子串。 */
export function brandMatcher(term) {
  const escaped = escapeRegExp(term);
  if (/^[\x20-\x7E]+$/.test(term)) return new RegExp('(?<![A-Za-z0-9_])' + escaped + '(?![A-Za-z0-9_])', 'i');
  return new RegExp(escaped, 'i');
}
