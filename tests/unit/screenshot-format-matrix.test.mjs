// tests/unit/screenshot-format-matrix.test.mjs
// M3-shot 行为矩阵：截图 format/quality 必须被 viewport / region / element / 分块整页四个分支共同消费。
//
// 口径：
// * format 取 png|jpeg|webp；非法 format 在触达浏览器前就 E_BAD_ARG；
// * quality 只在 jpeg/webp 下生效（CDP 用 1..100，Canvas 用 0..1）；png + quality 忽略且不报错；
// * 结果里的 format 以实际 dataUrl MIME 为准（分块/回退路径可能降级，不能照抄请求参数）；
// * CLI screenshot 必须把 --quality 透传成 params.quality（1..100）。
//
// 假环境只提供 chrome/CDP/Canvas/图片解码替身，业务分支全部由真实的
// extension/src/screenshot.js 与 cli/commands/page.mjs 执行；不起真浏览器。
import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..', '..');
const read = (relative) => fs.readFileSync(path.join(ROOT, relative), 'utf8');

// ---------------------------------------------------------------------------
// 假浏览器环境
// ---------------------------------------------------------------------------
function fakePngBase64(width, height) {
  const bytes = Buffer.alloc(32);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(bytes, 0);
  bytes.writeUInt32BE(Math.max(1, Math.round(width)), 16);
  bytes.writeUInt32BE(Math.max(1, Math.round(height)), 20);
  return bytes.toString('base64');
}

class FakeBlob {
  constructor(bytes, type = 'image/png') {
    this._bytes = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    this.type = type;
    this.size = this._bytes.length;
  }
  async arrayBuffer() {
    return this._bytes.buffer.slice(this._bytes.byteOffset, this._bytes.byteOffset + this._bytes.byteLength);
  }
}

const listener = () => ({ addListener() {}, removeListener() {} });

const world = {
  metrics: { scrollWidth: 800, scrollHeight: 600, innerWidth: 800, innerHeight: 600, dpr: 1, scrollX: 0, scrollY: 0, fixedBands: [] },
  pageResponses: {},
  captureCalls: [], // 每次 Page.captureScreenshot 的 params（深拷贝）
  blobCalls: [], // OffscreenCanvas.convertToBlob 的 options
  bitmapSize: { width: 800, height: 600 },
};

function resetWorld(options = {}) {
  world.metrics = {
    scrollWidth: 800,
    scrollHeight: 600,
    innerWidth: 800,
    innerHeight: 600,
    dpr: 1,
    scrollX: 0,
    scrollY: 0,
    fixedBands: [],
    ...(options.metrics || {}),
  };
  world.pageResponses = options.pageResponses || {};
  world.captureCalls = [];
  world.blobCalls = [];
  world.bitmapSize = options.bitmapSize || { width: 800, height: 600 };
}

function pageResponse(name, args) {
  if (name === 'page-metrics') {
    return { url: 'https://fake.test/doc', title: 'fake', scrollX: 0, scrollY: 0, ...world.metrics };
  }
  if (name === 'scroll-to-y') return { scrollY: Number(args && args.y) || 0 };
  const response = world.pageResponses[name];
  return response === undefined ? {} : response;
}

class FakeCanvasContext {
  constructor() {
    this.fillStyle = '#ffffff';
  }
  fillRect() {}
  drawImage() {}
}

class FakeOffscreenCanvas {
  constructor(width, height) {
    this.width = Math.max(1, Math.round(width));
    this.height = Math.max(1, Math.round(height));
  }
  getContext() {
    return new FakeCanvasContext();
  }
  async convertToBlob(options = {}) {
    world.blobCalls.push({ ...options });
    return new FakeBlob(Buffer.from('encoded-' + String(options.type || '')), options.type);
  }
}

const chromeStub = {
  runtime: { getManifest: () => ({ version: 'test' }), lastError: null, getURL: (p) => 'chrome-extension://test/' + p },
  tabs: {
    get: async (tabId) => ({ id: tabId, windowId: 1, url: 'https://fake.test/doc', pendingUrl: '', active: true }),
    query: async () => [],
    captureVisibleTab: async () => 'data:image/png;base64,' + fakePngBase64(800, 600),
    update: async () => ({}),
    onRemoved: listener(),
    onUpdated: listener(),
    onCreated: listener(),
    onActivated: listener(),
    onDetached: listener(),
    onAttached: listener(),
  },
  windows: {
    get: async (windowId) => ({ id: windowId, type: 'normal', state: 'normal' }),
    getLastFocused: async () => ({ id: 1 }),
    update: async () => ({}),
    getAll: async () => [],
  },
  debugger: {
    attach: async () => {},
    detach: async () => {},
    onEvent: listener(),
    onDetach: listener(),
    sendCommand: async (_target, method, params) => {
      if (method === 'Page.captureScreenshot') {
        const captured = params ? JSON.parse(JSON.stringify(params)) : {};
        world.captureCalls.push(captured);
        // 按请求格式回包：png 用可解析 IHDR；jpeg/webp 只需能被图片解码替身接住。
        if (captured.format === 'png') {
          const width = captured.clip ? captured.clip.width : world.metrics.innerWidth;
          const height = captured.clip ? captured.clip.height : world.metrics.innerHeight;
          return { data: fakePngBase64(width, height) };
        }
        return { data: Buffer.from('fake-' + captured.format).toString('base64') };
      }
      if (method === 'Emulation.setFocusEmulationEnabled') return {};
      return {};
    },
  },
  scripting: {
    executeScript: async (injection) => {
      const args = injection && Array.isArray(injection.args) ? injection.args : [];
      if (args.length) return [{ result: { ok: true, result: pageResponse(args[0], args[1]) } }];
      return [];
    },
  },
  storage: {
    local: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    session: { get: async () => ({}), set: async () => {}, remove: async () => {} },
    onChanged: listener(),
  },
  alarms: { create: async () => {}, onAlarm: listener() },
  permissions: { contains: async () => true },
  webNavigation: { onCommitted: listener() },
  offscreen: { hasDocument: async () => false, createDocument: async () => {} },
};

globalThis.chrome = chromeStub;
globalThis.OffscreenCanvas = FakeOffscreenCanvas;
globalThis.createImageBitmap = async () => ({
  width: world.bitmapSize.width,
  height: world.bitmapSize.height,
  close() {},
});
globalThis.fetch = async (url) => {
  const text = String(url);
  const comma = text.indexOf(',');
  const bytes = comma >= 0 ? Buffer.from(text.slice(comma + 1), 'base64') : Buffer.alloc(0);
  return { blob: async () => new FakeBlob(bytes) };
};

// 静音运行时日志，避免行为用例刷屏。
const runtimeLogs = [];
const originalLog = console.log;
const originalWarn = console.warn;
console.log = (...args) => { runtimeLogs.push(args.map(String).join(' ')); };
console.warn = (...args) => { runtimeLogs.push(args.map(String).join(' ')); };

const { takeScreenshot } = await import('../../extension/src/screenshot.js');
const { createPageCommand } = await import('../../cli/commands/page.mjs');
const { ArgError } = await import('../../cli/lib/args.mjs');

test.after(() => {
  console.log = originalLog;
  console.warn = originalWarn;
});

// ---------------------------------------------------------------------------
// 1) 行为：viewport 分支直接给 Page.captureScreenshot 传 format/quality
// ---------------------------------------------------------------------------
test('viewport 分支：png/jpeg/webp 都透传 format，quality 只在 jpeg/webp 生效', async () => {
  for (const format of ['png', 'jpeg', 'webp']) {
    resetWorld();
    const result = await takeScreenshot({ tabId: 1, format, quality: 42 });
    assert.equal(world.captureCalls.length, 1, format + ' 应恰好调用一次 Page.captureScreenshot');
    const captured = world.captureCalls[0];
    assert.equal(captured.format, format, 'CDP 必须收到请求的 format：' + format);
    assert.equal(result.format, format, '结果 format 必须如实反映编码格式');
    assert.ok(
      String(result.dataUrl).startsWith('data:image/' + format + ';base64,'),
      format + ' 的 dataUrl MIME 不对：' + String(result.dataUrl).slice(0, 32),
    );
    assert.ok(result.width > 0 && result.height > 0, format + ' 必须带宽高');
    if (format === 'png') {
      assert.equal('quality' in captured, false, 'png 分支不得把 quality 传给 CDP');
    } else {
      assert.equal(captured.quality, 42, format + ' 分支必须把 quality 传给 CDP');
    }
  }
});

test('viewport 分支：png + quality 不报错、quality 被忽略', async () => {
  resetWorld();
  const result = await takeScreenshot({ tabId: 1, format: 'png', quality: 1 });
  assert.equal(result.format, 'png');
  assert.equal('quality' in world.captureCalls[0], false);
  resetWorld();
  await assert.doesNotReject(() => takeScreenshot({ tabId: 1, quality: 99 }));
  assert.equal(world.captureCalls[0].format, 'png', '缺省 format 是 png');
  assert.equal('quality' in world.captureCalls[0], false);
});

test('viewport 分支：quality 在扩展侧夹到 1..100', async () => {
  resetWorld();
  await takeScreenshot({ tabId: 1, format: 'jpeg', quality: 150 });
  assert.equal(world.captureCalls[0].quality, 100, '越界 quality 应夹到 100');
  resetWorld();
  await takeScreenshot({ tabId: 1, format: 'webp', quality: -5 });
  assert.equal(world.captureCalls[0].quality, 1, '越界 quality 应夹到 1');
});

test('非法 format 在触达浏览器之前就 E_BAD_ARG', async () => {
  resetWorld();
  await assert.rejects(
    () => takeScreenshot({ tabId: 1, format: 'gif' }),
    (error) => error && error.code === 'E_BAD_ARG' && /png\|jpeg\|webp/.test(String(error.message)),
  );
  assert.equal(world.captureCalls.length, 0, '非法 format 不应发出任何 CDP 截图');
});

test('fullPage 单张分支：format/quality 直接进 CDP，dataUrl MIME 与尺寸正确', async () => {
  for (const format of ['jpeg', 'webp']) {
    resetWorld();
    const result = await takeScreenshot({ tabId: 1, fullPage: true, format, quality: 55 });
    assert.equal(world.captureCalls.length, 1, format + ' 单张整页应恰好一次 CDP 截图');
    assert.equal(world.captureCalls[0].format, format);
    assert.equal(world.captureCalls[0].quality, 55);
    assert.equal(result.format, format);
    assert.ok(String(result.dataUrl).startsWith('data:image/' + format + ';base64,'));
    assert.equal(result.width, 800);
    assert.equal(result.height, 600);
  }
});

// ---------------------------------------------------------------------------
// 2) 行为：region 分支 = 先 Page.captureScreenshot(PNG) 再按 format 编码
// ---------------------------------------------------------------------------
test('region 分支：png 直出不重编码', async () => {
  resetWorld({ bitmapSize: { width: 100, height: 80 } });
  const result = await takeScreenshot({ tabId: 1, region: { x: 0, y: 0, width: 100, height: 80 }, format: 'png' });
  assert.equal(result.format, 'png');
  assert.equal(world.captureCalls[0].format, 'png');
  assert.equal(world.blobCalls.length, 0, 'png region 不应额外编码');
  assert.equal(result.width, 100);
  assert.equal(result.height, 80);
});

test('region 分支：jpeg/webp 先拍 PNG 再按 format 重编码，quality 作用在 Canvas 上', async () => {
  resetWorld({ bitmapSize: { width: 100, height: 80 } });
  const jpeg = await takeScreenshot({
    tabId: 1,
    region: { x: 10, y: 20, width: 100, height: 80 },
    format: 'jpeg',
    quality: 30,
  });
  assert.equal(world.captureCalls[0].format, 'png', 'region 统一先拍 PNG');
  assert.deepEqual(world.captureCalls[0].clip, { x: 10, y: 20, width: 100, height: 80, scale: 1 });
  assert.equal(jpeg.format, 'jpeg');
  assert.ok(String(jpeg.dataUrl).startsWith('data:image/jpeg;base64,'));
  assert.equal(world.blobCalls.at(-1).type, 'image/jpeg');
  assert.equal(world.blobCalls.at(-1).quality, 0.3, 'quality 需要按 0..1 传给 Canvas');
  assert.equal(jpeg.width, 100);
  assert.equal(jpeg.height, 80);

  resetWorld({ bitmapSize: { width: 60, height: 40 } });
  const webp = await takeScreenshot({
    tabId: 1,
    region: { x: 0, y: 0, width: 60, height: 40 },
    format: 'webp',
    quality: 70,
  });
  assert.equal(webp.format, 'webp');
  assert.ok(String(webp.dataUrl).startsWith('data:image/webp;base64,'));
  assert.equal(world.blobCalls.at(-1).type, 'image/webp');
  assert.equal(world.blobCalls.at(-1).quality, 0.7);
});

// ---------------------------------------------------------------------------
// 3) 行为：element 分支 = viewport 截图 + 元素盒子裁剪 + 按 format 编码
// ---------------------------------------------------------------------------
test('element 分支：裁剪产物按 format 用 OffscreenCanvas.convertToBlob({type}) 编码', async () => {
  resetWorld({ pageResponses: { 'element-rect': { x: 10, y: 20, width: 50, height: 40, dpr: 1 } } });
  const result = await takeScreenshot({ tabId: 1, selector: '#chart', format: 'webp', quality: 65 });
  assert.equal(result.format, 'webp');
  assert.ok(String(result.dataUrl).startsWith('data:image/webp;base64,'));
  assert.equal(result.width, 50);
  assert.equal(result.height, 40);
  assert.equal(world.blobCalls.at(-1).type, 'image/webp');
  assert.equal(world.blobCalls.at(-1).quality, 0.65);

  resetWorld({ pageResponses: { 'element-rect': { x: 0, y: 0, width: 20, height: 10, dpr: 2 } } });
  const png = await takeScreenshot({ tabId: 1, selector: '#chart', format: 'png', quality: 10 });
  assert.equal(png.format, 'png');
  assert.equal(world.blobCalls.at(-1).type, 'image/png');
  assert.equal('quality' in world.blobCalls.at(-1), false, 'png 不应把 quality 传给 Canvas');
  assert.equal(png.width, 40);
  assert.equal(png.height, 20);
});

// ---------------------------------------------------------------------------
// 4) 行为：分块整页分支（tiled-capture）每个 tile 与最终画布都按 format/quality
// ---------------------------------------------------------------------------
const TILED_METRICS = { scrollWidth: 800, scrollHeight: 15001, innerWidth: 800, innerHeight: 600, dpr: 1 };

test('分块整页分支：format/quality 进每个 tile 的 CDP 截图与画布编码', async () => {
  resetWorld({ metrics: TILED_METRICS });
  const result = await takeScreenshot({ tabId: 1, fullPage: true, format: 'jpeg', quality: 55 });
  assert.equal(result.format, 'jpeg', '分块整页返回体必须保留 format');
  assert.ok(String(result.dataUrl).startsWith('data:image/jpeg;base64,'), '最终拼接产物必须是请求格式');
  assert.ok(world.captureCalls.length > 1, '应真的分块采集多个 tile; calls=' + world.captureCalls.length);
  for (const call of world.captureCalls) {
    assert.equal(call.format, 'jpeg', '每个 tile 的 Page.captureScreenshot 都要按 format');
    assert.equal(call.quality, 55, '每个 tile 的 Page.captureScreenshot 都要按 quality');
  }
  assert.ok(world.blobCalls.length > 0, '分块路径必须有 convertToBlob');
  for (const blob of world.blobCalls) {
    assert.equal(blob.type, 'image/jpeg');
    assert.equal(blob.quality, 0.55);
  }
});

test('分块整页分支：png + quality 不报错，tile 与画布都不带 quality', async () => {
  resetWorld({ metrics: TILED_METRICS });
  const result = await takeScreenshot({ tabId: 1, fullPage: true, format: 'png', quality: 40 });
  assert.equal(result.format, 'png');
  for (const call of world.captureCalls) {
    assert.equal(call.format, 'png');
    assert.equal('quality' in call, false, 'png tile 不得带 quality');
  }
  for (const blob of world.blobCalls) {
    assert.equal(blob.type, 'image/png');
    assert.equal('quality' in blob, false, 'png 画布不得带 quality');
  }
});

// ---------------------------------------------------------------------------
// 5) 源码护栏：四个分支都消费 format/quality；分块入口把 format/quality 交给 tile 采集
// ---------------------------------------------------------------------------
test('screenshot.js 四个分支都读 format/quality，分块入口透传并保留 format', () => {
  const source = read('extension/src/screenshot.js');
  // 入口统一归一化，并在 getTab/CDP 之前拒绝非法 format。
  assert.match(source, /const shot = resolveShotEncoding\(params\);/);
  assert.match(source, /return await captureViaCdp\(tab, params, shot\);/);
  // viewport：CDP 直接拿 cdpEncoding(shot)。
  assert.match(source, /let options = cdpEncoding\(shot\);/);
  // region：PNG 采样后按 format 重编码。
  assert.match(source, /async function encodeRegionShot\(pngBase64, shot\)/);
  assert.match(source, /captureRegion\(tab, params\.region, params\.scale, shot\)/);
  // element：裁剪后按 format 编码。
  assert.match(source, /captureElement\(tab, params, shot\)/);
  assert.match(source, /const cropped = await canvas\.convertToBlob\(canvasEncoding\(shot\)\);/);
  // 分块整页：format/quality 进 tile 采集 options，返回保留实际 format。
  assert.match(source, /format: shot\.format,/);
  assert.match(source, /\.\.\.\(shot\.quality != null \? \{ quality: shot\.quality \} : \{\}\)/);
  assert.match(source, /return withShotFormat\(tiled, shot\);/);
  assert.match(source, /function withShotFormat\(result, shot\)/);
  // quality 只对 jpeg/webp 生效。
  assert.match(source, /if \(raw !== 'png' && params && params\.quality != null\)/);
  assert.match(source, /if \(shot\.format !== 'png' && shot\.quality != null\) options\.quality = shot\.quality;/);
  assert.match(source, /if \(shot\.format !== 'png'\) \{/);
  // 分块采集实现：tile 的 CDP 截图与 convertToBlob 都用同一 encoding。
  const tiled = read('extension/src/tiled-capture.js');
  assert.match(tiled, /function resolveTiledEncoding\(options = \{\}\)/);
  const tileCaptures = (tiled.match(/\.\.\.tileCaptureOptions\(encoding\)/g) || []).length;
  assert.ok(tileCaptures >= 2, '两处分块采集（单画布/分段）都要传 format/quality：' + tileCaptures);
  const tileBlobs = (tiled.match(/convertToBlob\(tileBlobOptions\(encoding\)\)/g) || []).length;
  assert.ok(tileBlobs >= 3, '分块/分段落盘与最终画布都要按 encoding 编码：' + tileBlobs);
  assert.match(tiled, /format: encoding\.format/);
});

// ---------------------------------------------------------------------------
// 5) 行为：CLI screenshot --quality 透传 params.quality（1..100）
// ---------------------------------------------------------------------------
function makeCliPage(handler) {
  const calls = [];
  const cmd = createPageCommand({
    withControl: (flags, base) => ({ session: 's1', ...base }),
    withSession: (flags, base) => ({ session: 's1', ...base }),
    callRpc: async (method, params, timeoutMs) => { calls.push({ method, params }); return handler(method, params, timeoutMs); },
    timeoutOf: () => 5000,
    renderPageBody: (body, render) => { render(body.result || {}); return 0; },
    resolveTarget: (flags) => (flags.selector ? { selector: String(flags.selector) } : null),
    writeDataUrl: () => ({ target: 'out.png', buffer: Buffer.from('x') }),
    writeStreamedCapture: async () => ({ target: 'out.png', buffer: Buffer.from('x') }),
    emitJson: () => 0,
    outputFailure: (body) => { throw new Error(body.error.code); },
    outputJsonBody: () => 0,
    isJson: () => false,
    print: () => {},
    ACTION_CACHE_PATH: 'action-cache.json',
    applyCachedObservation: async () => null,
    followOpenedTab: async () => null,
    healAction: async () => null,
    readCachedObservation: async () => null,
    saveObservationCache: () => {},
    sessionTabIds: new Map(),
    waitForNavigationAfterClick: async () => null,
    withNavigationProbe: async (fn) => fn(),
    writeFileAtomic: () => {},
  });
  return { cmd, calls };
}

test('CLI screenshot --quality 透传 params.quality', async () => {
  const { cmd, calls } = makeCliPage(() => ({ ok: true, result: { dataUrl: 'data:image/jpeg;base64,xx', width: 10, height: 20 } }));
  assert.equal(await cmd('screenshot', { out: 'shot.jpg', 'format': 'jpeg', quality: 55 }, []), 0);
  const shot = calls.find((item) => item.method === 'screenshot');
  assert.equal(shot.params.quality, 55);
  assert.equal(shot.params.format, 'jpeg');
});

test('CLI screenshot --quality 接受 1..100，越界/非整数报 ArgError', async () => {
  const { cmd } = makeCliPage(() => ({ ok: true, result: { dataUrl: 'data:image/png;base64,xx', width: 1, height: 1 } }));
  assert.equal(await cmd('screenshot', { out: 'a.png', quality: 1 }, []), 0);
  assert.equal(await cmd('screenshot', { out: 'a.png', quality: 100 }, []), 0);
  await assert.rejects(() => cmd('screenshot', { out: 'a.png', quality: 0 }, []), ArgError);
  await assert.rejects(() => cmd('screenshot', { out: 'a.png', quality: 101 }, []), ArgError);
  await assert.rejects(() => cmd('screenshot', { out: 'a.png', quality: 'abc' }, []), ArgError);
});
