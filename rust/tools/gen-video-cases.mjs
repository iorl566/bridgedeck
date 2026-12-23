// Builds and checks the local video/MP4 oracle corpus under `.tmp/video-cases`.
//
// The corpus is generated from the JavaScript side (the Node CLI and the vendored
// packet-level MP4 reader/writer already used by `bridge video`): deterministic
// synthetic H.264/VP9 MP4 fixtures (progressive + fragmented, with offsets,
// B-frames, all-key, single-frame, audio-bearing, empty and a longer file), then
// the Node CLI's own outputs, parsed back into packet manifests. `--check` runs
// the same cases through the Node CLI and the Rust `bridge` binary and compares:
//   - exit code, stderr first line, JSON/text results (layout-dependent byte
//     counts are normalised; actual sizes are checked against the produced files);
//   - every produced MP4 at packet level: payload SHA-256, presentation
//     timestamp, duration, key/delta type (in decode order);
//   - raw-copy save cases byte for byte; remux output packets against the source;
//   - faststart structure (ftyp, moov before mdat, no moof) and split/trim
//     outputs starting on a keyframe;
//   - that local / dry-run cases never touch the daemon, while save cases fetch
//     exactly once.
//
// Usage:
//   node rust/tools/gen-video-cases.mjs                 # regenerate fixtures + expected manifest
//   node rust/tools/gen-video-cases.mjs --check         # compare Node CLI and Rust binary
//   node rust/tools/gen-video-cases.mjs --check --rust-bin <path>
//   node rust/tools/gen-video-cases.mjs --only <substr>
//   node rust/tools/gen-video-cases.mjs --json          # machine-readable summary
//
// The fixtures are synthetic: sample payloads are deterministic length-prefixed
// NAL-like units with a valid AVC decoder configuration record, so packet-level
// container operations are exercised without a decoder. They are not meant to
// be decoded as pictures; playback/seek checks use real recordings in the E2E
// suite. Byte layout of rewritten files intentionally differs from the Node CLI
// (creation time, sample-entry serialisation, auxiliary boxes); packet-level and
// command-result parity is the gate.

import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import crypto from 'node:crypto';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

import {
  Output,
  Mp4OutputFormat,
  BufferTarget,
  EncodedVideoPacketSource,
  EncodedAudioPacketSource,
  EncodedPacket,
  Input,
  BufferSource,
  MP4,
  EncodedPacketSink,
} from '../../cli/vendor/mediabunny/mediabunny.min.mjs';

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, '..', '..');
const workDir = path.join(repoRoot, '.tmp', 'video-cases', 'work');
const fixturesDir = path.join(workDir, 'fixtures');
const expectedPath = path.join(repoRoot, '.tmp', 'video-cases', 'expected.json');
const reportPath = path.join(repoRoot, '.tmp', 'video-cases', 'report.json');
const nodeCli = path.join(repoRoot, 'cli', 'bridge.mjs');

const argv = process.argv.slice(2);
const CHECK = argv.includes('--check');
const JSON_OUT = argv.includes('--json');
const ONLY = (() => {
  const index = argv.indexOf('--only');
  return index >= 0 ? String(argv[index + 1] || '') : '';
})();
const RUST_BIN = (() => {
  const index = argv.indexOf('--rust-bin');
  if (index >= 0) return path.resolve(String(argv[index + 1] || ''));
  if (process.env.RUST_BRIDGE_BIN) return path.resolve(process.env.RUST_BRIDGE_BIN);
  for (const candidate of [
    path.join(repoRoot, 'rust', 'app', 'target', 'release', 'bridge.exe'),
    path.join(repoRoot, 'rust', 'target', 'release', 'bridge.exe'),
    path.join(repoRoot, 'rust', 'target', 'release', 'bb-cli.exe'),
    path.join(repoRoot, 'rust', 'target', 'debug', 'bb-cli.exe'),
  ]) {
    if (fs.existsSync(candidate)) return candidate;
  }
  return '';
})();

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

const sha256 = (buffer) => crypto.createHash('sha256').update(buffer).digest('hex');
const stableStringify = (value) => JSON.stringify(value, (_key, item) => {
  if (item && typeof item === 'object' && !Array.isArray(item)) {
    return Object.fromEntries(Object.keys(item).sort().map((key) => [key, item[key]]));
  }
  return item;
});
const firstLine = (text) => String(text || '').split('\n')[0];
const relPosix = (value) => value.split(path.sep).join('/');

function resetCaseDir(name) {
  const dir = path.join(workDir, 'cases', name);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  return dir;
}

function listFiles(dir, prefix = '') {
  const out = [];
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const rel = prefix ? prefix + '/' + entry.name : entry.name;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...listFiles(full, rel));
    else out.push({ rel, full });
  }
  return out.sort((a, b) => a.rel.localeCompare(b.rel));
}

// ---------------------------------------------------------------------------
// Fixtures: deterministic MP4s written through the vendored packet muxer
// ---------------------------------------------------------------------------

// A valid Baseline/High AVC decoder configuration record whose SPS declares
// 1280x800. Sample-entry dimensions are set per fixture; packet payloads are
// synthetic and never decoded.
const AVCC = Buffer.from('01640020ffe1000b67640020ac16c9028032c801000468ee3cb0fdf8f800', 'hex');
const VIDEO_CODEC_CONFIG = (width, height) => ({
  codec: 'avc1.640020',
  codedWidth: width,
  codedHeight: height,
  description: AVCC,
});
const VP9_CODEC_CONFIG = (width, height) => ({
  codec: 'vp09.00.10.08',
  codedWidth: width,
  codedHeight: height,
});
const AAC_CODEC_CONFIG = {
  codec: 'mp4a.40.2',
  sampleRate: 48000,
  numberOfChannels: 2,
  description: Buffer.from([0x11, 0x90]),
};

function framePayload(index, length, key) {
  const buffer = Buffer.alloc(Math.max(8, length));
  let state = (0x9e3779b1 ^ Math.imul(index + 1, 0x85ebca6b)) >>> 0;
  for (let i = 0; i < buffer.length; i += 1) {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    buffer[i] = (state >>> 24) & 0xff;
  }
  // Length-prefixed NAL-like unit (4-byte big-endian length + header byte).
  buffer.writeUInt32BE(buffer.length - 4, 0);
  buffer[4] = key ? 0x65 : 0x41;
  return buffer;
}

function audioPayload(index) {
  const buffer = Buffer.alloc(8 + (index % 5));
  for (let i = 0; i < buffer.length; i += 1) buffer[i] = (index * 37 + i * 13 + 5) & 0xff;
  buffer[0] = 0x21;
  return buffer;
}

async function writeMp4(file, spec) {
  const target = new BufferTarget();
  const format = new Mp4OutputFormat({
    fastStart: spec.fragmented ? 'fragmented' : 'in-memory',
    ...(spec.fragmented ? { minimumFragmentDuration: spec.minimumFragmentDuration ?? 0.4 } : {}),
  });
  const output = new Output({ format, target });
  output.setMetadataTags({ creationTime: null });
  const videoCodec = spec.codec ?? 'avc';
  const video = new EncodedVideoPacketSource(videoCodec);
  output.addVideoTrack(video, spec.rotation ? { rotation: spec.rotation } : {});
  const audio = spec.audio ? new EncodedAudioPacketSource('aac') : null;
  if (audio) output.addAudioTrack(audio);
  await output.start();
  for (let index = 0; index < spec.pts.length; index += 1) {
    const key = spec.keys.includes(index);
    const data = framePayload(index, spec.payloadLength ? spec.payloadLength(index, key) : 20 + ((index * 7) % 24), key);
    const config = videoCodec === 'avc'
      ? VIDEO_CODEC_CONFIG(spec.width ?? 320, spec.height ?? 180)
      : VP9_CODEC_CONFIG(spec.width ?? 320, spec.height ?? 180);
    if (spec.displayAspect) {
      config.displayAspectWidth = spec.displayAspect.width;
      config.displayAspectHeight = spec.displayAspect.height;
    }
    await video.add(
      new EncodedPacket(data, key ? 'key' : 'delta', spec.pts[index], spec.durations ? spec.durations[index] : 0.1),
      index === 0 ? { decoderConfig: config } : undefined,
    );
  }
  if (audio && spec.audioCount) {
    for (let index = 0; index < spec.audioCount; index += 1) {
      const timestamp = index * 1024 / 48000;
      await audio.add(
        new EncodedPacket(audioPayload(index), 'key', timestamp, 1024 / 48000),
        index === 0 ? { decoderConfig: AAC_CODEC_CONFIG } : undefined,
      );
    }
  }
  await output.finalize();
  const bytes = Buffer.from(target.buffer);
  fs.writeFileSync(file, bytes);
  return bytes;
}

const FRAME_PTS = (count) => Array.from({ length: count }, (_, index) => Math.round(index * 100) / 1000);
const KEY_EVERY = (count, step) => Array.from({ length: Math.ceil(count / step) }, (_, index) => index * step);

async function buildFixtures() {
  fs.rmSync(fixturesDir, { recursive: true, force: true });
  fs.mkdirSync(fixturesDir, { recursive: true });
  const fixtures = {};

  const progPts = FRAME_PTS(30);
  fixtures['prog.mp4'] = await writeMp4(path.join(fixturesDir, 'prog.mp4'), {
    pts: progPts,
    keys: KEY_EVERY(30, 5),
  });
  fixtures['frag.mp4'] = await writeMp4(path.join(fixturesDir, 'frag.mp4'), {
    pts: progPts,
    keys: KEY_EVERY(30, 5),
    fragmented: true,
  });
  fixtures['frag-offset.mp4'] = await writeMp4(path.join(fixturesDir, 'frag-offset.mp4'), {
    pts: progPts.map((pts) => pts + 5),
    keys: KEY_EVERY(30, 5),
    fragmented: true,
  });
  fixtures['bframes.mp4'] = await writeMp4(path.join(fixturesDir, 'bframes.mp4'), {
    pts: [0, 0.3, 0.1, 0.2, 0.4, 0.7, 0.5, 0.6, 0.8, 1.1, 0.9, 1.0, 1.2, 1.5, 1.3, 1.4],
    keys: [0, 4, 8, 12],
  });
  fixtures['allkey.mp4'] = await writeMp4(path.join(fixturesDir, 'allkey.mp4'), {
    pts: FRAME_PTS(8),
    keys: [0, 1, 2, 3, 4, 5, 6, 7],
  });
  fixtures['one-gop.mp4'] = await writeMp4(path.join(fixturesDir, 'one-gop.mp4'), {
    pts: FRAME_PTS(8),
    keys: [0],
  });
  fixtures['single.mp4'] = await writeMp4(path.join(fixturesDir, 'single.mp4'), {
    pts: [0],
    keys: [0],
  });
  fixtures['dims.mp4'] = await writeMp4(path.join(fixturesDir, 'dims.mp4'), {
    pts: FRAME_PTS(4),
    keys: [0, 2],
    width: 640,
    height: 360,
  });
  fixtures['vp9.mp4'] = await writeMp4(path.join(fixturesDir, 'vp9.mp4'), {
    pts: FRAME_PTS(6),
    keys: [0, 2, 4],
    codec: 'vp9',
  });
  fixtures['audio.mp4'] = await writeMp4(path.join(fixturesDir, 'audio.mp4'), {
    pts: FRAME_PTS(12),
    keys: [0, 2, 4, 6, 8, 10],
    audio: true,
    audioCount: 60,
  });
  fixtures['audio-only.mp4'] = await writeMp4(path.join(fixturesDir, 'audio-only.mp4'), {
    pts: [],
    keys: [],
    audio: true,
    audioCount: 24,
  });
  // A valid MP4 with a video track but no samples: `info` rejects it and the
  // save remux path returns null (raw fallback) for it.
  {
    const target = new BufferTarget();
    const output = new Output({ format: new Mp4OutputFormat({ fastStart: 'in-memory' }), target });
    output.setMetadataTags({ creationTime: null });
    const video = new EncodedVideoPacketSource('avc');
    output.addVideoTrack(video);
    await output.start();
    await output.finalize();
    fixtures['empty.mp4'] = Buffer.from(target.buffer);
    fs.writeFileSync(path.join(fixturesDir, 'empty.mp4'), fixtures['empty.mp4']);
  }
  // Non-square pixels (pasp 2:1) and a 90-degree rotation: `info` keeps coded
  // dimensions, while merge compares display dimensions (pasp / rotation aware).
  fixtures['pasp.mp4'] = await writeMp4(path.join(fixturesDir, 'pasp.mp4'), {
    pts: FRAME_PTS(4),
    keys: [0, 2],
    displayAspect: { width: 640, height: 180 },
  });
  fixtures['rotated.mp4'] = await writeMp4(path.join(fixturesDir, 'rotated.mp4'), {
    pts: FRAME_PTS(4),
    keys: [0, 2],
    rotation: 90,
  });
  fixtures['long.mp4'] = await writeMp4(path.join(fixturesDir, 'long.mp4'), {
    pts: FRAME_PTS(600),
    keys: KEY_EVERY(600, 30),
    payloadLength: (index) => 300 + ((index * 37) % 700),
  });
  fixtures['视频-样例.mp4'] = fixtures['prog.mp4'];
  fs.writeFileSync(path.join(fixturesDir, '视频-样例.mp4'), fixtures['视频-样例.mp4']);
  fixtures['not.mp4'] = Buffer.from('this is not an mp4 file\n', 'utf8');
  fs.writeFileSync(path.join(fixturesDir, 'not.mp4'), fixtures['not.mp4']);
  // Fragmented file followed by trailing bytes: the save path remuxes the whole
  // buffer and ignores the tail, matching the raw-record fallback contract.
  fixtures['frag-junk.mp4'] = Buffer.concat([fixtures['frag.mp4'], Buffer.from('JUNKJUNKJUNK', 'ascii')]);
  fs.writeFileSync(path.join(fixturesDir, 'frag-junk.mp4'), fixtures['frag-junk.mp4']);

  const hashes = {};
  for (const name of Object.keys(fixtures).sort()) {
    hashes[name] = { sha256: sha256(fixtures[name]), bytes: fixtures[name].length };
  }
  return { fixtures, hashes };
}

// ---------------------------------------------------------------------------
// Packet manifests (Node / vendored reader)
// ---------------------------------------------------------------------------

async function packetManifest(buffer) {
  const input = new Input({ source: new BufferSource(new Uint8Array(buffer)), formats: [MP4] });
  let track;
  try {
    track = await input.getPrimaryVideoTrack();
  } catch {
    return null;
  }
  if (!track) return null;
  const packets = [];
  for await (const packet of new EncodedPacketSink(track).packets()) {
    packets.push({
      type: packet.type,
      timestamp: packet.timestamp,
      duration: packet.duration,
      sha256: sha256(Buffer.from(packet.data)),
    });
  }
  return packets;
}

function boxOrder(buffer) {
  const names = [];
  let offset = 0;
  while (offset + 8 <= buffer.length) {
    let size = buffer.readUInt32BE(offset);
    const typ = buffer.toString('ascii', offset + 4, offset + 8);
    if (size === 1) {
      if (offset + 16 > buffer.length) break;
      size = Number(buffer.readBigUInt64BE(offset + 8));
    } else if (size === 0) {
      size = buffer.length - offset;
    }
    if (size < 8 || offset + size > buffer.length) {
      names.push(typ + '!');
      break;
    }
    names.push(typ);
    offset += size;
  }
  return names;
}

function structuralIssues(buffer, { requireFaststart = true } = {}) {
  const boxes = boxOrder(buffer);
  const issues = [];
  if (boxes[0] !== 'ftyp') issues.push(`first box is ${boxes[0] || '(none)'}, expected ftyp`);
  if (!boxes.includes('moov')) issues.push('missing moov');
  if (requireFaststart) {
    const moov = boxes.indexOf('moov');
    const mdat = boxes.indexOf('mdat');
    if (!(moov >= 0 && mdat > moov)) issues.push(`moov not before mdat (${boxes.join(',')})`);
    if (boxes.includes('moof')) issues.push('unexpected moof in progressive output');
  }
  return issues;
}

// ---------------------------------------------------------------------------
// Stub daemon (video.fetch only) + CLI runner
// ---------------------------------------------------------------------------

function buildSaveResults(fixtures) {
  const b64 = (name) => fixtures[name].toString('base64');
  const size = (name) => fixtures[name].length;
  const result = (name, journal, extra = {}) => ({
    mime: 'video/mp4',
    base64: b64(name),
    journal,
    faststart: false,
    ...extra,
  });
  return {
    'rec-frag': result('frag.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('frag.mp4') }),
    'rec-frag-offset': result('frag-offset.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('frag-offset.mp4') }),
    'rec-bframes': result('bframes.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('bframes.mp4') }),
    'rec-prog': result('prog.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('prog.mp4') }),
    'rec-audio': result('audio.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('audio.mp4') }),
    'rec-vp9': result('vp9.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('vp9.mp4') }),
    'rec-frag-junk': result('frag-junk.mp4', { fragmented: true, trailing_bytes: 12, complete_bytes: size('frag.mp4') }),
    'rec-fast': {
      mime: 'video/mp4',
      base64: b64('prog.mp4'),
      journal: { fragmented: true, trailing_bytes: 0, complete_bytes: size('prog.mp4') },
      faststart: true,
    },
    'rec-trunc': {
      mime: 'video/mp4',
      base64: b64('prog.mp4'),
      journal: {
        fragmented: false,
        trailing_bytes: 12,
        complete_bytes: size('prog.mp4') - 12,
        complete_frames: false,
      },
      faststart: false,
    },
    'rec-bad': {
      mime: 'video/mp4',
      base64: b64('not.mp4'),
      journal: { fragmented: true, trailing_bytes: 0, complete_bytes: size('not.mp4') },
      faststart: false,
    },
    'rec-empty': result('empty.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('empty.mp4') }),
    'rec-audio-only': result('audio-only.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('audio-only.mp4') }),
    'rec-unicode': result('prog.mp4', { fragmented: true, trailing_bytes: 0, complete_bytes: size('prog.mp4') }),
  };
}

function startStub(saveResults) {
  const calls = [];
  const server = http.createServer((request, response) => {
    let body = '';
    request.on('data', (chunk) => { body += chunk; });
    request.on('end', () => {
      const send = (payload) => {
        const text = JSON.stringify(payload);
        response.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) });
        response.end(text);
      };
      if (request.url === '/health') {
        send({ ok: true, service: 'browser-bridge', pid: process.pid, port: server.address().port, version: '0.4.6' });
        return;
      }
      let parsed = {};
      try { parsed = JSON.parse(body || '{}'); } catch { /* ignore */ }
      calls.push({ method: parsed.method, params: parsed.params || {} });
      if (parsed.method === 'video.fetch') {
        const recording = (parsed.params || {}).recording;
        const result = saveResults[recording];
        if (result) send({ ok: true, result });
        else send({ ok: false, error: { code: 'E_NOT_FOUND', message: '找不到录制 ' + recording } });
        return;
      }
      send({ ok: false, error: { code: 'E_NOT_FOUND', message: 'oracle stub: ' + parsed.method } });
    });
  });
  return { server, calls };
}

function cleanEnv(port) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith('BB_') || key === 'DSH_SESSION_ID') delete env[key];
  }
  env.BB_HOME = path.join(workDir, 'home');
  env.BB_PORT = String(port);
  env.BB_AUTO_START = '0';
  env.BB_NO_PROBE = '1';
  return env;
}

function runCli(binary, args, env) {
  return new Promise((resolve) => {
    const child = spawn(binary[0], [...binary.slice(1), ...args], {
      cwd: workDir,
      env,
      stdio: ['ignore', 'pipe', 'pipe'],
      windowsHide: true,
    });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      try { child.kill(); } catch { /* ignore */ }
    }, 60_000);
    child.stdout.on('data', (chunk) => { stdout += chunk; });
    child.stderr.on('data', (chunk) => { stderr += chunk; });
    child.on('error', (error) => {
      clearTimeout(timer);
      resolve({ code: -1, stdout, stderr: stderr + String(error && error.message), timedOut });
    });
    child.on('close', (code) => {
      clearTimeout(timer);
      resolve({ code: code ?? -1, stdout, stderr, timedOut });
    });
  });
}

// ---------------------------------------------------------------------------
// Case table
// ---------------------------------------------------------------------------

function buildCases() {
  const cases = [];
  const add = (name, kind, args, extra = {}) => cases.push({ name, kind, args, ...extra });
  const fixture = (name) => `fixtures/${name}`;
  const out = (name) => `cases/${name}/out.mp4`;
  const parts = (name) => `cases/${name}/parts`;

  // --- info ----------------------------------------------------------------
  for (const [name, file] of [
    ['prog', 'prog.mp4'],
    ['frag', 'frag.mp4'],
    ['frag-offset', 'frag-offset.mp4'],
    ['bframes', 'bframes.mp4'],
    ['allkey', 'allkey.mp4'],
    ['one-gop', 'one-gop.mp4'],
    ['single', 'single.mp4'],
    ['dims', 'dims.mp4'],
    ['vp9', 'vp9.mp4'],
    ['audio', 'audio.mp4'],
    ['pasp', 'pasp.mp4'],
    ['rotated', 'rotated.mp4'],
    ['long', 'long.mp4'],
    ['unicode', '视频-样例.mp4'],
  ]) {
    add(`info-${name}`, 'info', ['video', 'info', fixture(file), '--json']);
  }
  add('info-human-prog', 'text-info', ['video', 'info', fixture('prog.mp4')]);
  add('info-human-audio', 'text-info', ['video', 'info', fixture('audio.mp4')]);

  // --- trim ----------------------------------------------------------------
  add('trim-0-1', 'trim', ['video', 'trim', fixture('prog.mp4'), '--out', out('trim-0-1'), '--start', '0s', '--end', '1s', '--json']);
  add('trim-500-1500', 'trim', ['video', 'trim', fixture('prog.mp4'), '--out', out('trim-500-1500'), '--start', '500ms', '--end', '1500ms', '--json']);
  add('trim-2-end', 'trim', ['video', 'trim', fixture('prog.mp4'), '--out', out('trim-2-end'), '--start', '2s', '--json']);
  add('trim-end-1500', 'trim', ['video', 'trim', fixture('prog.mp4'), '--out', out('trim-end-1500'), '--end', '1500ms', '--json']);
  add('trim-all', 'trim', ['video', 'trim', fixture('prog.mp4'), '--out', out('trim-all'), '--json']);
  add('trim-end-zero', 'trim', ['video', 'trim', fixture('prog.mp4'), '--out', out('trim-end-zero'), '--end', '0', '--json']);
  add('trim-bframes', 'trim', ['video', 'trim', fixture('bframes.mp4'), '--out', out('trim-bframes'), '--start', '400ms', '--end', '800ms', '--json']);
  add('trim-allkey', 'trim', ['video', 'trim', fixture('allkey.mp4'), '--out', out('trim-allkey'), '--start', '150ms', '--end', '450ms', '--json']);
  add('trim-one-gop', 'trim', ['video', 'trim', fixture('one-gop.mp4'), '--out', out('trim-one-gop'), '--end', '400ms', '--json']);
  add('trim-single', 'trim', ['video', 'trim', fixture('single.mp4'), '--out', out('trim-single'), '--json']);
  add('trim-fragoff', 'trim', ['video', 'trim', fixture('frag-offset.mp4'), '--out', out('trim-fragoff'), '--start', '6s', '--end', '7s', '--json']);
  add('trim-long', 'trim', ['video', 'trim', fixture('long.mp4'), '--out', out('trim-long'), '--start', '30s', '--end', '45s', '--json']);
  add('trim-audio', 'trim', ['video', 'trim', fixture('audio.mp4'), '--out', out('trim-audio'), '--start', '0s', '--end', '500ms', '--json']);
  add('trim-vp9', 'trim', ['video', 'trim', fixture('vp9.mp4'), '--out', out('trim-vp9'), '--start', '0s', '--end', '300ms', '--json']);
  add('trim-unicode', 'trim', ['video', 'trim', fixture('视频-样例.mp4'), '--out', out('trim-unicode'), '--start', '500ms', '--end', '1500ms', '--json']);

  // --- split ---------------------------------------------------------------
  for (const [name, file, count] of [
    ['prog-2', 'prog.mp4', 2],
    ['prog-3', 'prog.mp4', 3],
    ['prog-10', 'prog.mp4', 10],
    ['prog-1', 'prog.mp4', 1],
    ['one-gop-3', 'one-gop.mp4', 3],
    ['allkey-4', 'allkey.mp4', 4],
    ['single-5', 'single.mp4', 5],
    ['bframes-2', 'bframes.mp4', 2],
    ['long-10', 'long.mp4', 10],
    ['long-20', 'long.mp4', 20],
    ['audio-2', 'audio.mp4', 2],
    ['vp9-2', 'vp9.mp4', 2],
    ['fragoff-2', 'frag-offset.mp4', 2],
    ['unicode-2', '视频-样例.mp4', 2],
  ]) {
    add(`split-${name}`, 'split', [
      'video', 'split', fixture(file), '--out-dir', parts(`split-${name}`), '--parts', String(count), '--json',
    ]);
  }

  // --- merge ---------------------------------------------------------------
  const mergeCases = [
    ['prog-prog', ['prog.mp4', 'prog.mp4']],
    ['single-single', ['single.mp4', 'single.mp4']],
    ['one-gop-one-gop', ['one-gop.mp4', 'one-gop.mp4']],
    ['bframes-bframes', ['bframes.mp4', 'bframes.mp4']],
    ['audio-audio', ['audio.mp4', 'audio.mp4']],
    ['prog-frag', ['prog.mp4', 'frag.mp4']],
    ['allkey-prog', ['allkey.mp4', 'prog.mp4']],
    ['vp9-vp9', ['vp9.mp4', 'vp9.mp4']],
    ['unicode-unicode', ['视频-样例.mp4', '视频-样例.mp4']],
    ['pasp-pasp', ['pasp.mp4', 'pasp.mp4']],
    ['rotated-rotated', ['rotated.mp4', 'rotated.mp4']],
    ['prog-frag-allkey', ['prog.mp4', 'frag.mp4', 'allkey.mp4']],
    ['long-long', ['long.mp4', 'long.mp4']],
  ];
  for (const [name, files] of mergeCases) {
    add(`merge-${name}`, 'merge', [
      'video', 'merge', ...files.map(fixture), '--out', out(`merge-${name}`), '--json',
    ]);
  }

  // --- save (stub daemon video.fetch) --------------------------------------
  add('save-frag', 'save', ['video', 'save', 'rec-frag', '--out', out('save-frag'), '--json'], { remuxOf: 'frag.mp4' });
  add('save-frag-offset', 'save', ['video', 'save', 'rec-frag-offset', '--out', out('save-frag-offset'), '--json'], { remuxOf: 'frag-offset.mp4' });
  add('save-bframes', 'save', ['video', 'save', 'rec-bframes', '--out', out('save-bframes'), '--json'], { remuxOf: 'bframes.mp4' });
  add('save-prog', 'save', ['video', 'save', 'rec-prog', '--out', out('save-prog'), '--json'], { remuxOf: 'prog.mp4' });
  add('save-audio', 'save', ['video', 'save', 'rec-audio', '--out', out('save-audio'), '--json'], { remuxOf: 'audio.mp4' });
  add('save-vp9', 'save', ['video', 'save', 'rec-vp9', '--out', out('save-vp9'), '--json'], { remuxOf: 'vp9.mp4' });
  add('save-frag-junk', 'save', ['video', 'save', 'rec-frag-junk', '--out', out('save-frag-junk'), '--json'], { remuxOf: 'frag.mp4' });
  add('save-already', 'save', ['video', 'save', 'rec-fast', '--out', out('save-already'), '--json'], { raw: true });
  add('save-truncated', 'save', ['video', 'save', 'rec-trunc', '--out', out('save-truncated'), '--json'], { raw: true, truncatedOf: 'prog.mp4' });
  add('save-remux-error', 'save', ['video', 'save', 'rec-bad', '--out', out('save-remux-error'), '--json'], { raw: true });
  add('save-remux-none', 'save', ['video', 'save', 'rec-empty', '--out', out('save-remux-none'), '--json'], { raw: true });
  add('save-remux-none-audio-only', 'save', ['video', 'save', 'rec-audio-only', '--out', out('save-remux-none-audio-only'), '--json'], { raw: true });
  add('save-unicode', 'save', ['video', 'save', 'rec-unicode', '--out', 'cases/save-unicode/视频-输出.mp4', '--json'], { remuxOf: 'prog.mp4' });
  add('save-exists', 'save', ['video', 'save', 'rec-frag', '--out', out('save-exists'), '--json'], {
    raw: true,
    setup: (dir) => fs.writeFileSync(path.join(dir, 'out.mp4'), 'old'),
  });
  add('save-overwrite', 'save', ['video', 'save', 'rec-frag', '--out', out('save-overwrite'), '--overwrite', '--json'], {
    setup: (dir) => fs.writeFileSync(path.join(dir, 'out.mp4'), 'old'),
  });

  // --- dry-run plans (never touch the daemon / filesystem) -----------------
  add('dry-save', 'dry-run', ['video', 'save', 'rec-1', '--out', 'demo.webm', '--dry-run', '--json']);
  add('dry-save-overwrite', 'dry-run', ['video', 'save', 'rec-1', '--out', 'demo.webm', '--overwrite', '--dry-run', '--json']);
  add('dry-start', 'dry-run', ['video', 'start', '--duration', '3s', '--dry-run', '--json']);
  add('dry-stop', 'dry-run', ['video', 'stop', 'rec-1', '--dry-run', '--json']);
  add('dry-status', 'dry-run', ['video', 'status', 'rec-1', '--dry-run', '--json']);
  add('dry-verify', 'dry-run', ['video', 'verify', 'rec-1', '--dry-run', '--json']);
  add('dry-durability', 'dry-run', ['video', 'durability', '--dry-run', '--json']);
  add('dry-list', 'dry-run', ['video', 'list', '--dry-run', '--json']);
  add('dry-prune', 'dry-run', ['video', 'prune', '--ttl', '24h', '--dry-run', '--json']);
  add('dry-discard', 'dry-run', ['video', 'discard', 'rec-1', '--dry-run', '--json']);
  add('dry-recover', 'dry-run', ['video', 'recover', '--dry-run', '--json']);
  add('dry-info', 'dry-run', ['video', 'info', fixture('prog.mp4'), '--dry-run', '--json']);
  add('dry-merge', 'dry-run', ['video', 'merge', fixture('prog.mp4'), fixture('frag.mp4'), '--out', 'merged.mp4', '--dry-run', '--json']);
  add('dry-split', 'dry-run', ['video', 'split', fixture('prog.mp4'), '--out-dir', 'parts', '--parts', '3', '--dry-run', '--json']);
  add('dry-trim', 'dry-run', ['video', 'trim', fixture('prog.mp4'), '--out', 'clip.mp4', '--start', '150ms', '--end', '5s', '--dry-run', '--json']);

  // --- errors / argument contract ------------------------------------------
  const plainError = (name, args) => add(name, 'error', [...args, '--json']);
  plainError('error-info-empty', ['video', 'info', fixture('empty.mp4')]);
  plainError('error-info-not', ['video', 'info', fixture('not.mp4')]);
  plainError('error-info-missing', ['video', 'info', fixture('missing.mp4')]);
  plainError('error-trim-nonkey', ['video', 'trim', fixture('prog.mp4'), '--out', out('error-trim-nonkey'), '--start', '300ms']);
  plainError('error-trim-nonkey-bframes', ['video', 'trim', fixture('bframes.mp4'), '--out', out('error-trim-nonkey-bframes'), '--start', '100ms', '--end', '500ms']);
  plainError('error-trim-empty-range', ['video', 'trim', fixture('prog.mp4'), '--out', out('error-trim-empty-range'), '--start', '30s']);
  plainError('error-merge-dims', ['video', 'merge', fixture('dims.mp4'), fixture('prog.mp4'), '--out', out('error-merge-dims')]);
  plainError('error-merge-codec', ['video', 'merge', fixture('vp9.mp4'), fixture('prog.mp4'), '--out', out('error-merge-codec')]);
  plainError('error-merge-pasp-dims', ['video', 'merge', fixture('pasp.mp4'), fixture('prog.mp4'), '--out', out('error-merge-pasp-dims')]);
  plainError('error-merge-rotated-dims', ['video', 'merge', fixture('rotated.mp4'), fixture('prog.mp4'), '--out', out('error-merge-rotated-dims')]);
  plainError('error-merge-empty-first', ['video', 'merge', fixture('empty.mp4'), fixture('prog.mp4'), '--out', out('error-merge-empty-first')]);
  plainError('error-merge-empty-second', ['video', 'merge', fixture('prog.mp4'), fixture('empty.mp4'), '--out', out('error-merge-empty-second')]);
  plainError('error-merge-audio-only', ['video', 'merge', fixture('audio-only.mp4'), fixture('prog.mp4'), '--out', out('error-merge-audio-only')]);
  plainError('error-merge-not', ['video', 'merge', fixture('not.mp4'), fixture('prog.mp4'), '--out', out('error-merge-not')]);
  plainError('error-merge-missing', ['video', 'merge', fixture('prog.mp4'), fixture('missing.mp4'), '--out', out('error-merge-missing')]);
  plainError('error-info-dir', ['video', 'info', 'fixtures']);
  const argError = (name, args) => add(name, 'arg-error', [...args, '--json']);
  argError('arg-merge-one-input', ['video', 'merge', fixture('single.mp4'), '--out', out('arg-merge-one-input')]);
  argError('arg-merge-no-out', ['video', 'merge', fixture('prog.mp4'), fixture('prog.mp4')]);
  argError('arg-split-parts0', ['video', 'split', fixture('prog.mp4'), '--out-dir', parts('arg-split-parts0'), '--parts', '0']);
  argError('arg-trim-no-out', ['video', 'trim', fixture('prog.mp4')]);
  argError('arg-trim-bad-out', ['video', 'trim', fixture('prog.mp4'), '--out', 'cases/arg-trim-bad-out/no-such/out.mp4']);
  argError('arg-trim-bad-start', ['video', 'trim', fixture('prog.mp4'), '--out', out('arg-trim-bad-start'), '--start', '5x']);
  argError('arg-save-no-out', ['video', 'save', 'rec-frag']);
  argError('arg-save-bad-out', ['video', 'save', 'rec-frag', '--out', 'cases/arg-save-bad-out/no-such/out.mp4']);
  argError('arg-info-unknown-flag', ['video', 'info', fixture('prog.mp4'), '--ref', '@e1']);
  argError('arg-split-unknown-flag', ['video', 'split', fixture('prog.mp4'), '--out-dir', 'p', '--out', 'x.mp4']);
  return cases;
}

function selectCases(cases) {
  return ONLY ? cases.filter((item) => item.name.includes(ONLY)) : cases;
}

function expectedRpcCount(item) {
  return item.kind === 'save' ? 1 : 0;
}

function stripLayout(item, json) {
  if (!json || typeof json !== 'object') return json;
  const copy = JSON.parse(JSON.stringify(json));
  if (!copy.result || typeof copy.result !== 'object') return copy;
  if (item.kind === 'trim' || item.kind === 'merge') {
    delete copy.result.bytes;
  } else if (item.kind === 'split') {
    if (Array.isArray(copy.result.outputs)) {
      for (const output of copy.result.outputs) delete output.bytes;
    }
  } else if (item.kind === 'save') {
    delete copy.result.bytes;
    delete copy.result.remuxBytes;
  }
  return copy;
}

// ---------------------------------------------------------------------------
// Expectations and comparison
// ---------------------------------------------------------------------------

async function snapshotOutputs(caseDir, caseDef) {
  const files = new Map();
  for (const { rel, full } of listFiles(caseDir)) {
    const buffer = fs.readFileSync(full);
    const entry = { path: relPosix(rel), bytes: buffer.length, sha256: sha256(buffer), packets: null };
    if (entry.path.toLowerCase().endsWith('.mp4')) {
      try {
        entry.packets = await packetManifest(buffer);
      } catch {
        entry.packets = null;
      }
    }
    files.set(entry.path, { ...entry, buffer });
  }
  return files;
}

async function buildExpectation(item, run, caseDir) {
  const files = await snapshotOutputs(caseDir, item);
  const outputs = [...files.values()].map(({ buffer: _buffer, ...entry }) => entry);
  const trimmed = String(run.stdout || '').trim();
  let json = null;
  if (trimmed.startsWith('{')) {
    try { json = JSON.parse(trimmed); } catch { json = null; }
  }
  return {
    name: item.name,
    kind: item.kind,
    args: item.args,
    exit: run.code,
    json,
    stdout: item.kind === 'text-info' ? run.stdout : (json ? null : String(run.stdout || '')),
    stderrFirst: firstLine(run.stderr),
    outputs,
    rpcCalls: run.rpcCalls,
    fixtureRefs: item.remuxOf ? [item.remuxOf] : (item.truncatedOf ? [item.truncatedOf] : []),
  };
}

function jsonDiff(expected, actual, prefix = '') {
  if (stableStringify(expected) === stableStringify(actual)) return null;
  if (typeof expected !== typeof actual) return `${prefix || 'value'}: ${JSON.stringify(expected)} != ${JSON.stringify(actual)}`;
  if (expected === null || actual === null || typeof expected !== 'object') {
    return `${prefix || 'value'}: ${JSON.stringify(expected)} != ${JSON.stringify(actual)}`;
  }
  if (Array.isArray(expected) !== Array.isArray(actual)) return `${prefix || 'value'}: array/object mismatch`;
  if (Array.isArray(expected)) {
    if (expected.length !== actual.length) return `${prefix}: length ${expected.length} != ${actual.length}`;
    for (let i = 0; i < expected.length; i += 1) {
      const diff = jsonDiff(expected[i], actual[i], `${prefix}[${i}]`);
      if (diff) return diff;
    }
    return null;
  }
  const keys = [...new Set([...Object.keys(expected), ...Object.keys(actual)])].sort();
  for (const key of keys) {
    const diff = jsonDiff(expected[key], actual[key], prefix ? `${prefix}.${key}` : key);
    if (diff) return diff;
  }
  return null;
}

async function runCase(item, cli, env, stub) {
  const caseDir = resetCaseDir(item.name);
  if (item.setup) item.setup(caseDir);
  const rpcBefore = stub.calls.length;
  const run = await runCli(cli, item.args, env);
  const rpcCalls = stub.calls.length - rpcBefore;
  return { run: { ...run, rpcCalls }, caseDir };
}

function expectedPathMap(outputs) {
  return new Map(outputs.map((entry) => [entry.path, entry]));
}

function caseRelative(item, absolutePath) {
  return relPosix(path.relative(path.join(workDir, 'cases', item.name), absolutePath));
}

function absoluteOutputNames(item, json) {
  if (!json || !json.result) return [];
  if (item.kind === 'split') {
    return (json.result.outputs || []).map((entry) => caseRelative(item, entry.path));
  }
  if (item.kind === 'merge') {
    return ['out.mp4'];
  }
  if (item.kind === 'trim') {
    return [caseRelative(item, json.result.path)];
  }
  if (item.kind === 'save') {
    return [caseRelative(item, json.result.path)];
  }
  return [];
}

// Compare one actual run against the Node expectation. Returns { issues, stats }.
async function compareCase(item, expected, actual, caseDir, inputManifests, fixtureHashes) {
  const issues = [];
  const stats = { outputFiles: 0, packetsCompared: 0, payloadHashes: 0, structuralChecks: 0, remuxSourceChecks: 0 };
  if (expected.exit !== actual.exit) issues.push(`exit ${expected.exit} != ${actual.exit}`);
  if (expected.stderrFirst !== actual.stderrFirst) {
    issues.push(`stderr first line: ${JSON.stringify(expected.stderrFirst)} != ${JSON.stringify(actual.stderrFirst)}`);
  }
  if (expected.rpcCalls !== actual.rpcCalls) {
    issues.push(`RPC calls: ${expected.rpcCalls} != ${actual.rpcCalls}`);
  }
  if (expected.rpcCalls !== expectedRpcCount(item)) {
    issues.push(`oracle RPC calls ${expected.rpcCalls} != expected ${expectedRpcCount(item)}`);
  }

  if (item.kind === 'text-info') {
    if (expected.stdout !== actual.stdout) issues.push('stdout text differs');
  } else if (expected.json !== null || actual.json !== null) {
    if (expected.json === null) issues.push('Node emitted no JSON but Rust did');
    else if (actual.json === null) issues.push('Rust emitted no JSON');
    else {
      const diff = jsonDiff(stripLayout(item, expected.json), stripLayout(item, actual.json));
      if (diff) issues.push(`JSON differs at ${diff}`);
    }
  } else {
    const expectedStdout = String(expected.stdout || '');
    if (expectedStdout !== String(actual.stdout || '')) {
      issues.push(`stdout differs: ${JSON.stringify(expectedStdout.slice(0, 80))} != ${JSON.stringify(String(actual.stdout || '').slice(0, 80))}`);
    }
  }

  // Output files. Buffers are read from disk for the structural checks.
  const readOutput = (name) => fs.readFileSync(path.join(caseDir, name));
  const expectedMap = expectedPathMap(expected.outputs);
  const actualMap = expectedPathMap(actual.outputs);
  for (const name of [...new Set([...expectedMap.keys(), ...actualMap.keys()])].sort()) {
    const left = expectedMap.get(name);
    const right = actualMap.get(name);
    if (!left) { issues.push(`unexpected extra output: ${name}`); continue; }
    if (!right) { issues.push(`missing output: ${name}`); continue; }
    stats.outputFiles += 1;
    if (item.raw && left.sha256 !== right.sha256) {
      issues.push(`raw output ${name} differs: ${left.sha256.slice(0, 12)} != ${right.sha256.slice(0, 12)}`);
    }
    if (left.packets || right.packets) {
      if (!right.packets) issues.push(`Rust output ${name} is not readable as MP4`);
      else if (!left.packets) issues.push(`Node output ${name} was not readable as MP4`);
      else {
        const diff = jsonDiff(left.packets, right.packets);
        if (diff) issues.push(`packets differ in ${name} at ${diff}`);
        stats.packetsCompared += right.packets.length;
        stats.payloadHashes += right.packets.length;
      }
    }
    if (right.packets && right.packets.length > 0 && ['trim', 'split'].includes(item.kind)) {
      if (right.packets[0].type !== 'key') issues.push(`${name} does not start on a keyframe`);
    }
    if (!item.raw && right.path.toLowerCase().endsWith('.mp4')) {
      const structural = structuralIssues(readOutput(name));
      stats.structuralChecks += 1;
      if (structural.length) issues.push(`${name} structure: ${structural.join('; ')}`);
    }
    if (item.remuxOf && right.packets) {
      const source = inputManifests.get(item.remuxOf);
      if (!source) issues.push(`missing input manifest for ${item.remuxOf}`);
      else {
        const diff = jsonDiff(source, right.packets);
        if (diff) issues.push(`remux packets differ from source ${item.remuxOf} at ${diff}`);
        stats.remuxSourceChecks += 1;
      }
    }
  }

  // JSON byte counts must match the files that were actually produced.
  if (actual.json && actual.json.result && item.kind !== 'info' && item.kind !== 'dry-run') {
    const result = actual.json.result;
    const sizeOf = (relative) => actualMap.get(relative)?.bytes;
    if (item.kind === 'trim' || item.kind === 'merge') {
      const relative = item.kind === 'merge' ? 'out.mp4' : caseRelative(item, result.path);
      if (result.bytes !== sizeOf(relative)) issues.push(`result.bytes ${result.bytes} != file size ${sizeOf(relative)}`);
    } else if (item.kind === 'split') {
      for (const output of result.outputs || []) {
        const relative = caseRelative(item, output.path);
        if (output.bytes !== sizeOf(relative)) issues.push(`output.bytes ${output.bytes} != file size ${sizeOf(relative)} for ${relative}`);
      }
    } else if (item.kind === 'save') {
      const relative = caseRelative(item, result.path);
      if (result.bytes !== sizeOf(relative)) issues.push(`result.bytes ${result.bytes} != file size ${sizeOf(relative)}`);
      if (result.remuxBytes !== undefined && result.remuxBytes !== sizeOf(relative)) {
        issues.push(`result.remuxBytes ${result.remuxBytes} != file size ${sizeOf(relative)}`);
      }
    }
  }
  // Truncated raw save: the produced file is the complete prefix of the source.
  if (item.truncatedOf && item.kind === 'save') {
    const source = inputManifests.get(item.truncatedOf);
    stats.remuxSourceChecks += 1;
    const sourceBuffer = fs.readFileSync(path.join(fixturesDir, item.truncatedOf));
    const outFile = actualMap.get('out.mp4');
    if (!outFile) issues.push('truncated save produced no out.mp4');
    else {
      const outBuffer = readOutput('out.mp4');
      if (outBuffer.length !== sourceBuffer.length - 12) {
        issues.push(`truncated save size ${outBuffer.length} != ${sourceBuffer.length - 12}`);
      } else if (!outBuffer.equals(sourceBuffer.subarray(0, outBuffer.length))) {
        issues.push('truncated save is not a prefix of the source');
      }
    }
    if (!source) issues.push(`missing input manifest for ${item.truncatedOf}`);
  }
  // The JSON byte counts of the Node expectation must likewise match its files.
  if (expected.json && expected.json.result && ['trim', 'merge', 'split', 'save'].includes(item.kind)) {
    for (const relative of absoluteOutputNames(item, expected.json)) {
      if (!expectedMap.has(relPosix(relative))) issues.push(`Node JSON references missing output ${relative}`);
    }
  }
  return { issues, stats };
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function main() {
  fs.mkdirSync(workDir, { recursive: true });
  const { fixtures, hashes } = await buildFixtures();
  const cases = selectCases(buildCases());
  if (!cases.length) {
    console.error('no cases selected');
    process.exitCode = 2;
    return;
  }
  const inputManifests = new Map();
  for (const name of ['prog.mp4', 'frag.mp4', 'frag-offset.mp4', 'bframes.mp4', 'allkey.mp4', 'one-gop.mp4', 'single.mp4', 'dims.mp4', 'vp9.mp4', 'audio.mp4', 'audio-only.mp4', 'empty.mp4', 'pasp.mp4', 'rotated.mp4', 'long.mp4', '视频-样例.mp4', 'not.mp4', 'frag-junk.mp4']) {
    inputManifests.set(name, await packetManifest(fixtures[name]));
  }
  const saveResults = buildSaveResults(fixtures);
  const stub = startStub(saveResults);
  await new Promise((resolve) => stub.server.listen(0, '127.0.0.1', resolve));
  const port = stub.server.address().port;
  fs.mkdirSync(path.join(workDir, 'home'), { recursive: true });
  fs.writeFileSync(path.join(workDir, 'home', 'daemon.json'), JSON.stringify({
    pid: process.pid,
    port,
    token: 'oracle-token',
    version: '0.4.6',
    startedAt: 0,
    tls: false,
    protocolVersion: '2.0',
  }));
  const env = cleanEnv(port);
  fs.rmSync(path.join(workDir, 'cases'), { recursive: true, force: true });
  fs.mkdirSync(path.join(workDir, 'cases'), { recursive: true });

  // Fixture drift: compare against the previous manifest before replacing it.
  let fixtureDrift = [];
  if (fs.existsSync(expectedPath)) {
    try {
      const previous = JSON.parse(fs.readFileSync(expectedPath, 'utf8'));
      for (const name of Object.keys(hashes)) {
        const before = previous.fixtures?.[name]?.sha256;
        // A newly added fixture has no baseline yet; an existing one must be
        // byte-identical across runs.
        if (before !== undefined && before !== hashes[name].sha256) {
          fixtureDrift.push(`${name}: ${before} -> ${hashes[name].sha256}`);
        }
      }
    } catch { /* ignore a malformed previous manifest */ }
  }

  const expectations = [];
  const byKind = {};
  for (const item of cases) {
    const { run, caseDir } = await runCase(item, [process.execPath, nodeCli], env, stub);
    const expectation = await buildExpectation(item, run, caseDir);
    expectations.push(expectation);
    byKind[item.kind] = (byKind[item.kind] || 0) + 1;
  }
  const expectedDocument = {
    schema: 'bb.video-cases/1',
    fixtures: hashes,
    inputs: Object.fromEntries([...inputManifests.entries()].filter(([, packets]) => packets).map(([name, packets]) => [name, packets])),
    cases: expectations,
  };
  fs.mkdirSync(path.dirname(expectedPath), { recursive: true });
  fs.writeFileSync(expectedPath, JSON.stringify(expectedDocument, null, 2) + '\n');

  const report = {
    schema: 'bb.video-cases-report/1',
    mode: CHECK ? 'check' : 'generate',
    rustBin: RUST_BIN ? relPosix(path.relative(repoRoot, RUST_BIN)) : null,
    node: process.version,
    fixtures: Object.keys(hashes).length,
    fixtureDrift,
    cases: cases.length,
    byKind,
    passed: 0,
    failed: 0,
    outputFiles: 0,
    packetsCompared: 0,
    payloadHashes: 0,
    structuralChecks: 0,
    remuxSourceChecks: 0,
    rpcCalls: stub.calls.length,
    failures: [],
  };

  if (CHECK) {
    if (!RUST_BIN || !fs.existsSync(RUST_BIN)) {
      console.error('Rust binary not found; pass --rust-bin <path> or build rust/app (release) first.');
      stub.server.close();
      process.exitCode = 2;
      return;
    }
    for (const item of cases) {
      const expected = expectations.find((entry) => entry.name === item.name);
      const { run, caseDir } = await runCase(item, [RUST_BIN], env, stub);
      const actual = await buildExpectation(item, run, caseDir);
      const { issues, stats } = await compareCase(item, expected, actual, caseDir, inputManifests, hashes);
      report.outputFiles += stats.outputFiles;
      report.packetsCompared += stats.packetsCompared;
      report.payloadHashes += stats.payloadHashes;
      report.structuralChecks += stats.structuralChecks;
      report.remuxSourceChecks += stats.remuxSourceChecks;
      if (issues.length) {
        report.failed += 1;
        report.failures.push({ name: item.name, issues: issues.slice(0, 6) });
        console.log(`FAIL ${item.name}`);
        for (const issue of issues.slice(0, 4)) console.log('  ' + issue);
      } else {
        report.passed += 1;
      }
    }
    if (fixtureDrift.length) {
      report.failures.push({ name: '(fixtures)', issues: fixtureDrift.slice(0, 6) });
      console.log('FAIL fixture determinism');
      for (const drift of fixtureDrift.slice(0, 4)) console.log('  ' + drift);
    }
    report.rpcCalls = stub.calls.length;
  } else {
    report.passed = cases.length;
    report.outputFiles = expectations.reduce((sum, entry) => sum + entry.outputs.length, 0);
    report.packetsCompared = expectations.reduce((sum, entry) => sum + entry.outputs.reduce((total, output) => total + (output.packets?.length || 0), 0), 0);
    report.payloadHashes = report.packetsCompared;
    report.rpcCalls = stub.calls.length;
  }
  stub.server.close();
  fs.mkdirSync(path.dirname(reportPath), { recursive: true });
  fs.writeFileSync(reportPath, JSON.stringify(report, null, 2) + '\n');

  const kindText = Object.entries(byKind).map(([kind, count]) => `${kind}=${count}`).join(' ');
  console.log(`fixtures: ${report.fixtures} (${fixtureDrift.length ? 'DRIFT' : 'stable'})`);
  console.log(`cases: ${report.cases} (${kindText})`);
  if (CHECK) {
    console.log(`compare: ${report.passed}/${report.cases} cases passed, ${report.failed} failed`);
    console.log(`outputs: ${report.outputFiles} files, ${report.packetsCompared} packets, ${report.payloadHashes} payload hashes, ${report.structuralChecks} faststart checks, ${report.remuxSourceChecks} source/size checks`);
    console.log(`RPC: ${report.rpcCalls} calls total (save only; local/dry-run cases made none)`);
    if (report.failures.length) console.log('failures: ' + report.failures.map((entry) => entry.name).join(', '));
  } else {
    console.log(`expected: ${relPosix(path.relative(repoRoot, expectedPath))} (${report.cases} cases, ${report.outputFiles} output files)`);
    console.log('run with --check to compare the Rust binary');
  }
  if (JSON_OUT) console.log(JSON.stringify(report, null, 2));
  if (report.failures.length) process.exitCode = 1;
}

await main();
