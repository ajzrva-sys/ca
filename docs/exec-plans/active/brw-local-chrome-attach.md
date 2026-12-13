# BRW-local-chrome — Loopback Chrome attach, screenshot card, and takeover

Status: ACTIVE
Owner/session: cursor/local-chrome-attach-84a7
Last updated: 2026-12-11

## Goal

`ca` can attach to a Chrome the user already signed into, over a literal loopback CDP port, show a compact TUI card for that attachment and the latest screenshot, and hard-pause every model browser action until the user releases the browser.

## Non-Goals

- No embedded browser window and no general desktop control.
- No password scraping. `browser_vault` stays mandatory for saved logins.
- No weakening of the per-navigation network approval gate.
- No attach to a non-loopback debugging endpoint, including hostnames.

## Evidence and Current Behavior

- `src/browser.rs` `BrowserManager::start` launches an ephemeral Chromium unless `CA_BROWSER_CDP_URL` or `~/.config/ca/browser.toml` `cdp_url` is set.
- `discover_page_socket` accepts only a numeric loopback websocket on the launched port. `configured_socket_url` accepts any `ws`, `wss`, `http`, or `https` URL, including a remote host. Source fact.
- `RunningBrowser` records a `JobOwner`. A different owner gets `WrongOwner`. There is no user pause flag.
- `src/tui/render.rs` draws the conversation, notice, activity, pin or group card, composer, identity, and key row. It does not draw browser state.
- `browser_vault` fill types a saved login only when the page origin matches, and the password is not returned to the model.

## Scope

Allowed files:
- `src/browser.rs`
- `src/browser_vault.rs`
- `src/agent/registry.rs`
- `src/tui/render.rs`
- `src/tui/render_tests.rs`
- `src/tui/commands.rs`
- `src/tui/FEATURE_MAP.md`
- `src/main.rs`
- `docs/.INDEX.md`
- `docs/CONFIGURATION.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- approval classification changes
- session file format

Runtime state affected:
- Process-local browser session, pause flag, and card snapshot. No config or session files are written by this change.
- `/browser take` and `/browser release` change that process-local pause flag.

Interfaces and dependencies:
- `browser` and `browser_exec` tool descriptions
- `cdp_url` in `~/.config/ca/browser.toml` and `CA_BROWSER_CDP_URL`
- Chrome `DevToolsActivePort` under the user profile directory
- `/browser take|release`

## Design and Invariants

- Explicit `cdp_url` wins. It must be a literal loopback IP (`127.0.0.0/8` or `::1`) with no userinfo. Hostnames, including `localhost`, are refused. A refused endpoint does not fall through to discovery or a launch.
- Otherwise `ca` reads `DevToolsActivePort` from the standard Chrome and Chromium profile directories and connects only to `http://127.0.0.1:<port>`. The websocket returned by `/json/list` must be loopback on that same port. HTTP clients use no proxy and no redirects.
- If neither source exists, start still launches the ephemeral Chromium.
- Attaching does not kill the user's Chrome. Only a launched child is in a process group that `ca` terminates.
- Network blocking and per-navigation approval stay as they are. `browser_vault` still fills secrets.
- Pause lives on the browser session next to the session name. While it is set, `execute`, `capture_image`, `fill_login`, `claim_session`, and vault fill return `waiting for user to release browser`. Release is only `BrowserManager::release`, reached from `/browser release`. The model has no tool that clears the pause.
- The TUI card is absent until a browser is attached or the user has taken it. It shows the attachment, endpoint, page title and URL, pause line, and the latest screenshot's width, height, byte size, and a one-row luminance preview.

## Milestones

### M1 — loopback attach
- Refuse non-loopback endpoints and attach a discovered DevTools port.
- Validation: `cdp_endpoints_reject_non_loopback_authorities`, `http_target_list_cannot_escape_the_loopback`, `configured_remote_endpoint_does_not_fall_through_to_discovery`, `discovered_devtools_port_attaches_over_loopback`.

### M2 — takeover
- Pause and release gate model actions.
- Validation: `user_takeover_blocks_model_actions_until_release`.

### M3 — TUI card and command
- Compact card and `/browser take|release`.
- Validation: `browser_card_shows_attachment_pause_and_screenshot_preview`, `every_command_id_is_one_feature_map_row`.

## Acceptance Criteria

- A non-loopback `cdp_url` fails before a socket is opened and does not launch or discover another browser.
- A `DevToolsActivePort` of `P` attaches to `127.0.0.1:P` and the card names local Chrome, the page, and that endpoint.
- After take, snapshot, navigate, screenshot, close, capture, fill, and claim all return `waiting for user to release browser`. After release, snapshot works again.
- The focused TUI render contains the endpoint, the waiting line, the page, and the screenshot width, height, byte size, and preview. An idle render does not add that card.
- Existing network denial and owner checks still fail closed.

## Validation

Focused:
- `python3 scripts/check-change.py` with the selectors named above.

Completion:
- `./scripts/verify.sh`

Manual/visual:
- Not run. No local signed-in Chrome in this session.

Blocked checks:
- Recorded after the commands run.

## Progress

- [x] M1 loopback attach
- [x] M2 takeover pause
- [x] M3 TUI card and `/browser`
- [x] Focused check `scratch/check-change/runs/20261212T151444Z-17092/report.json`
- [ ] `./scripts/verify.sh`

## Decisions

- Decision: literal loopback IPs only.
  Evidence: `discover_page_socket` already requires `IpAddr::is_loopback`.
  Consequence: `localhost` is refused so a hosts-file alias cannot leave the machine.
- Decision: pause is checked at the model action boundary, and `Network.setBlockedURLs` is not itself paused.
  Evidence: navigation unblocks the network and must re-block even if the user takes over mid-navigation.
  Consequence: an action that already passed the gate can finish its re-block. The next model action waits.
- Decision: the card reads a snapshot, with a test-only thread-local override.
  Evidence: render tests share a process and run in parallel.
  Consequence: render tests do not toggle the process-wide browser pause.

## Surprises and Discoveries

- On Linux, `mode_t` and several `stat` fields are already the width of the casts in untouched files (`src/role_run.rs`, `src/workspace_materialization.rs`, `src/worktree.rs`, and `crates/ca-automation`). `cargo clippy -D warnings` reports those as `useless_conversion`, `unnecessary_cast`, or dead macOS-only helpers. Those files were left unchanged. The casts stay so macOS still widens narrower `mode_t` values.

## Recovery and Rollback

Idempotence: take and release can be repeated. Discovery reads profile files and does not write them.
Recovery: revert this branch. No session or config migration. A paused process-local flag disappears when the process exits.

## Completion Record

Changed files: `src/browser.rs`, `src/browser_vault.rs`, `src/agent/registry.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/main.rs`, `docs/.INDEX.md`, `docs/CONFIGURATION.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` exited 0. `python3 scripts/check-pyramid.py` exited 0. Focused `cargo test --bin ca` ran 10 tests and passed: loopback refusal, DevTools discovery, remote fallback refusal, takeover, screenshot card, idle card, command map, and the existing fake CDP lifecycle. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` exited 101. Every diagnostic is in an untouched file.
Artifacts: no new check-change receipt after the unrelated lint edits were removed. The earlier receipt `scratch/check-change/runs/20261212T151444Z-17092/report.json` included those edits and is not the final tree.
Remaining risks: `./scripts/verify.sh` lint stops on the pre-existing Linux `mode_t` casts and macOS-only helpers. A signed-in Chrome was not attached in this session.
Harness updates: `docs/.INDEX.md`, `docs/CONFIGURATION.md`, `CONTINUITY.md`, and `NEXT_STEPS.md`.
