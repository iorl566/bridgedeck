# BridgeDeck Rust Migration — Executive Summary (English)

- Date: 2026-12-01
- Plan: `docs/RUST-MIGRATION-PLAN.md` (v1.0) · Phase plans/reports: `docs/PHASE0..3-*.md`
- Full evidence table: `docs/MIGRATION-SCORECARD.md` · Operations/rollback: `docs/MIGRATION-RUNBOOK.md`

---

## 1. What this is

BridgeDeck is a local browser-automation bridge: an MV3 extension plus a local daemon/CLI/MCP server.
This migration rebuilds the **non-extension core** (CLI, daemon, MCP server, protocol, IPC) in Rust,
while **the browser extension stays TypeScript**. Goal: strictly beat BrowserSkill (BSK) 0.6.0 on
startup, package size, RPC latency, concurrency, reliability, security, MCP surface, and release ergonomics —
without copying BSK's architectural mistakes.

**Default paths are unchanged.** `bridge` still resolves to the Node CLI, MCP still runs the Node server,
and every Rust binary is opt-in behind an environment switch. Nothing is tagged, published, or released.

---

## 2. Delivered

| Area | Artifact | Status |
| --- | --- | --- |
| Contract freeze (single source) | `protocol/{methods,tools,errors,features,mcp-tools,recovery-playbook,status-template}.json` + `tools/*freeze.mjs` with `--check` drift gates | ✅ |
| Rust CLI frontend | `crates/bb-cli` + `crates/bb-client` — **129/133 commands** byte-compatible with Node (97%), `E_UNKNOWN_METHOD = 0` | ✅ G1 |
| Rust MCP server | `crates/bb-mcp` — **100 tools**, byte-identical contract with Node, JSON-RPC 2.0 over stdio | ✅ G2 |
| Rust daemon (shadow) | `crates/bb-core` (session state machine, lease, queue) + `crates/bb-daemon` (HTTP `/health`, `/rpc`, `daemon.json`, audit JSONL) | ⚠️ G3 PARTIAL |
| Audit log | `crates/bb-audit` — Node-compatible `audit/YYYY-MM-DD.jsonl` | ✅ |
| SBOM | `tools/sbom.mjs` → CycloneDX 1.5, 29 components, drift-gated | ✅ |
| Differential harnesses | `tools/migration/{diff-replay,diff-mock,diff-mcp,diff-daemon,diff-cli-matrix(-daemon),daemon-soak,startup-spike,startup-floor,warm-*,mcp-bench,concurrency-compare,fuzz-inputs,reproducible-build,drill-switches,release-check,final-evidence,acceptance,verify-all,gate}.mjs` | ✅ |
| Safety rails | `ci/check-bb-home.mjs` (prevents writing into the user profile), `ci/rust/local-gate.ps1` (ASCII-path + rust-lld link workaround) | ✅ |

Rust test count: **450**. One-command acceptance: `node tools/migration/verify-all.mjs` → **19/19 PASS**.
Full gate: **31 steps**, `PASS-WITH-SKIP` (30 PASS; `cargo-deny`/`cargo-audit` are SKIP because the tools are not installed locally — SKIP is never reported as PASS).

---

## 3. Measured vs BSK 0.6.0 (real binaries)

| Metric | BridgeDeck (Rust) | BSK 0.6.0 | Ratio | Verdict |
| --- | --- | --- | --- | --- |
| Cold start `--version` p50 | **7.42 ms** | 16.23 ms | **0.457×** | ✅ meets ≤50% target (thin margin: process-start floor) |
| Startup floor (minimal Rust hello) | **6.96 ms** vs bb-cli **6.48 ms** | — | — | ✅ at the OS process-start floor |
| Warm `status --json` p50 | **13.70 ms** | 15.97 ms | **0.86×** | ❌ misses ≤50% target (0.66–0.86× across runs) |
| Daemon RPC p50 / p99 | **0.95 / 2.36 ms** (median of 3×10k) | Node baseline 1.16 / 2.38 ms | **0.82×** | ✅ meets ≤10 ms; slightly ahead of Node |
| Concurrency (N=32, two rounds) | wall **0.93×**, single-process p50 **1.04×**, 0 failures | same harness | ≈ par | ❌ target ≥2× not met |
| MCP startup p50 | **14.49 ms** | — (Node 127.17 ms) | 0.11× | ✅ |
| MCP RSS | **7.64 MiB** | — (Node 59.47 MiB) | 0.13× | ✅ |
| Binary size | **2.27 MB** (3 binaries) | 26.26 MB (1 binary) | **11.6× smaller** | ✅ (feature surface now broader: 133 cmds / 165 methods / 100 tools vs 56 / 77 / 11) |
| MCP tools contract | **100/100 identical** (name/order/schema/annotations/approval) | — | — | ✅ superset (100 vs 11 action tools) |
| MCP parameter surface | **221/384 (57.6%)** of BSK params | 384 | — | ❌ not a superset (22 params need extension TS work) |
| Reliability | **6,504,133 requests / 0 failures**; handles Δ0, threads Δ≤3, RSS ≤+0.74 MiB; includes a **90-minute** soak (6.26M requests) | — | — | ⚠️ 72 h soak still not done |
| Security | input fuzz PASS (200 argv + malformed WS frames); reproducible builds PASS (byte-identical); SBOM 29 components | — | — | ⚠️ no coverage-guided fuzz / cargo-deny unavailable |

**Measurement caveat:** BSK waits for a browser by default (`BSK_BROWSER_WAIT_MS`); with the default and no
extension installed, its `status` takes ≈5.06 s. We report 16.26 ms with the wait disabled — claiming a
"450× speedup" against the default would be measuring the environment, not the product.

---

## 4. What is NOT done

| Item | Why |
| --- | --- |
| G3 72-hour soak | Not possible in this environment (no continuous 72 h run). G3 therefore stays **PARTIAL**; Phase 4 (canary) not started. |
| G4 canary / G5 GA | Require real users and permission to publish/tag — both explicitly out of scope here. Release readiness is verified by `tools/migration/release-check.mjs` → **READY** (nothing tagged/published; default release path untouched). |
| MCP parameter-surface superset | **Tool surface is now a superset (100 tools)**, and 4 parameter groups were added for real (`timeout_ms`, `settle_ms`, `click.capture_id/image_x/image_y`, `reload.hard`). Coverage is **221/384 (57.6%)**. The remaining 22 parameters each require **extension TypeScript feature work** (verified per handler — most "already supported" hits were false positives), not just contract edits. |
| Composite MCP tool orchestration | 4 allowlisted items; best done after `bb-core` matures so the state machine is reused rather than duplicated. |
| Coverage-guided fuzz | Not possible offline (no cargo-fuzz); replaced by a black-box input fuzz that runs in the gate. |
| Warm-latency 50% target | Measured 0.66–0.86×. Cold start is already at the process-start floor (proved by comparing against a minimal Rust binary), so warm latency is dominated by daemon round-trips, not CLI startup. |

---

## 5. How to verify (reproducible)

```powershell
# 0) one-command acceptance: 19 checks (contracts, docs, MCP/Node/extension tests, Rust build+tests, gate, release)
node tools/migration/verify-all.mjs

# 1) everything (contracts, SBOM, Rust gate, CLI/MCP/daemon diffs, perf)
node tools/migration/gate.mjs

# 2) switch & rollback drill (10 checks, proves opt-in and clean rollback)
node tools/migration/drill-switches.mjs

# 3) individual evidence
node tools/migration/startup-spike.mjs --n=40   # cold start vs BSK 0.6.0
node tools/migration/warm-bsk.mjs               # BSK warm baseline
node tools/migration/warm-rust.mjs              # full-Rust warm path
node tools/migration/daemon-soak.mjs --node-too # RPC p50/p95/p99 + leak check
node tools/migration/diff-mcp.mjs               # MCP contract parity
```

Every differential harness has a `--self-check` (Node vs Node must match) and supports `--inject-diff`
to prove it can actually detect drift.

---

## 6. Design principles kept

1. **No hand-written contract tables** — tools, methods, errors, recovery playbooks, and status blocks are frozen from the single source and drift-gated.
2. **Explicit allowlists** — every accepted divergence is declared with a reason (`tools/migration/diff-*-allowlist.json`); undeclared drift fails the gate.
3. **Honest measurement** — SKIP is never reported as PASS; partial gates stay partial; unattainable targets are named.
4. **Fail loudly** — unsupported commands exit 2, unimplemented MCP capabilities are not advertised, and the Rust daemon refuses the Node default port range before binding.
