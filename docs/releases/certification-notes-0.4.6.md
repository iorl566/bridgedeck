# Certification notes — BridgeDeck 0.4.6

## What's new in 0.4.6

- Recording: `Enter` and `Escape` are captured as keyboard `press` steps (autocomplete commit records `fill` → `press Enter` → `click`), and trace export / Trace Viewer display them with a possible-navigation hint.
- Replay: `bridge replay` now understands Trace v3 exports produced by `record export` (`click` / `hover` / `fill` / `press` / `select`); sensitive, untargetable, and tab-switch steps are skipped with an explicit reason.
- Web components: fill-focus occlusion checks and click target selection use the composed tree and per-layer shadow-root hit testing, so controls inside shadow roots and slotted content are clickable while real overlays still block input.
- Read limits: `read --max-nodes` / `--max-bytes` are enforced by the daemon (fields are trimmed from the tail under a UTF-8 byte budget, with `omittedNodes` / `truncated` / `limits` evidence).
- Page observation (VOM): options of single-select native `<select>` are folded into an `[options: ...]` marker, single-control passive `listitem` wrappers and empty unlabeled structural containers are pruned, reducing observation size without removing action targets.
- Error handling: `E_BROWSER` is preserved end to end instead of being folded into `E_INTERNAL`.

## Permission justification

No new permissions were added in 0.4.6. The extension still requires:

- `debugger`: attach to the active tab while the agent works, to read the page and drive actions.
- `tabs` / `scripting`: create and operate agent tabs, inject the in-page overlay.
- `storage`: persist user settings, pairing state, and session preferences.
- `downloads`: save screenshots, PDFs, videos, and extracted data requested by the user.
- `<all_urls>` host access: the agent may be pointed at any site the user chooses; access is only used after the user starts a session.

## How to test

1. Install the extension and open its popup; click "Connect" to start the local daemon (`bridge daemon start` from the CLI package or the Windows installer).
2. Click "Start session" — an agent tab opens and the in-page control card appears with "Pause Agent" / "Stop task".
3. Ask the agent to observe the page (`bridge observe`), click a link, and take a screenshot (`bridge screenshot`); verify the screenshot is saved.
4. Use "Pause Agent" to stop automation and the in-page control card should switch to the paused state; "Stop task" ends the session.
5. Optionally test long screenshot (`bridge screenshot --full-page`) on a long page and video recording (`bridge video start/stop`).
6. Optional: start a recording on a page with a form and press Enter in a field; export the trace and check that the `press Enter` step appears and replays.

## Notes for reviewers

- All automation is user-initiated; there is no background browsing, no analytics, and no remote upload of page content.
- The daemon listens on 127.0.0.1 only; the extension connects to it through a local WebSocket with a per-install token.
- Test credentials are not required; the extension can be exercised against any public page such as https://example.com.
