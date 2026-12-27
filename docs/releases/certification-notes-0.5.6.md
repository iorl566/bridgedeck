# Certification notes — BridgeDeck 0.5.6

## What's new in 0.5.6

- **Incremental page observation** for `sync`, `step`, and `plan`: emits a compact `@vom-diff 1` delta against the previous baseline, with full-page baselines kept under `<BB_HOME>/vom-baseline.json`; `sync --start-line` and `--find` support line/needle selection.
- **Compact observations by default** for `step` and `plan` with a 4 KiB soft / 6 KiB hard budget; `--full` returns the full observation and `--save-full` stores it.
- **Recorded network trace**: `record start --capture-network` collects HTTP requests, associates them with steps within a 500 ms window, writes `trace.requests` with `step_id`, method, redacted URL and status, and reports `requests_dropped`.
- **Diagnostics export**: `diagnostics export --output <zip>` writes redacted `diagnostics.json`, `daemon.log`, and `README.txt`.
- **Redaction and validation**: private-key and passphrase fields are redacted; `view` with an empty `--find` returns an argument error.
- **VOM noise reduction**: pictographic icon glyphs (PUA) are stripped, empty unnamed passive containers and empty alerts are pruned, single-select native `<select>` options are folded, `search` landmarks no longer derive names from child text, and icon-only controls fall back to title/alt.
- **Firefox**: standard and Enhanced modes, plus the daemon-hosted Enhanced mode, verified on Firefox 162 and Firefox ESR 153.

## Permission justification

No new permissions were added in 0.5.6. The extension uses:

- `debugger`: attach to the active tab while the agent works, to read the page and drive actions.
- `tabs` / `scripting`: create and operate agent tabs, inject the in-page overlay.
- `storage`: persist settings, pairing state, and session preferences.
- `downloads`: save screenshots, PDFs, videos, and extracted data requested by the user.
- `webNavigation`: observe navigation for session state and page-load settlement.
- `declarativeNetRequest`: apply user-requested request rules (fulfill/block) during debugging sessions.
- `tabCapture` / `offscreen`: record tab video without opening a visible capture window.
- `tabGroups`: keep agent tabs grouped and route new tabs to the correct window.
- `alarms` / `notifications` / `idle` / `windows`: schedule limits, show user-visible status, and keep the agent window organized.
- `<all_urls>` host access: the agent may be pointed at any site the user chooses; access is only used after the user starts a session.

## How to test

1. Install the extension and open its popup; click "Connect" to start the local daemon (`bridge daemon start` from the CLI package or the Windows installer).
2. Click "Start session"; an agent tab opens and the in-page control card appears with "Pause Agent" / "Stop task".
3. Ask the agent to observe the page (`bridge observe`), click a link, and take a screenshot (`bridge screenshot`); verify the screenshot is saved.
4. Run `bridge sync` twice on a page and verify the second response contains `@vom-diff 1`; run `bridge sync --find` and `bridge sync --start-line 1 --line-count 5`.
5. Run `bridge step --action click --selector "a"` and verify the compact observation; add `--full` to expand.
6. Start `bridge record start --capture-network`, perform a click that triggers a local fetch, stop and export the trace; verify `trace.requests` entries are redacted and carry `step_id`.
7. Run `bridge diagnostics export --output diag.zip` and inspect `diagnostics.json`, `daemon.log`, `README.txt` for secret redaction.
8. Use "Pause Agent" to stop automation; the in-page control card switches to paused. "Stop task" ends the session.

## Notes for reviewers

- All automation is user-initiated; there is no background browsing, no analytics, and no remote upload of page content.
- The daemon listens on 127.0.0.1 only; the extension connects over a local WebSocket with a per-install token.
- Network capture is limited to requests observed during an explicit record session and is stored locally with URLs redacted in the exported trace.
- Test credentials are not required; the extension can be exercised against any public page such as https://example.com.
