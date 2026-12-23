#!/usr/bin/env node
// rust/tools/parity/matrix-cli.mjs
//
// Per-command CLI parity probe: Node CLI vs Rust CLI.
//
// For every command in protocol/cli-commands.full.json this script runs
// `<cmd> --json` on both sides with an isolated BB_HOME, a dead port and
// BB_AUTO_START=0, then compares:
//   - process exit code
//   - error code from the JSON envelope (error.code)
//   - (informational) error message text after path/token normalisation
//
// The Rust binary is the multicall binary. It is configurable through
// RUST_BRIDGE_BIN or --rust-bin. The default is rust/target/release/bridge.exe
// on Windows and rust/target/release/bridge elsewhere.
//
// Safety:
//   - every BB_* variable inherited from the caller is removed; BB_HOME points
//     to a fresh directory under .tmp/ and the daemon port is a free port
//     that is closed before probing (so nothing is listening there)
//   - mcp-install is never executed: with no client flag it writes config files
//     outside BB_HOME. It is reported as excluded.
//   - daemon and mcp are excluded by default because the current multicall
//     reserves those first tokens for its daemon and MCP roles. Pass
//     --include=daemon,mcp to force a probe (e.g. with a final front-door
//     binary whose roles differ).
//   - every child process is killed on timeout and in the final cleanup.
//   - tokens and absolute home/repo paths are redacted from the report.
//
// Usage:
//   node rust/tools/parity/matrix-cli.mjs
//   node rust/tools/parity/matrix-cli.mjs --json
//   node rust/tools/parity/matrix-cli.mjs --only=status,read --limit=20
//   node rust/tools/parity/matrix-cli.mjs --only=debug --json
//   node rust/tools/parity/matrix-cli.mjs --include=daemon,mcp
//   node rust/tools/parity/matrix-cli.mjs --rust-bin=rust/target/release/bridge.exe
//   RUST_BRIDGE_BIN=rust/app/target/release/bridge.exe node rust/tools/parity/matrix-cli.mjs
//
// Exit codes:
//   0  every probed Node-known command matched on exit code and error code
//   1  at least one mismatch or missing (Rust unimplemented/unknown) command
//   2  setup problem: missing contract/binary, no command selected/probed, bad flags

import { spawn, spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, '..', '..', '..');
const NODE = process.execPath;
const SCHEMA = 'bridge.parity.cli-matrix/1';
const MAX_CAPTURE = 8 * 1024 * 1024;
const DEFAULT_TIMEOUT_MS = 10000;

const argv = process.argv.slice(2);

const USAGE = `Node vs Rust CLI parity matrix

Usage:
  node rust/tools/parity/matrix-cli.mjs [options]

Options:
  --json                  print the JSON report (it is also written to --out)
  --only=a,b              only probe these commands; a name matches exactly,
                          as a prefix token (debug matches "debug" and
                          "debug status") or as a first-token prefix
  --limit=N               probe at most the first N selected commands
  --timeout=MS            per-probe timeout in ms (default ${DEFAULT_TIMEOUT_MS})
  --contract=PATH         command contract (default protocol/cli-commands.full.json)
  --rust-bin=PATH         Rust multicall binary (default RUST_BRIDGE_BIN or
                          rust/target/release/bridge[.exe])
  --node-cli=PATH         Node CLI entry (default cli/bridge.mjs)
  --include=a,b           force role-reserved commands (daemon, mcp)
  --skip=a,b              additionally exclude commands
  --out=PATH              JSON report path (default .tmp/parity/matrix-cli.json)
  --no-out                do not write a report file
  --help, -h              show this help

Notes:
  Commands are run as "<cmd...> --json" with an isolated BB_HOME, a dead port,
  BB_AUTO_START=0 and BB_NO_PROBE=1. mcp-install is always excluded because it
  writes client configuration outside BB_HOME. daemon and mcp are excluded by
  default because the current multicall reserves those tokens for its daemon
  and MCP roles; use --include to probe them with a different binary layout.
`;

function argValue(name) {
  const eq = argv.find((a) => a.startsWith(name + '='));
  if (eq) return eq.slice(name.length + 1);
  const index = argv.indexOf(name);
  if (index >= 0) {
    const next = argv[index + 1];
    if (next !== undefined && !next.startsWith('--')) return next;
  }
  return null;
}

function listArg(name) {
  const raw = argValue(name);
  if (raw === null) return [];
  return raw.split(',').map((item) => item.trim()).filter(Boolean);
}

function intArg(name, fallback) {
  const raw = argValue(name);
  if (raw === null) return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1) return NaN;
  return value;
}

function resolveFromRoot(value) {
  return path.isAbsolute(value) ? path.normalize(value) : path.resolve(ROOT, value);
}

function rel(target) {
  const relative = path.relative(ROOT, target);
  return relative && !relative.startsWith('..') ? relative.split(path.sep).join('/') : target;
}

function round(value, digits = 1) {
  return Number(Number(value).toFixed(digits));
}

function sha256(text) {
  return crypto.createHash('sha256').update(String(text)).digest('hex');
}

function firstJson(text) {
  const raw = String(text || '');
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith('{')) continue;
    try {
      return JSON.parse(trimmed);
    } catch {
      /* keep looking */
    }
  }
  const whole = raw.trim();
  if (whole.startsWith('{')) {
    try {
      return JSON.parse(whole);
    } catch {
      /* no envelope */
    }
  }
  return null;
}

function redactText(text) {
  let out = String(text === null || text === undefined ? '' : text);
  out = out.replace(/\b(Bearer)\s+[A-Za-z0-9._~+/=-]+/gi, '$1 <redacted>');
  out = out.replace(/((?:token|secret|password|authorization|api[_-]?key)\s*[=:]\s*["']?)([^\s"',;}\]]+)/gi, '$1<redacted>');
  out = out.replace(/([?&](?:token|key|secret)=)[^&\s]+/gi, '$1<redacted>');
  out = out.replace(/\b[a-f0-9]{40,}\b/gi, '<redacted-hex>');
  return out;
}

function makeNormalizer(home) {
  const placeholders = [
    [home, '<BB_HOME>'],
    [os.homedir(), '<home>'],
    [ROOT, '<repo>'],
  ].filter(([needle]) => needle && needle.length > 1);
  const variants = [];
  for (const [needle, label] of placeholders) {
    const seen = new Set();
    for (const value of [needle, needle.replace(/\\/g, '/'), needle.replace(/\\/g, '\\\\')]) {
      if (value && !seen.has(value)) {
        seen.add(value);
        variants.push([value, label]);
      }
    }
  }
  variants.sort((a, b) => b[0].length - a[0].length);
  return function normalize(text, max = 240) {
    let out = redactText(text);
    for (const [needle, label] of variants) out = out.split(needle).join(label);
    if (out.length > max) out = out.slice(0, max - 3) + '...';
    return out;
  };
}

function fileMeta(target) {
  try {
    const stat = fs.statSync(target);
    return {
      path: rel(target),
      exists: true,
      size: stat.size,
      sha256: sha256(fs.readFileSync(target)),
    };
  } catch (error) {
    return { path: rel(target), exists: false, error: String((error && error.message) || error) };
  }
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      const port = address && typeof address === 'object' ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

function isolatedEnv(home, port) {
  const env = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (/^BB_/i.test(key)) continue;
    env[key] = value;
  }
  env.BB_HOME = home;
  env.BB_PORT = String(port);
  env.BB_AUTO_START = '0';
  env.BB_NO_PROBE = '1';
  env.DSH_HOME = path.join(home, 'dsh-home');
  return env;
}

// ---------------------------------------------------------------------------
// Child process runner
// ---------------------------------------------------------------------------

const activeChildren = new Set();

function killTree(child) {
  if (!child || !child.pid) return;
  if (process.platform === 'win32') {
    try {
      spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], {
        stdio: 'ignore',
        timeout: 5000,
        windowsHide: true,
      });
    } catch {
      /* fall through to child.kill */
    }
  }
  try {
    child.kill('SIGKILL');
  } catch {
    /* already gone */
  }
}

function runCommand(exe, args, env, timeoutMs) {
  return new Promise((resolve) => {
    const started = Date.now();
    let child;
    try {
      child = spawn(exe, args, {
        cwd: ROOT,
        env,
        stdio: ['ignore', 'pipe', 'pipe'],
        windowsHide: true,
      });
    } catch (error) {
      resolve({
        exit: null,
        signal: null,
        stdout: '',
        stderr: '',
        ms: 0,
        timedOut: false,
        spawnError: String((error && error.message) || error),
      });
      return;
    }
    activeChildren.add(child);
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    let spawnError = null;
    let settled = false;
    let timer = null;
    let fallback = null;
    const finish = (code, signal) => {
      if (settled) return;
      settled = true;
      if (timer) clearTimeout(timer);
      if (fallback) clearTimeout(fallback);
      activeChildren.delete(child);
      resolve({
        exit: code === undefined ? null : code,
        signal: signal || null,
        stdout: stdout.slice(0, MAX_CAPTURE),
        stderr: stderr.slice(0, MAX_CAPTURE),
        ms: Date.now() - started,
        timedOut,
        spawnError,
      });
    };
    child.stdout.on('data', (chunk) => {
      if (stdout.length < MAX_CAPTURE) stdout += chunk;
    });
    child.stderr.on('data', (chunk) => {
      if (stderr.length < MAX_CAPTURE) stderr += chunk;
    });
    child.on('error', (error) => {
      spawnError = String((error && error.message) || error);
      if (child.pid === undefined) finish(null, null);
    });
    child.on('close', (code, signal) => finish(code, signal));
    timer = setTimeout(() => {
      timedOut = true;
      killTree(child);
      fallback = setTimeout(() => finish(null, null), 2500);
    }, timeoutMs);
  });
}

function cleanupChildren() {
  for (const child of activeChildren) killTree(child);
  activeChildren.clear();
}

// ---------------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------------

async function main() {
  if (argv.includes('--help') || argv.includes('-h')) {
    process.stdout.write(USAGE);
    return;
  }

  const asJson = argv.includes('--json');
  const noOut = argv.includes('--no-out');
  const only = listArg('--only');
  const include = new Set(listArg('--include'));
  const extraSkip = new Set(listArg('--skip'));
  const limit = intArg('--limit', null);
  const timeoutMs = intArg('--timeout', DEFAULT_TIMEOUT_MS);
  if (Number.isNaN(limit)) return skip('--limit must be a positive integer', 2);
  if (Number.isNaN(timeoutMs)) return skip('--timeout must be a positive integer', 2);

  const contractPath = resolveFromRoot(argValue('--contract') || 'protocol/cli-commands.full.json');
  const nodeCli = resolveFromRoot(argValue('--node-cli') || 'cli/bridge.mjs');
  const rustBin = resolveFromRoot(
    argValue('--rust-bin') ||
      process.env.RUST_BRIDGE_BIN ||
      path.join('rust', 'target', 'release', process.platform === 'win32' ? 'bridge.exe' : 'bridge'),
  );
  const outPath = resolveFromRoot(argValue('--out') || '.tmp/parity/matrix-cli.json');

  if (!fs.existsSync(contractPath)) return skip(`missing command contract: ${rel(contractPath)}`, 2);
  if (!fs.existsSync(nodeCli)) return skip(`missing Node CLI: ${rel(nodeCli)}`, 2);
  if (!fs.existsSync(rustBin)) {
    return skip(
      `missing Rust binary: ${rel(rustBin)} (build it or set RUST_BRIDGE_BIN / --rust-bin)`,
      2,
    );
  }

  let contract;
  try {
    contract = JSON.parse(fs.readFileSync(contractPath, 'utf8'));
  } catch (error) {
    return skip(`cannot parse command contract: ${String((error && error.message) || error)}`, 2);
  }
  const contractCommands = Array.isArray(contract.commands) ? contract.commands : [];
  if (!contractCommands.length) return skip('command contract has no commands', 2);
  const contractByName = new Map(contractCommands.map((item) => [item.name, item]));
  const names = contractCommands.map((item) => item.name);

  function matchesOnly(name) {
    if (!only.length) return true;
    const first = name.split(' ')[0];
    return only.some((token) => name === token || name.startsWith(token + ' ') || first.startsWith(token));
  }

  let selected = names.filter(matchesOnly);
  if (limit !== null) selected = selected.slice(0, limit);
  if (!selected.length) return skip('no command matches --only', 2);

  // Exclusions. mcp-install is non-overridable: it can write client configs
  // outside BB_HOME. daemon/mcp are role tokens in the current multicall and
  // can be forced with --include when probing a different binary layout.
  const HARD_SKIP = {
    'mcp-install':
      'writes client configuration outside BB_HOME; never executed by this harness',
  };
  const ROLE_SKIP = {
    daemon: 'current multicall reserves "daemon" for the daemon role',
    mcp: 'current multicall reserves "mcp" for the MCP server role; covered by diff-mcp.mjs',
  };
  const includeIgnored = [];
  for (const name of include) {
    if (HARD_SKIP[name]) includeIgnored.push(name);
  }

  fs.mkdirSync(path.join(ROOT, '.tmp'), { recursive: true });
  const home = fs.mkdtempSync(path.join(ROOT, '.tmp', 'parity-cli-'));
  const normalize = makeNormalizer(home);
  const port = await freePort();
  const env = isolatedEnv(home, port);

  const rows = [];
  const startedAt = new Date().toISOString();
  let rustVersion = null;
  let nodeCliVersion = null;

  const runVersion = async (exe, args) => {
    const result = await runCommand(exe, args, env, 5000);
    const line = String(result.stdout || result.stderr || '')
      .split(/\r?\n/)
      .map((item) => item.trim())
      .find(Boolean);
    return {
      exit: result.exit,
      text: line ? normalize(line, 80) : null,
    };
  };

  try {
    nodeCliVersion = await runVersion(NODE, [nodeCli, 'version']);
    rustVersion = await runVersion(rustBin, ['--version']);

    for (const name of selected) {
      const args = [...name.split(' '), '--json'];
      const contractEntry = contractByName.get(name) || null;

      let skipInfo = null;
      if (HARD_SKIP[name]) {
        skipInfo = { reason: 'unsafe-write', detail: HARD_SKIP[name] };
      } else if (extraSkip.has(name)) {
        skipInfo = { reason: 'user-skip', detail: 'excluded by --skip' };
      } else if (ROLE_SKIP[name] && !include.has(name)) {
        skipInfo = { reason: 'role-dispatch', detail: ROLE_SKIP[name] };
      }
      if (skipInfo) {
        rows.push({
          command: name,
          args,
          selected: true,
          verdict: 'skipped',
          reason: skipInfo.reason,
          detail: skipInfo.detail,
          contract:
            contractEntry === null
              ? null
              : { exit: contractEntry.nodeExit, code: contractEntry.nodeCode ?? null },
        });
        continue;
      }

      const nodeRes = await runCommand(NODE, [nodeCli, ...args], env, timeoutMs);
      const rustRes = await runCommand(rustBin, args, env, timeoutMs);

      const nodeBody = firstJson(nodeRes.stdout) || firstJson(nodeRes.stderr);
      const rustBody = firstJson(rustRes.stdout) || firstJson(rustRes.stderr);
      const nodeError = nodeBody && nodeBody.error && typeof nodeBody.error === 'object' ? nodeBody.error : null;
      const rustError = rustBody && rustBody.error && typeof rustBody.error === 'object' ? rustBody.error : null;

      const nodeCode = nodeError && nodeError.code !== undefined ? nodeError.code : null;
      const rustCode = rustError && rustError.code !== undefined ? rustError.code : null;
      const nodeMsgRaw = nodeError && nodeError.message !== undefined ? String(nodeError.message) : '';
      const rustMsgRaw = rustError && rustError.message !== undefined ? String(rustError.message) : '';
      const nodeMsg = nodeMsgRaw ? normalize(nodeMsgRaw, 240) : '';
      const rustMsg = rustMsgRaw ? normalize(rustMsgRaw, 240) : '';

      const nodeUnknown = /^未知命令/.test(nodeMsgRaw);
      const nodeKnown = !nodeUnknown;
      const rustText = String(rustRes.stdout || '') + '\n' + String(rustRes.stderr || '');
      const rustUnimplemented = /未实现/.test(rustText);
      const rustUnknown = !rustBody && /未知命令/.test(rustText);

      let verdict;
      let reason;
      if (!nodeKnown) {
        verdict = 'node-unknown';
        reason = 'node-unknown';
      } else if (nodeRes.timedOut) {
        // A probe that exceeded the timeout is not a match, even if the child
        // happened to exit with JSON while the kill was in flight.
        verdict = 'mismatch';
        reason = 'node-timeout';
      } else if (rustRes.timedOut) {
        verdict = 'mismatch';
        reason = 'rust-timeout';
      } else if (nodeRes.spawnError || nodeRes.exit === null) {
        verdict = 'mismatch';
        reason = 'node-probe-error';
      } else if (rustRes.spawnError || rustRes.exit === null) {
        verdict = 'mismatch';
        reason = 'rust-probe-error';
      } else if (rustUnimplemented) {
        verdict = 'missing';
        reason = 'rust-unimplemented';
      } else if (rustUnknown) {
        verdict = 'missing';
        reason = 'rust-unknown-command';
      } else {
        const exitMatch = nodeRes.exit === rustRes.exit;
        const codeMatch = (nodeCode ?? null) === (rustCode ?? null);
        if (exitMatch && codeMatch) {
          verdict = 'covered';
          reason = 'ok';
        } else {
          verdict = 'mismatch';
          reason = !exitMatch && !codeMatch ? 'exit+code' : !exitMatch ? 'exit' : 'code';
        }
      }

      const messageEqual = nodeMsg && rustMsg ? nodeMsg === rustMsg : null;
      const contractExit = contractEntry ? contractEntry.nodeExit : undefined;
      const contractCode = contractEntry ? contractEntry.nodeCode ?? null : undefined;
      const baselineMatch =
        contractEntry === null
          ? null
          : nodeRes.exit === contractExit && (nodeCode ?? null) === contractCode;

      const detail = verdict !== 'covered';
      const node = {
        exit: nodeRes.exit,
        code: nodeCode,
        message: nodeMsg,
        ms: nodeRes.ms,
        timedOut: nodeRes.timedOut,
        ...(detail && nodeRes.stderr ? { stderr: normalize(nodeRes.stderr, 240) } : {}),
        ...(nodeRes.spawnError ? { spawnError: normalize(nodeRes.spawnError, 240) } : {}),
      };
      const rust = {
        exit: rustRes.exit,
        code: rustCode,
        message: rustMsg,
        ms: rustRes.ms,
        timedOut: rustRes.timedOut,
        unimplemented: rustUnimplemented,
        unknown: rustUnknown,
        ...(detail && rustRes.stderr ? { stderr: normalize(rustRes.stderr, 240) } : {}),
        ...(rustRes.spawnError ? { spawnError: normalize(rustRes.spawnError, 240) } : {}),
      };

      rows.push({
        command: name,
        args,
        selected: true,
        nodeKnown,
        contract:
          contractEntry === null
            ? null
            : { exit: contractEntry.nodeExit, code: contractEntry.nodeCode ?? null },
        baselineMatch,
        node,
        rust,
        messageEqual,
        verdict,
        reason,
      });
    }
  } finally {
    cleanupChildren();
    try {
      fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    } catch {
      /* temp directory may still be held briefly on Windows */
    }
  }

  const probedRows = rows.filter((row) => row.verdict !== 'skipped');
  const knownRows = probedRows.filter((row) => row.nodeKnown !== false);
  const coveredRows = knownRows.filter((row) => row.verdict === 'covered');
  const mismatchRows = knownRows.filter((row) => row.verdict === 'mismatch');
  const missingRows = knownRows.filter((row) => row.verdict === 'missing');
  const unknownRows = probedRows.filter((row) => row.verdict === 'node-unknown');
  const skippedRows = rows.filter((row) => row.verdict === 'skipped');
  const baselineRows = knownRows.filter((row) => row.baselineMatch !== null);
  const baselineBad = baselineRows.filter((row) => row.baselineMatch === false);
  const messageRows = knownRows.filter((row) => row.messageEqual !== null);
  const messageBad = messageRows.filter((row) => row.messageEqual === false);

  const coveragePct = knownRows.length ? round((coveredRows.length / knownRows.length) * 100, 1) : 0;
  const contractCoveragePct = round((coveredRows.length / names.length) * 100, 1);
  const outcomeCounts = {};
  for (const row of coveredRows) {
    const key = row.node.exit === 0 ? 'exit0' : row.node.code || `exit${row.node.exit}`;
    outcomeCounts[key] = (outcomeCounts[key] || 0) + 1;
  }
  const sortedOutcomes = Object.fromEntries(
    Object.entries(outcomeCounts).sort((a, b) => b[1] - a[1]),
  );

  const report = {
    schema: SCHEMA,
    generatedAt: startedAt,
    finishedAt: new Date().toISOString(),
    harness: {
      node: process.version,
      platform: process.platform,
      arch: process.arch,
      nodeCli: rel(nodeCli),
      nodeCliVersion,
      rustBin: { ...fileMeta(rustBin), version: rustVersion },
      workdir: '<repo>',
    },
    contract: {
      path: rel(contractPath),
      schema: contract.schema || null,
      totalCommands: names.length,
      counts: contract.counts || null,
    },
    isolation: {
      bbHome: '<BB_HOME>',
      deadPort: port,
      env: {
        BB_HOME: '<BB_HOME>',
        BB_PORT: String(port),
        BB_AUTO_START: '0',
        BB_NO_PROBE: '1',
        DSH_HOME: '<BB_HOME>/dsh-home',
      },
      inheritedBBEnvRemoved: true,
    },
    filters: {
      only,
      limit,
      include: [...include],
      includeIgnored,
      skip: [...extraSkip],
    },
    totals: {
      contractCommands: names.length,
      selected: selected.length,
      skipped: skippedRows.length,
      probed: probedRows.length,
      nodeKnown: knownRows.length,
      covered: coveredRows.length,
      mismatches: mismatchRows.length,
      missing: missingRows.length,
      nodeUnknown: unknownRows.length,
      coveragePct,
      contractCoveragePct,
      outcomes: sortedOutcomes,
    },
    baseline: {
      compared: baselineRows.length,
      matched: baselineRows.filter((row) => row.baselineMatch === true).length,
      mismatched: baselineBad.map((row) => ({
        command: row.command,
        contract: row.contract,
        node: { exit: row.node.exit, code: row.node.code },
      })),
    },
    messages: {
      compared: messageRows.length,
      equal: messageRows.filter((row) => row.messageEqual === true).length,
      different: messageBad.length,
      informational: true,
      examples: messageBad.slice(0, 12).map((row) => ({
        command: row.command,
        node: row.node.message,
        rust: row.rust.message,
      })),
    },
    excluded: skippedRows.map((row) => ({
      command: row.command,
      reason: row.reason,
      detail: row.detail,
    })),
    mismatchList: [...mismatchRows, ...missingRows].map((row) => ({
      command: row.command,
      verdict: row.verdict,
      reason: row.reason,
      node: { exit: row.node.exit, code: row.node.code },
      rust: { exit: row.rust.exit, code: row.rust.code },
    })),
    rows,
  };

  let reportWriteError = null;
  if (!noOut) {
    try {
      fs.mkdirSync(path.dirname(outPath), { recursive: true });
      fs.writeFileSync(outPath, JSON.stringify(report, null, 2) + '\n', 'utf8');
      report.reportPath = rel(outPath);
    } catch (error) {
      reportWriteError = String((error && error.message) || error);
      report.reportWriteError = reportWriteError;
      report.reportPath = null;
    }
  } else {
    report.reportPath = null;
  }

  if (asJson) {
    process.stdout.write(JSON.stringify(report, null, 2) + '\n');
  } else {
    writeHuman(report);
  }

  if (probedRows.length === 0) {
    process.exitCode = 2;
  } else if (mismatchRows.length || missingRows.length || unknownRows.length) {
    process.exitCode = 1;
  } else {
    process.exitCode = 0;
  }
}

function writeHuman(report) {
  const lines = [];
  lines.push('CLI parity matrix: Node vs Rust');
  lines.push(`contract : ${report.contract.path} (${report.contract.totalCommands} commands)`);
  lines.push(
    `selected : ${report.totals.selected} (only=${report.filters.only.join(',') || 'all'}, limit=${report.filters.limit ?? 'none'})`,
  );
  if (report.excluded.length) {
    lines.push(
      `excluded : ${report.excluded.length} (${report.excluded
        .map((item) => `${item.command}:${item.reason}`)
        .join(', ')})`,
    );
  }
  lines.push(
    `probed   : ${report.totals.probed}; node-known ${report.totals.nodeKnown}; node-unknown ${report.totals.nodeUnknown}`,
  );
  lines.push(
    `covered  : ${report.totals.covered} (${report.totals.coveragePct}% of known; ${report.totals.contractCoveragePct}% of contract)`,
  );
  lines.push(
    `mismatch : ${report.totals.mismatches}; missing ${report.totals.missing}`,
  );
  const outcomes = Object.entries(report.totals.outcomes || {});
  if (outcomes.length) {
    lines.push(`outcomes : ${outcomes.map(([key, count]) => `${key}=${count}`).join(', ')}`);
  }
  lines.push(
    `baseline : ${report.baseline.matched}/${report.baseline.compared} Node probes match contract nodeExit/nodeCode`,
  );
  lines.push(
    `messages : ${report.messages.equal}/${report.messages.compared} equal (informational, not part of the verdict)`,
  );
  if (report.mismatchList.length) {
    lines.push('');
    lines.push('mismatches / missing:');
    for (const item of report.mismatchList) {
      lines.push(
        `  - ${item.command}: [${item.verdict}:${item.reason}] node=exit ${item.node.exit}/code ${item.node.code || '-'}; rust=exit ${item.rust.exit}/code ${item.rust.code || '-'}`,
      );
    }
  }
  if (report.messages.examples.length) {
    lines.push('');
    lines.push('message differences (first examples):');
    for (const item of report.messages.examples.slice(0, 6)) {
      const nodeText = item.node.length > 72 ? item.node.slice(0, 69) + '...' : item.node;
      const rustText = item.rust.length > 72 ? item.rust.slice(0, 69) + '...' : item.rust;
      lines.push(`  - ${item.command}`);
      lines.push(`      node: ${nodeText}`);
      lines.push(`      rust: ${rustText}`);
    }
  }
  if (report.excluded.length) {
    lines.push('');
    lines.push('excluded:');
    for (const item of report.excluded) lines.push(`  - ${item.command}: ${item.detail}`);
  }
  lines.push('');
  lines.push(`report: ${report.reportPath || '(not written)'}`);
  if (report.reportWriteError) lines.push(`report write error: ${report.reportWriteError}`);
  process.stdout.write(lines.join('\n') + '\n');
}

function skip(message, code) {
  const payload = {
    schema: SCHEMA,
    generatedAt: new Date().toISOString(),
    verdict: 'SKIP',
    reason: message,
  };
  if (argv.includes('--json')) process.stdout.write(JSON.stringify(payload, null, 2) + '\n');
  else process.stderr.write(`[matrix-cli] ${message}\n`);
  process.exitCode = code;
  return undefined;
}

main().catch((error) => {
  process.stderr.write(`[matrix-cli] fatal: ${error && error.stack ? error.stack : error}\n`);
  cleanupChildren();
  process.exitCode = 1;
});
