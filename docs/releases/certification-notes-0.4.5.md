# Certification notes — BridgeDeck 0.4.5

## What's new in 0.4.5

- Protocol floor raised to **2.0** (older extensions are rejected at handshake with a clear message).
- MCP server now exposes **100 tools**; new wire method `record.await` for waiting on a recording to finish/export.
- Cooperation controls: `matchText` accepts multiple strings, `contextLines` defaults to 12 (max 20).
- Page observation: `observe --vom` occlusion rules refined (multi-region coverage, html/body/main text containers excluded from occlusion decisions).
- Read/expect text no longer strips page content incorrectly; script/style/template/noscript are stripped from extracted text.
- Screenshot: capture timeout budget and per-tile format/quality; long screenshots resume from sealed tiles.
- Session controls: `session start --minimized` and `open --reuse-window` are forwarded to the extension.
- In-page control card refreshed (status icons per state, readable contrast, reduced motion); the "Pause Agent" / "Stop task" controls behave unchanged.

## Permission justification

No new permissions were added in 0.4.5. The extension still requires:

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

## Notes for reviewers

- All automation is user-initiated; there is no background browsing, no analytics, and no remote upload of page content.
- The daemon listens on 127.0.0.1 only; the extension connects to it through a local WebSocket with a per-install token.
- Test credentials are not required; the extension can be exercised against any public page such as https://example.com.
