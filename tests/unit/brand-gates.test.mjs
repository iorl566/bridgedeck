// tests/unit/brand-gates.test.mjs —— 命名/仓库卫生门禁自测：当前仓库干净，且能抓到植入的违规项。
// 注意：本文件不出现被禁名称字面量，词条用拼接构造，避免门禁自命中。
import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { classify, readGitIndex } from '../../tools/repo-clean.mjs';
import { scanBrandText, scanTrackedBrands } from '../../tools/lib/brand-scan.mjs';
import { scanProductNames } from '../../tools/product-name-check.mjs';
import { scanVendorLeaks } from '../../tools/check-vendor-leak.mjs';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const REF_TERM = ['BS', 'K'].join('');
const REF_TERM_2 = ['Browser', 'Skill'].join('');
const THIRD_TERM = ['Shoe', 'lace'].join('');
const THIRD_TERM_2 = ['Prose', 'Mirror'].join('');
const SNAPSHOT_PATH = ['protocol/', 'internal-', 'snap', '/meta.json'].join('');

test('命名门禁：当前仓库跟踪文本 0 命中（参考/对照实现 + 第三方产品名）', () => {
  const result = scanProductNames(ROOT);
  assert.ok(result.files > 1500, '扫描文件数异常：' + result.files);
  assert.equal(result.hits.length, 0, '存在命名命中：' + JSON.stringify(result.hits.slice(0, 5)));
  assert.equal(scanVendorLeaks(ROOT).hits.length, 0, '参考/对照实现名称仍有残余');
  const refs = scanTrackedBrands(ROOT, { groups: ['reference'] });
  assert.equal(refs.hits.length, 0, 'reference 组残余：' + JSON.stringify(refs.hits.slice(0, 5)));
});

test('命名门禁：能抓到植入的参考/第三方名称，且分组/跳过 translation 生效', () => {
  const refText = '对齐 ' + REF_TERM + ' 基线，并参考 ' + REF_TERM_2 + ' 的实现';
  const refHits = scanBrandText(refText, { groups: ['reference'] });
  assert.ok(refHits.some((hit) => hit.term === REF_TERM), '未抓到参考/对照名称');
  assert.ok(refHits.some((hit) => hit.term === REF_TERM_2), '未抓到参考/对照名称（变体）');
  assert.equal(scanBrandText(refText, { groups: ['thirdParty'] }).length, 0, '参考词不应进第三方组');

  const thirdText = '目标控件类名 ' + THIRD_TERM + '，占位节点 ' + THIRD_TERM_2;
  const thirdHits = scanBrandText(thirdText, { groups: ['thirdParty'], file: 'tests/x.js' });
  assert.ok(thirdHits.some((hit) => hit.term === THIRD_TERM));
  assert.ok(thirdHits.some((hit) => hit.term === THIRD_TERM_2));
  // translation/ 跳过第三方产品词组（多语言词条可能天然含同名普通词）
  assert.equal(scanBrandText(thirdText, { groups: ['thirdParty'], file: 'translation/zh.json', skipThirdParty: true }).length, 0);
  // 普通英文单词不算命中（词边界）
  assert.equal(scanBrandText('a clean slate and reactive value', { groups: ['thirdParty'] }).length, 0);
});

test('内部引用门禁：能抓到过程引用与内部任务编号，不误伤数值与文本对齐', () => {
  const processTexts = [
    ['0.7', '.1 ', '对齐'].join(''),
    ['兼容', '目标'].join(''),
    ['对齐', ' 0.6 ', '基线'].join(''),
    ['F2', '2：'].join(''),
    ['A#', '8：'].join(''),
    ['M', '6-P0'].join(''),
    ['site ', 'S7'].join(''),
    ['0.4', ' 基线'].join(''),
  ];
  for (const text of processTexts) {
    assert.ok(scanBrandText(text, { groups: ['process'] }).length > 0, '未抓到内部引用：' + text);
  }
  assert.ok(scanBrandText(['兼容', '基线'].join(''), { groups: ['process'], skipThirdParty: true }).length > 0, 'process 组不应被 skipThirdParty 跳过');
  const clean = 'opacity 0.7; timeout 0.6s; text-align: left; 右对齐; 基线快照';
  assert.equal(scanBrandText(clean, { groups: ['process'] }).length, 0, '普通数值/文本对齐不应误伤：' + clean);
});

test('内容门禁：拦截旧版本记录/对比口径类过程用语，不误伤常规技术用词', () => {
  const processTexts = [
    ['竞', '品'].join(''),
    ['对', '标'].join(''),
    ['参考', '镜像'].join(''),
    ['内部', '资料'].join(''),
    ['内部', '基准'].join(''),
    ['迁移', '镜像'].join(''),
    ['REMAINING', '-GAPS'].join(''),
    ['extension', '-mirror'].join(''),
  ];
  for (const text of processTexts) {
    assert.ok(scanBrandText(text, { groups: ['process'] }).length > 0, '未抓到过程用语：' + text);
  }
  const clean = '第三方依赖；内部网站；对齐文本；基线快照；迁移说明';
  assert.equal(scanBrandText(clean, { groups: ['process'] }).length, 0, '常规技术用词不应误伤：' + clean);
});

test('仓库卫生：内部文档/未引用资产/协议快照/旧单文件工具命中，白名单资产放行', () => {
  const hit = (file) => classify([file]).map((item) => item.rule);
  assert.ok(hit('docs/PERF-NOTES.md').includes('doc-internal'), '内部性能文档未被拦截');
  assert.ok(hit('docs/BENCHMARKS.md').includes('doc-internal'));
  assert.ok(hit('docs/OVERLAY-UI-REDESIGN.md').includes('doc-internal'));
  assert.ok(hit(['docs/', ['B', 'S', 'K'].join(''), '-VS-X.md'].join('')).includes('doc-internal'));
  assert.ok(hit('docs/assets/old-shot.png').includes('doc-assets'), '未引用图未被拦截');
  assert.ok(hit(SNAPSHOT_PATH).includes('protocol-snapshot'), '内部协议快照未被拦截');
  assert.ok(hit('tools/package-rust.mjs').includes('legacy-rust-pkg'), '旧单文件打包工具未被拦截');
  assert.ok(hit('reports/a.json').includes('reports'));
  assert.deepEqual(classify(['docs/assets/readme-banner.png', 'docs/assets/demo.gif', 'docs/assets/bridge-icon.png', 'docs/assets/trace-viewer.png']), [], '白名单资产不应被拦截');
});

test('仓库卫生：当前 Git 跟踪路径 0 命中', () => {
  const index = readGitIndex(ROOT);
  assert.ok(index && index.count > 1500, '读取 Git index 失败：' + JSON.stringify(index && index.count));
  const hits = classify(index.paths);
  assert.deepEqual(hits, [], '存在应移除的跟踪路径：' + JSON.stringify(hits.slice(0, 5)));
});
