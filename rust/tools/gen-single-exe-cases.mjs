#!/usr/bin/env node
// rust/tools/gen-single-exe-cases.mjs
//
// Single-executable oracle: builds isolated fixtures under `.tmp/single-exe/`, then drives the
// built `bridge.exe` through the paths that must work without any sibling binaries:
//   - hidden `__remote` role (fetch / ed25519-verify / RPC argument errors);
//   - `update latest` / `update verify` / `update fetch` / `update stage` / `update apply`
//     against a local HTTP server (no `bb-remote.exe` anywhere);
//   - `update install` of a single-exe package over legacy-rust, legacy-node and single layouts,
//     rollback, and `update migrate` (plan + `--apply`);
//   - `install-skill` (embedded + `--mcp`) and `mcp-install` (install / update legacy / conflict /
//     dry-run) for JSON, TOML, YAML and DSH clients.
//
// Every scenario runs with BB_HOME, USERPROFILE, HOME, APPDATA, DSH_HOME and TEMP pointed at
// fresh directories under `.tmp/single-exe/`; no real user directory, daemon or port is touched
// (the local HTTP server binds an ephemeral loopback port). `--no-restart` is passed to installs.
//
// Usage (from anywhere):
//   node rust/tools/gen-single-exe-cases.mjs [--bin <bridge.exe>] [--json]
//
// Output:
//   .tmp/single-exe/cases.json   per-check results (id, ok, detail, argv)
//   .tmp/single-exe/report.json  summary { ok, total, failed, checks }
// Exit codes: 0 all checks passed; 1 at least one failed; 2 setup problem.

import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..');
const argv = process.argv.slice(2);
const flag = (name) => argv.includes(name);
const option = (name, fallback = '') => {
  const index = argv.indexOf(name);
  return index >= 0 && argv[index + 1] ? argv[index + 1] : fallback;
};
const JSON_MODE = flag('--json');
const EXE = process.platform === 'win32' ? 'bridge.exe' : 'bridge';

function defaultBinary() {
  const candidates = [
    path.join(ROOT, 'rust', 'app', 'target', 'release', EXE),
    path.join(ROOT, 'rust', 'target', 'release', EXE),
  ];
  return candidates.find((candidate) => fs.existsSync(candidate)) || '';
}

const SOURCE_BIN = path.resolve(option('--bin', '') || defaultBinary());
if (!SOURCE_BIN || !fs.existsSync(SOURCE_BIN)) {
  console.error('gen-single-exe-cases: bridge binary not found; build rust/app first or pass --bin <path>');
  process.exit(2);
}

const PKG = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
const WORK = path.join(ROOT, '.tmp', 'single-exe');
const TMP = path.join(WORK, 'tmp');
fs.rmSync(WORK, { recursive: true, force: true });
fs.mkdirSync(TMP, { recursive: true });
// Snapshot the binary once: other builds may replace rust/app/target/release/bridge.exe while the
// oracle runs, and every hash comparison below must use the same bytes.
const BIN = path.join(WORK, 'bin', EXE);
fs.mkdirSync(path.dirname(BIN), { recursive: true });
fs.copyFileSync(SOURCE_BIN, BIN);

const checks = [];
function check(id, ok, detail = '', argvText = '') {
  const record = { id, ok: Boolean(ok), detail: ok ? '' : String(detail).slice(0, 2400), argv: argvText };
  checks.push(record);
  if (!JSON_MODE) {
    console.log(`${record.ok ? 'ok  ' : 'FAIL'} ${id}${record.ok ? '' : ` :: ${record.detail.slice(0, 600)}`}`);
  }
  return record.ok;
}

function sha256File(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function write(file, content) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, content);
}

function exeName(stem) {
  return process.platform === 'win32' ? `${stem}.exe` : stem;
}

function isoEnv(home) {
  const env = { ...process.env };
  for (const key of Object.keys(env)) {
    if (key.startsWith('BB_')) delete env[key];
  }
  Object.assign(env, {
    BB_HOME: home,
    BB_AUTO_START: '0',
    BB_NO_PROBE: '1',
    USERPROFILE: home,
    HOME: home,
    APPDATA: path.join(home, 'AppData', 'Roaming'),
    LOCALAPPDATA: path.join(home, 'AppData', 'Local'),
    DSH_HOME: path.join(home, 'dsh'),
    TEMP: TMP,
    TMP: TMP,
  });
  return env;
}

let lastArgv = '';
function run(binary, args, options = {}) {
  const home = options.home || path.join(WORK, 'homes', options.tag || 'default');
  fs.mkdirSync(home, { recursive: true });
  const env = { ...isoEnv(home), ...(options.env || {}) };
  const result = spawnSync(binary, args, {
    cwd: options.cwd || WORK,
    env,
    encoding: 'utf8',
    input: options.input,
    timeout: options.timeout || 120000,
    windowsHide: true,
    maxBuffer: 32 * 1024 * 1024,
  });
  lastArgv = `${binary} ${args.join(' ')}`;
  let body = null;
  if (typeof result.stdout === 'string' && result.stdout.trim()) {
    const lines = result.stdout.trim().split(/\r?\n/);
    for (let index = lines.length - 1; index >= 0; index -= 1) {
      try {
        const value = JSON.parse(lines[index]);
        if (value && typeof value === 'object') {
          body = value;
          break;
        }
      } catch {
        // not JSON
      }
    }
  }
  return {
    status: result.status,
    signal: result.signal,
    stdout: result.stdout || '',
    stderr: result.stderr || '',
    error: result.error,
    body,
  };
}

function describe(result) {
  return `status=${result.status}${result.error ? ` error=${result.error.message}` : ''} stdout=${result.stdout.slice(0, 500)} stderr=${result.stderr.slice(0, 500)}`;
}

function expectJson(id, result, predicate, note = '') {
  return check(id, result.status === 0 && result.body && predicate(result.body, result), `${note} ${describe(result)}`, lastArgv);
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

const FIXTURES = path.join(WORK, 'fixtures');
fs.mkdirSync(FIXTURES, { recursive: true });

function makeArchive(name, stageDir, rootName) {
  fs.mkdirSync(FIXTURES, { recursive: true });
  const archive = path.join(FIXTURES, name);
  const result = spawnSync('tar', ['-a', '-cf', archive, '-C', stageDir, rootName], { encoding: 'utf8' });
  if (result.status !== 0 || !fs.existsSync(archive)) {
    throw new Error(`tar failed for ${name}: ${result.error?.message || result.stderr || result.stdout}`);
  }
  return archive;
}

const VERSION = '9.9.9';

/** Migration-artifact shaped package: bridge.exe + package.json + extension/sdk/skill + legacy shims. */
function makeSinglePackage(version, extra = {}) {
  const name = `BridgeDeck-single-${version}-win32-x64`;
  const root = path.join(FIXTURES, name);
  fs.rmSync(root, { recursive: true, force: true });
  fs.mkdirSync(path.join(root, 'extension'), { recursive: true });
  fs.mkdirSync(path.join(root, 'sdk'), { recursive: true });
  fs.mkdirSync(path.join(root, 'skill'), { recursive: true });
  fs.mkdirSync(path.join(root, 'cli'), { recursive: true });
  fs.mkdirSync(path.join(root, 'daemon'), { recursive: true });
  fs.mkdirSync(path.join(root, 'mcp'), { recursive: true });
  fs.copyFileSync(BIN, path.join(root, EXE));
  write(path.join(root, 'package.json'), JSON.stringify({ name: 'browser-bridge', version, type: 'module' }, null, 2) + '\n');
  write(path.join(root, 'extension', 'manifest.json'), JSON.stringify({ version, name: 'BridgeDeck' }, null, 2) + '\n');
  write(path.join(root, 'extension', 'background.js'), `// extension ${version}\n`);
  write(path.join(root, 'sdk', 'README.md'), `sdk ${version}\n`);
  write(path.join(root, 'skill', 'SKILL.md'), `# skill ${version}\n`);
  write(path.join(root, 'cli', 'bridge.mjs'), `// compatibility shim ${version}\n`);
  write(path.join(root, 'daemon', 'server.mjs'), `// compatibility shim ${version}\n`);
  write(path.join(root, 'mcp', 'server.mjs'), `// compatibility shim ${version}\n`);
  const archive = makeArchive(`${name}.zip`, FIXTURES, name);
  return { root, archive, version, bytes: fs.statSync(archive).size };
}

/** Pure-exe package: only bridge.exe (0.5.1+ shape). */
function makePurePackage(version) {
  const name = `BridgeDeck-exe-${version}-win32-x64`;
  const root = path.join(FIXTURES, name);
  fs.rmSync(root, { recursive: true, force: true });
  fs.mkdirSync(root, { recursive: true });
  fs.copyFileSync(BIN, path.join(root, EXE));
  const archive = makeArchive(`${name}.zip`, FIXTURES, name);
  return { root, archive, version, bytes: fs.statSync(archive).size };
}

/** Old multi-binary package (bb-cli/bb-daemon/bb-mcp/bb-remote). */
function makeLegacyRustPackage() {
  const name = 'BridgeDeck-legacy-0.4.6-win32-x64';
  const root = path.join(FIXTURES, name);
  fs.rmSync(root, { recursive: true, force: true });
  fs.mkdirSync(root, { recursive: true });
  for (const stem of ['bb-cli', 'bb-daemon', 'bb-mcp', 'bb-remote']) {
    write(path.join(root, exeName(stem)), `old ${stem}\n`);
  }
  write(path.join(root, 'package.json'), JSON.stringify({ version: '0.4.6' }, null, 2) + '\n');
  const archive = makeArchive(`${name}.zip`, FIXTURES, name);
  return { root, archive, version: '0.4.6', bytes: fs.statSync(archive).size };
}

function makeLegacyRustDest(dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(path.join(dir, 'extension'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'sdk'), { recursive: true });
  fs.mkdirSync(path.join(dir, 'skill'), { recursive: true });
  for (const stem of ['bb-cli', 'bb-daemon', 'bb-mcp', 'bb-remote']) {
    write(path.join(dir, exeName(stem)), `old ${stem}\n`);
  }
  write(path.join(dir, 'extension', 'manifest.json'), JSON.stringify({ version: '0.4.6' }, null, 2) + '\n');
  write(path.join(dir, 'extension', 'background.js'), '// old extension\n');
  write(path.join(dir, 'sdk', 'README.md'), 'old sdk\n');
  write(path.join(dir, 'skill', 'SKILL.md'), '# old skill\n');
  return dir;
}

function makeLegacyNodeDest(dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  for (const sub of ['bin', 'cli', 'daemon', 'mcp', 'lib', 'tools', 'extension', 'sdk', 'skill']) {
    fs.mkdirSync(path.join(dir, sub), { recursive: true });
  }
  write(path.join(dir, 'bin', exeName('node')), 'old node runtime\n');
  write(path.join(dir, 'bin', process.platform === 'win32' ? 'bridge.cmd' : 'bridge'), 'old launcher\n');
  write(path.join(dir, 'cli', 'bridge.mjs'), '// old cli\n');
  write(path.join(dir, 'daemon', 'server.mjs'), '// old daemon\n');
  write(path.join(dir, 'mcp', 'server.mjs'), '// old mcp\n');
  write(path.join(dir, 'lib', 'util.mjs'), '// old lib\n');
  write(path.join(dir, 'tools', 'install-update.mjs'), '// old updater\n');
  write(path.join(dir, 'tools', 'make-cert.ps1'), '# old cert helper\n');
  write(path.join(dir, 'package.json'), JSON.stringify({ name: 'browser-bridge', version: '0.4.6' }, null, 2) + '\n');
  write(path.join(dir, 'extension', 'manifest.json'), JSON.stringify({ version: '0.4.6' }, null, 2) + '\n');
  write(path.join(dir, 'extension', 'background.js'), '// old extension\n');
  write(path.join(dir, 'sdk', 'README.md'), 'old sdk\n');
  write(path.join(dir, 'skill', 'SKILL.md'), '# old skill\n');
  return dir;
}

/** bridge.exe + old-node shims: the intermediate state after the old Node updater installed a
 * migration artifact. */
function makeMixedDest(dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  for (const sub of ['bin', 'cli', 'daemon', 'mcp', 'lib', 'tools', 'extension', 'sdk', 'skill']) {
    fs.mkdirSync(path.join(dir, sub), { recursive: true });
  }
  fs.copyFileSync(BIN, path.join(dir, EXE));
  write(path.join(dir, 'bin', exeName('node')), 'old node runtime\n');
  write(path.join(dir, 'bin', process.platform === 'win32' ? 'bridge.cmd' : 'bridge'), 'old launcher\n');
  write(path.join(dir, 'cli', 'bridge.mjs'), '// shim\n');
  write(path.join(dir, 'daemon', 'server.mjs'), '// shim\n');
  write(path.join(dir, 'mcp', 'server.mjs'), '// shim\n');
  write(path.join(dir, 'lib', 'util.mjs'), '// old lib\n');
  write(path.join(dir, 'tools', 'install-update.mjs'), '// old updater\n');
  write(path.join(dir, 'package.json'), JSON.stringify({ name: 'browser-bridge', version: '0.4.6' }, null, 2) + '\n');
  write(path.join(dir, 'extension', 'manifest.json'), JSON.stringify({ version: '0.4.6' }, null, 2) + '\n');
  write(path.join(dir, 'extension', 'background.js'), '// old extension\n');
  write(path.join(dir, 'sdk', 'README.md'), 'old sdk\n');
  write(path.join(dir, 'skill', 'SKILL.md'), '# old skill\n');
  return dir;
}

function makeSoloBin() {
  const dir = path.join(WORK, 'solo');
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  fs.copyFileSync(BIN, path.join(dir, EXE));
  return path.join(dir, EXE);
}

// ---------------------------------------------------------------------------
// HTTP server + release manifests
// ---------------------------------------------------------------------------

function canonicalRelease(manifest) {
  const rows = (manifest.artifacts || [])
    .map((item) => ({
      name: String(item.name || ''),
      file: String(item.file || ''),
      bytes: Number(item.bytes || 0),
      sha256: String(item.sha256 || '').toLowerCase(),
    }))
    .sort((left, right) => (left.name < right.name ? -1 : left.name > right.name ? 1 : 0));
  return (
    '{"version":' +
    JSON.stringify(String(manifest.version || '')) +
    ',"artifacts":[' +
    rows
      .map(
        (row) =>
          '{"name":' +
          JSON.stringify(row.name) +
          ',"file":' +
          JSON.stringify(row.file) +
          ',"bytes":' +
          row.bytes +
          ',"sha256":' +
          JSON.stringify(row.sha256) +
          '}',
      )
      .join(',') +
    ']}'
  );
}

function signManifest(manifest, privateKey) {
  const message = canonicalRelease(manifest);
  const signature = crypto.sign(null, Buffer.from(message, 'utf8'), privateKey).toString('base64');
  return { ...manifest, signature: { alg: 'ed25519', value: signature } };
}

const { publicKey, privateKey } = crypto.generateKeyPairSync('ed25519');
const PUB_PEM = path.join(WORK, 'release-public.pem');
write(PUB_PEM, publicKey.export({ type: 'spki', format: 'pem' }));

const singlePackage = makeSinglePackage(VERSION);
const purePackage = makePurePackage('9.9.10');
const legacyPackage = makeLegacyRustPackage();

/** Release manifest for a package with an absolute artifact path. */
function manifestFor(pkg, extra = {}) {
  return {
    version: pkg.version,
    artifacts: [
      {
        name: path.basename(pkg.archive),
        file: pkg.archive,
        bytes: pkg.bytes,
        sha256: sha256File(pkg.archive),
      },
    ],
    ...extra,
  };
}

const signedManifest = signManifest(manifestFor(singlePackage), privateKey);
const tamperedManifest = {
  ...signedManifest,
  artifacts: signedManifest.artifacts.map((artifact) => ({ ...artifact, sha256: '0'.repeat(64) })),
};
const releaseText = `${JSON.stringify(signedManifest, null, 2)}\n`;
const tamperedText = `${JSON.stringify(tamperedManifest, null, 2)}\n`;

// Serve the manifests from a separate process: the bridge calls run with spawnSync, which would
// block an in-process HTTP server's event loop and make every request time out.
const SERVE_DIR = path.join(WORK, 'serve');
write(path.join(SERVE_DIR, 'release.json'), releaseText);
write(path.join(SERVE_DIR, 'bad.json'), tamperedText);
const SERVER_SCRIPT = path.join(WORK, 'serve-manifests.mjs');
write(
  SERVER_SCRIPT,
  `import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
const dir = process.argv[2];
const server = http.createServer((request, response) => {
  const pathname = decodeURIComponent(new URL(request.url, 'http://127.0.0.1').pathname);
  const name = pathname.replace(/^\\/+/, '');
  const file = path.join(dir, name);
  if (!name || name.includes('..') || !fs.existsSync(file)) {
    response.writeHead(404, { 'content-type': 'text/plain' });
    response.end('not found');
    return;
  }
  response.writeHead(200, { 'content-type': 'application/json' });
  response.end(fs.readFileSync(file));
});
server.listen(0, '127.0.0.1', () => {
  process.stdout.write(String(server.address().port) + '\\n');
});
`,
);
const serverProcess = spawn(process.execPath, [SERVER_SCRIPT, SERVE_DIR], {
  stdio: ['ignore', 'pipe', 'pipe'],
  windowsHide: true,
});
const PORT = await new Promise((resolve, reject) => {
  let buffer = '';
  const timer = setTimeout(() => reject(new Error('manifest server did not report a port')), 10000);
  serverProcess.stdout.on('data', (chunk) => {
    buffer += chunk.toString();
    const line = buffer.split(/\r?\n/)[0];
    if (line && /^\d+$/.test(line.trim())) {
      clearTimeout(timer);
      resolve(Number(line.trim()));
    }
  });
  serverProcess.on('exit', (code) => {
    clearTimeout(timer);
    reject(new Error(`manifest server exited early (${code})`));
  });
});
const BASE_URL = `http://127.0.0.1:${PORT}`;

// ---------------------------------------------------------------------------
// Scenarios
// ---------------------------------------------------------------------------

const solo = makeSoloBin();
const soloDir = path.dirname(solo);
const home = (tag) => path.join(WORK, 'homes', tag);

// 1) Basic single-exe roles stay intact.
{
  const version = run(solo, ['--version'], { tag: 'version' });
  check('single-exe/version', version.status === 0 && version.stdout.trim() === PKG.version, describe(version), lastArgv);
  const help = run(solo, ['--help'], { tag: 'help' });
  check(
    'single-exe/help',
    help.status === 0 && help.stdout.includes('bridge') && help.stdout.length > 200,
    describe(help),
    lastArgv,
  );
  const mcp = run(solo, ['mcp'], { tag: 'mcp', input: '', timeout: 15000 });
  check('single-exe/mcp-role-exits-cleanly-on-eof', mcp.status === 0 && !mcp.error, describe(mcp), lastArgv);

  // doctor reports the single-exe layout as a check row (no daemon in the isolated home, so the
  // process exits 1 for the daemon/token checks; the install-layout row itself must be ok/warn).
  const doctor = run(solo, ['doctor', '--json'], { tag: 'doctor', timeout: 60000 });
  const doctorRows = (doctor.body && doctor.body.result && doctor.body.result.checks) || [];
  const layoutRow = doctorRows.find((row) => row.name === 'install-layout');
  check(
    'doctor/install-layout-single',
    Boolean(doctor.body && doctor.body.result) &&
      Boolean(layoutRow) &&
      layoutRow.status === 'ok' &&
      /单文件安装/.test(layoutRow.detail || '') &&
      doctorRows.some((row) => row.name === 'install'),
    describe(doctor),
    lastArgv,
  );

  // A single exe left beside old bb-* binaries is reported as a migration warning.
  const legacyDoctorDir = makeLegacyRustDest(path.join(WORK, 'installs', 'doctor-legacy'));
  fs.copyFileSync(BIN, path.join(legacyDoctorDir, EXE));
  const legacyDoctor = run(path.join(legacyDoctorDir, EXE), ['doctor', '--json'], { tag: 'doctor' });
  const legacyRows = (legacyDoctor.body && legacyDoctor.body.result && legacyDoctor.body.result.checks) || [];
  const legacyLayoutRow = legacyRows.find((row) => row.name === 'install-layout');
  check(
    'doctor/install-layout-leftovers-warn',
    Boolean(legacyLayoutRow) && legacyLayoutRow.status === 'warn' && /残留/.test(legacyLayoutRow.detail || ''),
    describe(legacyDoctor),
    lastArgv,
  );
}

// 2) Hidden __remote role from a copied single exe with no siblings.
{
  const bad = run(solo, ['__remote'], { tag: 'remote-bad' });
  check(
    'remote/bad-args',
    bad.status === 2 && bad.body && bad.body.error && bad.body.error.code === 'E_BAD_ARG',
    describe(bad),
    lastArgv,
  );
  const noEnv = run(solo, ['__remote', 'status', '{}', '1000'], { tag: 'remote-noenv' });
  check(
    'remote/missing-env-is-reported',
    noEnv.status === 0 &&
      noEnv.body &&
      noEnv.body.ok === false &&
      noEnv.body.error.code === 'E_REMOTE' &&
      /BB_DAEMON_URL/.test(noEnv.body.error.message || ''),
    describe(noEnv),
    lastArgv,
  );
  const fetched = run(solo, ['__remote', 'fetch', `${BASE_URL}/release.json`], { tag: 'remote-fetch' });
  check(
    'remote/fetch-over-http',
    fetched.status === 0 && fetched.stdout.trim() === releaseText.trim(),
    describe(fetched),
    lastArgv,
  );
  // Ed25519 verification: valid → ok, tampered → mismatch, bad args → exit 2.
  const message = canonicalRelease(signedManifest);
  const messageFile = path.join(WORK, 'verify-message.json');
  write(messageFile, message);
  const signature = signedManifest.signature.value;
  const ok = run(solo, ['__remote', 'ed25519-verify', PUB_PEM, messageFile, signature], { tag: 'remote-verify' });
  check('remote/ed25519-verify-ok', ok.status === 0 && ok.stdout.trim() === 'ok', describe(ok), lastArgv);
  const tamperedFile = path.join(WORK, 'verify-message-tampered.json');
  write(tamperedFile, `${message} `);
  const mismatch = run(solo, ['__remote', 'ed25519-verify', PUB_PEM, tamperedFile, signature], {
    tag: 'remote-verify',
  });
  check(
    'remote/ed25519-verify-mismatch',
    mismatch.status === 0 && mismatch.stdout.trim() === 'mismatch',
    describe(mismatch),
    lastArgv,
  );
  const shortArgs = run(solo, ['__remote', 'ed25519-verify', PUB_PEM], { tag: 'remote-verify' });
  check('remote/ed25519-verify-arg-count', shortArgs.status === 2, describe(shortArgs), lastArgv);
}

// 3) update latest / verify / fetch / stage / apply use the hidden helper (no bb-remote sibling).
{
  const latest = run(solo, ['update', 'latest', '--source', `${BASE_URL}/release.json`, '--json'], {
    tag: 'update-latest',
  });
  expectJson(
    'update/latest-via-http',
    latest,
    (body) =>
      body.ok === true &&
      body.result.latest === VERSION &&
      body.result.artifact === path.basename(singlePackage.archive),
    '',
  );

  const verify = run(
    solo,
    ['update', 'verify', '--source', `${BASE_URL}/release.json`, '--key', PUB_PEM, '--json'],
    { tag: 'update-verify' },
  );
  expectJson(
    'update/verify-http-and-ed25519',
    verify,
    (body) =>
      body.ok === true &&
      body.result.verified === true &&
      body.result.signature.verified === true &&
      (body.result.artifacts || []).every((row) => row.ok === true),
    '',
  );

  const badVerify = run(
    solo,
    ['update', 'verify', '--source', `${BASE_URL}/bad.json`, '--key', PUB_PEM, '--json'],
    { tag: 'update-verify-bad' },
  );
  check(
    'update/verify-detects-tampered-manifest',
    badVerify.status === 1 &&
      badVerify.body &&
      badVerify.body.ok === false &&
      badVerify.body.result &&
      badVerify.body.result.verified === false,
    describe(badVerify),
    lastArgv,
  );

  const outFile = path.join(WORK, 'fetched-release.json');
  const fetch = run(
    solo,
    ['update', 'fetch', '--source', `${BASE_URL}/release.json`, '--out', outFile, '--json'],
    { tag: 'update-fetch' },
  );
  check(
    'update/fetch-via-http',
    fetch.status === 0 &&
      fetch.body &&
      fetch.body.ok === true &&
      fetch.body.result.version === VERSION &&
      fs.existsSync(outFile) &&
      fs.readFileSync(outFile, 'utf8').includes(VERSION),
    describe(fetch),
    lastArgv,
  );
}

// 4) update install over the legacy multi-binary layout + rollback.
{
  const dest = makeLegacyRustDest(path.join(WORK, 'installs', 'legacy-rust'));
  const manifestPath = path.join(WORK, 'release-manifest.json');
  write(manifestPath, `${JSON.stringify(manifestFor(singlePackage), null, 2)}\n`);
  const installedAgain = run(
    solo,
    ['update', 'install', '--from', singlePackage.archive, '--dest', dest, '--manifest', manifestPath, '--no-restart', '--json'],
    { tag: 'install-legacy-rust' },
  );
  const result = installedAgain.body && installedAgain.body.result;
  check(
    'install/legacy-rust-migrates-to-single',
    installedAgain.status === 0 &&
      installedAgain.body.ok === true &&
      result.migrated === true &&
      result.migratedFrom === 'legacy-rust' &&
      result.layout === 'single' &&
      result.version === VERSION &&
      (result.preserved || []).includes('extension'),
    describe(installedAgain),
    lastArgv,
  );
  check(
    'install/legacy-rust-files',
    fs.existsSync(path.join(dest, EXE)) &&
      sha256File(path.join(dest, EXE)) === sha256File(BIN) &&
      ['bb-cli', 'bb-daemon', 'bb-mcp', 'bb-remote'].every((stem) => !fs.existsSync(path.join(dest, exeName(stem)))) &&
      !fs.existsSync(path.join(dest, 'cli')) &&
      fs.existsSync(path.join(dest, 'extension', 'background.js')) &&
      fs.existsSync(path.join(dest, '.bridge-install.json')) &&
      path.dirname(result.backupDir) === path.join(dest, '.rollback'),
    `dest=${dest} result=${JSON.stringify(result)}`,
    lastArgv,
  );
  const installRecord = JSON.parse(fs.readFileSync(path.join(dest, '.bridge-install.json'), 'utf8'));
  check(
    'install/install-record',
    installRecord.layout === 'single' &&
      installRecord.version === VERSION &&
      installRecord.previousLayout === 'legacy-rust' &&
      installRecord.migrated === true,
    JSON.stringify(installRecord),
    lastArgv,
  );
  const backupDir = result.backupDir;
  const rolledBack = run(solo, ['update', 'rollback', backupDir, '--json'], { tag: 'install-legacy-rust' });
  check(
    'install/rollback-restores-legacy-rust',
    rolledBack.status === 0 &&
      rolledBack.body.ok === true &&
      ['bb-cli', 'bb-daemon', 'bb-mcp', 'bb-remote'].every((stem) => fs.existsSync(path.join(dest, exeName(stem)))) &&
      !fs.existsSync(path.join(dest, EXE)) &&
      !fs.existsSync(path.join(dest, '.bridge-install.json')) &&
      fs.existsSync(path.join(dest, 'extension', 'background.js')),
    `${describe(rolledBack)} dest=${dest}`,
    lastArgv,
  );
  const badManifest = path.join(WORK, 'release-manifest-bad.json');
  const bad = manifestFor(singlePackage);
  bad.artifacts[0].sha256 = '0'.repeat(64);
  write(badManifest, `${JSON.stringify(bad, null, 2)}\n`);
  const rejected = run(
    solo,
    ['update', 'install', '--from', singlePackage.archive, '--dest', dest, '--manifest', badManifest, '--no-restart', '--json'],
    { tag: 'install-legacy-rust' },
  );
  check(
    'install/manifest-sha-mismatch-rejected',
    rejected.status === 1 && rejected.body && rejected.body.error && rejected.body.error.code === 'E_RELEASE_INVALID',
    describe(rejected),
    lastArgv,
  );

  // --dry-run validates and reports the plan without writing anything.
  const dryDest = makeLegacyRustDest(path.join(WORK, 'installs', 'install-dry-run'));
  const dryBefore = fs.readdirSync(dryDest).sort().join(',');
  const dry = run(
    solo,
    ['update', 'install', '--from', singlePackage.archive, '--dest', dryDest, '--dry-run', '--json'],
    { tag: 'install-legacy-rust' },
  );
  check(
    'install/dry-run-no-write',
    dry.status === 0 &&
      dry.body.ok === true &&
      dry.body.result.dryRun === true &&
      (dry.body.result.actions || []).some((action) => action.action === 'backup-remove' && action.rel === exeName('bb-cli')) &&
      (dry.body.result.actions || []).some((action) => action.rel === EXE) &&
      fs.readdirSync(dryDest).sort().join(',') === dryBefore &&
      !fs.existsSync(path.join(dryDest, EXE)) &&
      !fs.existsSync(path.join(dryDest, '.rollback')),
    describe(dry),
    lastArgv,
  );
}

// 5) update install over the legacy portable layout, then rollback.
{
  const dest = makeLegacyNodeDest(path.join(WORK, 'installs', 'legacy-node'));
  const installed = run(
    solo,
    ['update', 'install', '--from', singlePackage.archive, '--dest', dest, '--no-restart', '--json'],
    { tag: 'install-legacy-node' },
  );
  const result = installed.body && installed.body.result;
  check(
    'install/legacy-node-migrates-to-single',
    installed.status === 0 &&
      installed.body.ok === true &&
      result.migrated === true &&
      result.migratedFrom === 'legacy-node' &&
      result.previousVersion === '0.4.6' &&
      result.version === VERSION,
    describe(installed),
    lastArgv,
  );
  const launcher = path.join(dest, 'bin', process.platform === 'win32' ? 'bridge.cmd' : 'bridge');
  check(
    'install/legacy-node-cleanup-and-data',
    fs.existsSync(path.join(dest, EXE)) &&
      !fs.existsSync(path.join(dest, 'cli')) &&
      !fs.existsSync(path.join(dest, 'daemon')) &&
      !fs.existsSync(path.join(dest, 'mcp')) &&
      !fs.existsSync(path.join(dest, 'lib')) &&
      !fs.existsSync(path.join(dest, 'package.json')) &&
      !fs.existsSync(path.join(dest, 'bin', exeName('node'))) &&
      fs.readFileSync(launcher, 'utf8').includes('bridge.exe') &&
      fs.existsSync(path.join(dest, 'extension', 'background.js')) &&
      JSON.parse(fs.readFileSync(path.join(dest, 'extension', 'manifest.json'), 'utf8')).version === VERSION &&
      fs.readFileSync(path.join(dest, 'sdk', 'README.md'), 'utf8').includes(VERSION),
    `dest=${dest} launcher=${fs.existsSync(launcher) ? fs.readFileSync(launcher, 'utf8') : 'missing'}`,
    lastArgv,
  );
  const rolledBack = run(solo, ['update', 'rollback', result.backupDir, '--json'], { tag: 'install-legacy-node' });
  check(
    'install/rollback-restores-legacy-node',
    rolledBack.status === 0 &&
      rolledBack.body.ok === true &&
      fs.existsSync(path.join(dest, 'cli', 'bridge.mjs')) &&
      fs.existsSync(path.join(dest, 'daemon', 'server.mjs')) &&
      fs.existsSync(path.join(dest, 'bin', exeName('node'))) &&
      fs.readFileSync(path.join(dest, 'package.json'), 'utf8').includes('0.4.6') &&
      JSON.parse(fs.readFileSync(path.join(dest, 'extension', 'manifest.json'), 'utf8')).version === '0.4.6' &&
      !fs.existsSync(path.join(dest, EXE)),
    `${describe(rolledBack)} dest=${dest}`,
    lastArgv,
  );
}

// 6) update migrate: plan is read-only; --apply migrates in place using the current exe.
{
  const dest = makeLegacyRustDest(path.join(WORK, 'installs', 'migrate-plan'));
  const before = fs.readdirSync(dest).sort().join(',');
  const plan = run(solo, ['update', 'migrate', '--dest', dest, '--json'], { tag: 'migrate-plan' });
  const planResult = plan.body && plan.body.result;
  check(
    'migrate/plan-is-read-only',
    plan.status === 0 &&
      plan.body.ok === true &&
      planResult.dryRun === true &&
      planResult.layout === 'legacy-rust' &&
      planResult.needsMigration === true &&
      (planResult.actions || []).some((action) => action.action === 'backup-remove' && action.rel === exeName('bb-cli')) &&
      (planResult.actions || []).some((action) => action.rel === EXE) &&
      fs.readdirSync(dest).sort().join(',') === before &&
      !fs.existsSync(path.join(dest, EXE)) &&
      !fs.existsSync(path.join(dest, '.rollback')),
    describe(plan),
    lastArgv,
  );
  const applied = run(solo, ['update', 'migrate', '--dest', dest, '--apply', '--no-restart', '--json'], {
    tag: 'migrate-apply',
  });
  const appliedResult = applied.body && applied.body.result;
  check(
    'migrate/apply-uses-current-exe',
    applied.status === 0 &&
      applied.body.ok === true &&
      appliedResult.migrated === true &&
      appliedResult.dryRun === false &&
      fs.existsSync(path.join(dest, EXE)) &&
      sha256File(path.join(dest, EXE)) === sha256File(BIN) &&
      !fs.existsSync(path.join(dest, exeName('bb-cli'))) &&
      fs.existsSync(path.join(dest, 'extension', 'background.js')) &&
      fs.existsSync(path.join(dest, '.bridge-install.json')),
    describe(applied),
    lastArgv,
  );

  // In-place cleanup of the intermediate mixed layout: running the installed bridge.exe itself.
  const mixed = makeMixedDest(path.join(WORK, 'installs', 'mixed'));
  const mixedBridge = path.join(mixed, EXE);
  const mixedPlan = run(mixedBridge, ['update', 'migrate', '--json'], { tag: 'migrate-mixed' });
  check(
    'migrate/mixed-plan-detects-leftovers',
    mixedPlan.status === 0 &&
      mixedPlan.body.ok === true &&
      mixedPlan.body.result.layout === 'single' &&
      mixedPlan.body.result.needsMigration === true &&
      (mixedPlan.body.result.actions || []).some((action) => action.rel === 'cli'),
    describe(mixedPlan),
    lastArgv,
  );
  const mixedApply = run(mixedBridge, ['update', 'migrate', '--apply', '--no-restart', '--json'], {
    tag: 'migrate-mixed',
  });
  check(
    'migrate/mixed-apply-cleans-and-keeps-bridge',
    mixedApply.status === 0 &&
      mixedApply.body.ok === true &&
      mixedApply.body.result.migrated === true &&
      sha256File(mixedBridge) === sha256File(BIN) &&
      !fs.existsSync(path.join(mixed, 'cli')) &&
      !fs.existsSync(path.join(mixed, 'daemon')) &&
      !fs.existsSync(path.join(mixed, 'package.json')) &&
      !fs.existsSync(path.join(mixed, 'bin', exeName('node'))) &&
      fs.readFileSync(path.join(mixed, 'bin', process.platform === 'win32' ? 'bridge.cmd' : 'bridge'), 'utf8').includes('bridge.exe') &&
      fs.existsSync(path.join(mixed, 'extension', 'background.js')),
    describe(mixedApply),
    lastArgv,
  );
}

// 7) update apply auto-detects the legacy layout and migrates.
{
  const dest = makeLegacyRustDest(path.join(WORK, 'installs', 'apply-auto'));
  const stageHome = home('apply-auto');
  const stage = run(solo, ['update', 'stage', '--source', path.join(WORK, 'release-manifest.json'), '--json'], {
    tag: 'apply-auto',
  });
  check(
    'apply/stage-records-version',
    stage.status === 0 && stage.body.ok === true && stage.body.result.version === VERSION,
    describe(stage),
    lastArgv,
  );
  const dry = run(solo, ['update', 'apply', '--dest', dest, '--dry-run', '--json'], { tag: 'apply-auto' });
  check(
    'apply/dry-run-no-write',
    dry.status === 0 &&
      dry.body.ok === true &&
      dry.body.result.dryRun === true &&
      fs.existsSync(path.join(dest, exeName('bb-cli'))) &&
      !fs.existsSync(path.join(dest, EXE)) &&
      !fs.existsSync(path.join(dest, '.rollback')),
    describe(dry),
    lastArgv,
  );
  const applied = run(solo, ['update', 'apply', '--dest', dest, '--no-restart', '--json'], { tag: 'apply-auto' });
  const result = applied.body && applied.body.result;
  check(
    'apply/auto-migrates-legacy-layout',
    applied.status === 0 &&
      applied.body.ok === true &&
      result.migrated === true &&
      result.migratedFrom === 'legacy-rust' &&
      result.version === VERSION &&
      fs.existsSync(path.join(dest, EXE)) &&
      !fs.existsSync(path.join(dest, exeName('bb-cli'))) &&
      fs.existsSync(path.join(dest, 'extension', 'background.js')),
    `${describe(applied)} stageHome=${stageHome}`,
    lastArgv,
  );
}

// 8) Pure single-exe package into a fresh directory; legacy package must not overwrite a single install.
{
  const dest = path.join(WORK, 'installs', 'fresh-single');
  fs.rmSync(dest, { recursive: true, force: true });
  fs.mkdirSync(path.join(dest, 'extension'), { recursive: true });
  write(path.join(dest, 'extension', 'manifest.json'), JSON.stringify({ version: '0.4.6' }, null, 2) + '\n');
  const pureManifest = path.join(WORK, 'pure-manifest.json');
  write(pureManifest, `${JSON.stringify(manifestFor(purePackage), null, 2)}\n`);
  const installed = run(
    solo,
    ['update', 'install', '--from', purePackage.archive, '--dest', dest, '--manifest', pureManifest, '--no-restart', '--json'],
    { tag: 'install-pure' },
  );
  const result = installed.body && installed.body.result;
  check(
    'install/pure-exe-into-fresh-dir',
    installed.status === 0 &&
      installed.body.ok === true &&
      result.layout === 'single' &&
      result.version === '9.9.10' &&
      result.migrated === false &&
      fs.existsSync(path.join(dest, EXE)) &&
      fs.existsSync(path.join(dest, 'extension', 'manifest.json')) &&
      fs.readFileSync(path.join(dest, 'extension', 'manifest.json'), 'utf8').includes('0.4.6'),
    describe(installed),
    lastArgv,
  );

  // A legacy multi-binary package must not replace a single-exe install.
  const rejected = run(
    solo,
    ['update', 'install', '--from', legacyPackage.archive, '--dest', dest, '--no-restart', '--json'],
    { tag: 'install-pure' },
  );
  check(
    'install/legacy-package-refused-over-single',
    rejected.status === 1 &&
      rejected.body.error &&
      rejected.body.error.code === 'E_UPDATE' &&
      sha256File(path.join(dest, EXE)) === sha256File(BIN) &&
      !fs.existsSync(path.join(dest, exeName('bb-cli'))),
    describe(rejected),
    lastArgv,
  );
}

// 9) install-skill: embedded skill, skip/force, and --mcp writing the single-exe command.
{
  const skillHome = home('skill');
  const target = path.join(WORK, 'installs', 'skill-target');
  const first = run(solo, ['install-skill', '--dir', target, '--json'], { tag: 'skill' });
  const firstRow = first.body && first.body.result && first.body.result.results[0];
  check(
    'skill/install-embedded',
    first.status === 0 &&
      first.body.ok === true &&
      firstRow &&
      firstRow.status === 'installed' &&
      firstRow.files >= 15 &&
      fs.existsSync(path.join(target, 'SKILL.md')) &&
      fs.existsSync(path.join(target, '.bridge-skill.json')),
    describe(first),
    lastArgv,
  );
  const second = run(solo, ['install-skill', '--dir', target, '--json'], { tag: 'skill' });
  check(
    'skill/second-run-skips',
    second.status === 0 && second.body.result.results[0].status === 'skipped',
    describe(second),
    lastArgv,
  );
  const forced = run(solo, ['install-skill', '--dir', target, '--force', '--json'], { tag: 'skill' });
  check(
    'skill/force-reinstalls',
    forced.status === 0 && forced.body.result.results[0].status === 'installed',
    describe(forced),
    lastArgv,
  );

  // --mcp: isolated HOME, harness claude => ~/.claude.json gets bridge.exe mcp.
  const mcpHome = home('skill-mcp');
  fs.mkdirSync(mcpHome, { recursive: true });
  const withMcp = run(solo, ['install-skill', '--harness', 'claude', '--mcp', '--json'], { tag: 'skill-mcp' });
  const rows = (withMcp.body && withMcp.body.result && withMcp.body.result.results) || [];
  const mcpRow = rows.find((row) => row.kind === 'mcp');
  const configPath = path.join(mcpHome, '.claude.json');
  let configured = null;
  try {
    configured = JSON.parse(fs.readFileSync(configPath, 'utf8'));
  } catch {
    configured = null;
  }
  const entry = configured && configured.mcpServers && configured.mcpServers['browser-bridge'];
  check(
    'skill/mcp-config-uses-single-exe',
    withMcp.status === 0 &&
      withMcp.body.ok === true &&
      mcpRow &&
      mcpRow.status === 'installed' &&
      entry &&
      entry.command === path.join(soloDir, EXE) &&
      Array.isArray(entry.args) &&
      entry.args.length === 1 &&
      entry.args[0] === 'mcp' &&
      fs.existsSync(path.join(mcpHome, '.claude', 'skills', 'browser-bridge', 'SKILL.md')),
    `${describe(withMcp)} entry=${JSON.stringify(entry)} skillHome=${skillHome}`,
    lastArgv,
  );

  // --mcp with codex writes ~/.codex/config.toml (TOML, not dry-run).
  const codexHome = home('skill-mcp-codex');
  fs.mkdirSync(codexHome, { recursive: true });
  const withCodex = run(solo, ['install-skill', '--harness', 'codex', '--mcp', '--json'], {
    tag: 'skill-mcp-codex',
  });
  const codexRow = ((withCodex.body && withCodex.body.result && withCodex.body.result.results) || []).find(
    (row) => row.kind === 'mcp',
  );
  const codexFile = path.join(codexHome, '.codex', 'config.toml');
  const codexText = fs.existsSync(codexFile) ? fs.readFileSync(codexFile, 'utf8') : '';
  check(
    'skill/mcp-codex-config-uses-single-exe',
    withCodex.status === 0 &&
      withCodex.body.ok === true &&
      Boolean(codexRow) &&
      codexRow.status === 'installed' &&
      codexText.includes(`command = ${JSON.stringify(path.join(soloDir, EXE))}`) &&
      codexText.includes('args = ["mcp"]'),
    `${describe(withCodex)} text=${codexText.slice(0, 600)}`,
    lastArgv,
  );
}

// 10) mcp-install: legacy rewrite, already, conflict, dry-run, TOML/YAML/DSH, --dir isolation.
{
  const base = path.join(WORK, 'installs', 'mcp');
  const desktopBridge = path.join(soloDir, EXE);

  // JSON: node + bridge.mjs mcp => updated.
  const jsonDir = path.join(base, 'json');
  write(
    path.join(jsonDir, 'claude.json'),
    JSON.stringify({ mcpServers: { 'browser-bridge': { command: 'node', args: ['/old/cli/bridge.mjs', 'mcp'] } } }, null, 2) + '\n',
  );
  const updated = run(solo, ['mcp-install', '--client', 'claude', '--dir', jsonDir, '--json'], { tag: 'mcp' });
  const updatedRow = updated.body && updated.body.result.clients[0];
  const updatedConfig = JSON.parse(fs.readFileSync(path.join(jsonDir, 'claude.json'), 'utf8'));
  const updatedEntry = updatedConfig.mcpServers['browser-bridge'];
  check(
    'mcp/json-legacy-entry-updated',
    updated.status === 0 &&
      updated.body.ok === true &&
      updatedRow.status === 'updated' &&
      updatedEntry.command === desktopBridge &&
      JSON.stringify(updatedEntry.args) === JSON.stringify(['mcp']),
    `${describe(updated)} entry=${JSON.stringify(updatedEntry)}`,
    lastArgv,
  );
  const again = run(solo, ['mcp-install', '--client', 'claude', '--dir', jsonDir, '--json'], { tag: 'mcp' });
  check(
    'mcp/json-already',
    again.status === 0 && again.body.result.clients[0].status === 'already',
    describe(again),
    lastArgv,
  );

  // Old bb-mcp entry => updated.
  const bbDir = path.join(base, 'bbmcp');
  write(
    path.join(bbDir, 'claude.json'),
    JSON.stringify({ mcpServers: { 'browser-bridge': { command: 'C:/old/bb-mcp.exe', args: [] } } }, null, 2) + '\n',
  );
  const bbUpdated = run(solo, ['mcp-install', '--client', 'claude', '--dir', bbDir, '--json'], { tag: 'mcp' });
  check(
    'mcp/bb-mcp-entry-updated',
    bbUpdated.status === 0 && bbUpdated.body.result.clients[0].status === 'updated',
    describe(bbUpdated),
    lastArgv,
  );

  // Conflict: different command is not overwritten and exits 1.
  const conflictDir = path.join(base, 'conflict');
  const conflictFile = path.join(conflictDir, 'claude.json');
  const conflictText = JSON.stringify({ mcpServers: { 'browser-bridge': { command: 'other-tool', args: [] } } }, null, 2) + '\n';
  write(conflictFile, conflictText);
  const conflict = run(solo, ['mcp-install', '--client', 'claude', '--dir', conflictDir, '--json'], { tag: 'mcp' });
  check(
    'mcp/conflict-not-overwritten',
    conflict.status === 1 &&
      conflict.body.ok === false &&
      conflict.body.result.clients[0].status === 'conflict' &&
      fs.readFileSync(conflictFile, 'utf8') === conflictText,
    describe(conflict),
    lastArgv,
  );

  // dry-run: reports installed, does not create the file.
  const dryDir = path.join(base, 'dry');
  const dry = run(solo, ['mcp-install', '--client', 'cursor', '--dir', dryDir, '--dry-run', '--json'], { tag: 'mcp' });
  check(
    'mcp/dry-run-no-write',
    dry.status === 0 &&
      dry.body.result.dryRun === true &&
      dry.body.result.clients[0].status === 'installed' &&
      dry.body.result.clients[0].preview.includes('bridge.exe') &&
      !fs.existsSync(path.join(dryDir, 'cursor.json')),
    describe(dry),
    lastArgv,
  );

  // TOML: legacy node block => updated, next table preserved.
  const tomlDir = path.join(base, 'toml');
  const tomlFile = path.join(tomlDir, 'codex.toml');
  write(
    tomlFile,
    'model = "gpt-5"\n\n[mcp_servers.browser-bridge]\ncommand = "node"\nargs = ["/old/cli/bridge.mjs", "mcp"]\n\n[other]\nx = 1\n',
  );
  const toml = run(solo, ['mcp-install', '--client', 'codex', '--dir', tomlDir, '--json'], { tag: 'mcp' });
  const tomlText = fs.readFileSync(tomlFile, 'utf8');
  check(
    'mcp/toml-legacy-entry-updated',
    toml.status === 0 &&
      toml.body.result.clients[0].status === 'updated' &&
      tomlText.includes(`command = ${JSON.stringify(desktopBridge)}`) &&
      tomlText.includes('args = ["mcp"]') &&
      tomlText.includes('[other]'),
    `${describe(toml)} text=${tomlText.slice(0, 800)}`,
    lastArgv,
  );

  // YAML: legacy list form => updated, sibling entry preserved.
  const yamlDir = path.join(base, 'yaml');
  const yamlFile = path.join(yamlDir, 'goose.yaml');
  write(
    yamlFile,
    'extensions:\n  browser-bridge:\n    transport: stdio\n    command: "node"\n    args:\n      - "/old/cli/bridge.mjs"\n      - "mcp"\n  other:\n    enabled: true\n',
  );
  const yaml = run(solo, ['mcp-install', '--client', 'goose', '--dir', yamlDir, '--json'], { tag: 'mcp' });
  const yamlText = fs.readFileSync(yamlFile, 'utf8');
  check(
    'mcp/yaml-legacy-entry-updated',
    yaml.status === 0 &&
      yaml.body.result.clients[0].status === 'updated' &&
      yamlText.includes(JSON.stringify(desktopBridge)) &&
      yamlText.includes('other:'),
    `${describe(yaml)} text=${yamlText.slice(0, 800)}`,
    lastArgv,
  );

  // DSH: legacy node row => updated.
  const dshDir = path.join(base, 'dsh');
  const dshFile = path.join(dshDir, 'dsh.cordis.patch.yml');
  write(
    dshFile,
    "- insert:\n    - id: browser-bridge\n      name: '@deepseek-ai/dsh-mcp-client'\n      config:\n        serverName: browser-bridge\n        transport: stdio\n        command: \"node\"\n        args:\n          - \"/old/cli/bridge.mjs\"\n          - \"mcp\"\n",
  );
  const dsh = run(solo, ['mcp-install', '--client', 'dsh', '--dir', dshDir, '--json'], { tag: 'mcp' });
  const dshText = fs.readFileSync(dshFile, 'utf8');
  check(
    'mcp/dsh-legacy-row-updated',
    dsh.status === 0 &&
      dsh.body.result.clients[0].status === 'updated' &&
      dshText.includes(JSON.stringify(desktopBridge)),
    `${describe(dsh)} text=${dshText.slice(0, 800)}`,
    lastArgv,
  );
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

serverProcess.kill();
const failed = checks.filter((item) => !item.ok);
write(path.join(WORK, 'cases.json'), `${JSON.stringify(checks, null, 2)}\n`);
const report = {
  schema: 'bridge.single-exe-oracle/1',
  sourceBinary: SOURCE_BIN,
  binary: BIN,
  version: PKG.version,
  total: checks.length,
  failed: failed.length,
  ok: failed.length === 0,
  checks,
};
write(path.join(WORK, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);

if (JSON_MODE) {
  console.log(JSON.stringify(report));
} else {
  console.log(`\n${report.ok ? 'PASS' : 'FAIL'} single-exe oracle: ${report.total - report.failed}/${report.total} checks`);
  console.log(`  cases:  ${path.join(WORK, 'cases.json')}`);
  console.log(`  report: ${path.join(WORK, 'report.json')}`);
  for (const item of failed) console.log(`  FAILED ${item.id}: ${item.detail.slice(0, 300)}`);
}
process.exit(report.ok ? 0 : 1);
