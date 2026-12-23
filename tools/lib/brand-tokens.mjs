// tools/lib/brand-tokens.mjs —— 仓库命名与内部引用门禁的单一词表（base64 存储，避免门禁源码自身出现被禁内容）。
// 由 tools/product-name-check.mjs、tools/check-vendor-leak.mjs、tools/release-brand-scan.mjs 共用。
// 组说明：reference = 内部对照名称；thirdParty = 第三方产品/框架/公司名称；
// process = 外部基线/对齐口径、内部任务编号与过程用语（patterns 为正则，大小写敏感）。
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
  '56ue5ZOB',
  '5a+55qCH',
  '5Y+C6ICD6ZWc5YOP',
  '5YaF6YOo5Z+65YeG',
  '5YaF6YOo6LWE5paZ',
  '5YaF6YOo5Y+C6ICD',
  '5YaF6YOo56CU56m2',
  '5YaF6YOo6aqM6K+B',
  '5peg5YWz5YaF5a65',
  '6L+B56e76ZWc5YOP',
  'UkVNQUlOSU5HLUdBUFM=',
  'ZXh0ZW5zaW9uLW1pcnJvcg==',
]);

// 提交信息专用（case-sensitive）与提交者身份专用（AI 工具名）；仅 tools/commit-msg-check.mjs 使用。
export const COMMIT_EXTRA_PATTERNS_B64 = Object.freeze([
  '56ys5LiJ5pa5',
  '56ue5ZOB',
  '5a+55qCH',
  '5Y+C6ICD6ZWc5YOP',
  '5YaF6YOo',
  '5peg5YWz5YaF5a65',
  '6Zeo56aB',
  '6L+H56iL5byV55So',
  '5pS25Y+j',
  '56Gs6Zeo',
  '5a+56b2Q',
  '5Z+657q/',
  '5YW85a6555uu5qCH',
  '5YW85a655Z+657q/',
  '5a+554Wn5Z+657q/',
  'V0FMIGZhaWw=',
  '6LaF6Zeo',
  '5rOi5qyh',
  '5om55qyh',
  '55+t56iz',
  '6ZW/56iz',
  '5Zue5b2S5riF5Y2V',
  '5Y+w6LSm',
  '6K+E5a6h',
  '5ZC45pS2',
  '6K+E5rWL',
  'XGJSdXN0XGI=',
  'cm91bmRccypcZCs=',
  '56ysW+S4gOS6jOS4ieWbm+S6lOWFreS4g+WFq+S5neWNgV0rKD865om5fOazonzova4p',
  'XGJEXGR7MSwyfVxi',
  'XGJCXGR7MSwyfVxi',
  'XGJQWzAtMl1cYg==',
  'XGJSKD86WzYtOV18MVxkfDJbMC00XSlbYS16XT9cYg==',
  'XGJGKD86MVswLTldfDJbMC05XSlcYg==',
  'XGJpbnRlcm5hbFxi',
  'XGJwYXJpdHlcYg==',
  'XGJiYXNlbGluZVxi',
  'XGJjb21wZXRpdGl2ZVxi',
  'XGJjb21wZXRpdG9yXGI=',
  'XGJjb21wYXIoPzplfGlzb258aW5nKVxi',
  'XGJic2tPbmx5XGI=',
  'XGJoYXJkIGdhdGVzP1xi',
  'dmVuZG9yLWxlYWs=',
  'Q28tYXV0aG9yZWQtYnk6LiooPzpDbGF1ZGV8QW50aHJvcGljfE9wZW5BSXxDb3BpbG90fEN1cnNvcnxDb2RleHxDaGF0R1BUfEdlbWluaXxEZXZpbnxXaW5kc3VyZik=',
  '5pyq5Y+R5biD',
  '5bCa5pyq5a6M5oiQ',
  'UkVNQUlOSU5HLUdBUFM=',
  'ZXh0ZW5zaW9uLW1pcnJvcg==',
]);

export const IDENTITY_PATTERNS_B64 = Object.freeze([
  'Q2xhdWRl',
  'QW50aHJvcGlj',
  'T3BlbkFJ',
  'Q29waWxvdA==',
  'Q3Vyc29y',
  'Q29kZXg=',
  'Q2hhdEdQVA==',
  'R2VtaW5p',
  'RGV2aW4=',
  'V2luZHN1cmY=',
]);

const decode = (value) => Buffer.from(value, 'base64').toString('utf8');

/** 解码后的词表（顺序与 BRAND_TOKENS_B64 一致）。 */
export const BRAND_TERMS = Object.freeze({
  reference: Object.freeze(BRAND_TOKENS_B64.reference.map(decode)),
  thirdParty: Object.freeze(BRAND_TOKENS_B64.thirdParty.map(decode)),
});

/** 解码后的内部引用正则（process 组）。 */
export const BRAND_PATTERNS = Object.freeze(BRAND_PATTERNS_B64.map(decode));

/** 提交信息专用正则（大小写敏感）。 */
export const COMMIT_EXTRA_PATTERNS = Object.freeze(COMMIT_EXTRA_PATTERNS_B64.map(decode));

/** 提交者身份专用正则（大小写不敏感；用于作者/提交者与 Co-authored-by 身份）。 */
export const IDENTITY_PATTERNS = Object.freeze(IDENTITY_PATTERNS_B64.map(decode));

const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** 词 → 匹配规则：ASCII 词按词边界、大小写不敏感；中文词按子串。 */
export function brandMatcher(term) {
  const escaped = escapeRegExp(term);
  if (/^[\x20-\x7E]+$/.test(term)) return new RegExp('(?<![A-Za-z0-9_])' + escaped + '(?![A-Za-z0-9_])', 'i');
  return new RegExp(escaped, 'i');
}
