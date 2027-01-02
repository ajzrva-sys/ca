# MEM-long-session-rss — Cut retained memory for long sessions

Status: COMPLETE
Owner/session: cloud agent
Last updated: 2027-01-02

## Goal

Loading and resuming a long saved session keeps one live copy of conversation payloads. Provider request bytes and TUI snapshots stay the same.

## Non-Goals

- Undo-tick or activity-row caching (#113).
- Theme fallback or transcript paint cost (#123).
- Changing what is sent to the provider or shown on screen.
- Session on-disk format, approvals, `src/permission.rs`, sandbox, or `evaluate_harness`.
- Copying Rho source. Rho v3.45.0 is an idea source only: keep the selected live history, not extra copies.

## Evidence and Current Behavior

- `apply_session_state` clones `loaded.messages` into `state.messages`, then stores `loaded` on `state.current_session`. `memory_observer` counts both copies.
- History paging assigns `current.messages = state.messages.clone()`.
- `save_current_session` stores the snapshot, including message bodies, back onto `current_session`.
- `session_metadata_value` serializes the whole session, including messages, then drops the `messages` key. `metadata_session` rebuilds a session by JSON round-tripping loaded messages.
- TUI resume already pages 64 messages. Sending a message hydrates the full history (`request_full`).
- Transcript layout already windows messages and budgets styled blocks at 16 MiB. This plan leaves that cache alone unless measurement shows it is a steady-state retainer after the duplicate copies are gone.

## Scope

Allowed files:
- `src/main.rs` (load/save retainers, new test module declaration)
- `src/session.rs` (load/save peak copies)
- `src/memory_observer.rs` if accounting should ignore released session copies
- `src/long_session_memory_tests.rs` (new tests)
- `src/automatic_tasks.rs` if a save baseline reintroduces message bodies
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox, `evaluate_harness`
- #113 undo/activity files unless a compile requires a no-op
- #123 theme fallback paint path
- oracles, `reference/`, `ca-hrs-252/`

Runtime state affected: in-memory session copies only. Disk format unchanged.

## Design and Invariants

- Canonical live history stays `state.messages`.
- `current_session` keeps identity, `storage_binding`, and metadata. Message bodies are copied in only when a snapshot is written.
- Save still writes the same bundle bytes from `current_session_snapshot`.
- Failed save still keeps the previous `storage_binding`.
- Provider projection still clones from `state.messages`.

## Milestones

### M1 — Measure
- Synthetic session with 1,000+ turns, large tool results, diffs, image markers, subagent summaries.
- Record peak RSS, steady RSS, and payload estimates for paged resume, full hydrate, render, and request projection.

### M2 — Drop duplicate retainers
- Move or release session-side copies after load, page, and save.
- Stop JSON round-trips of message bodies on bundle load/save.

### M3 — Lock behavior
- Tests fail if a resumed session keeps a second full copy of tool output.
- Existing snapshot and request-byte tests stay unchanged.

## Acceptance Criteria

- After TUI resume and full hydrate, retained conversation payload is about one copy of live history, not two.
- `messages_for_request` bytes match the pre-change projection for the synthetic session.
- Rendered TUI text for the synthetic session matches the pre-change screen.
- Focused tests, fmt, pyramid, clippy `--bin ca --no-deps`, and `cargo test --locked --offline --bin ca` pass.

## Validation

Focused:
- `cargo test --locked --offline --bin ca long_session_memory -- --nocapture --test-threads=1`

Completion:
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo test --locked --offline --bin ca`

Manual/visual: not required if snapshots stay byte-identical.
Blocked checks: install/`codesign` on this host; `./scripts/verify.sh` unless requested.

## Progress

- [x] M1 baseline measurement
- [x] M2 retainer reduction
- [x] M3 tests and harness notes

## Decisions

- Decision: Keep live history on `AppState.messages` and treat `current_session` as identity plus save binding.
  Evidence: snapshot and save already copy from `state.messages`.
  Consequence: readers of `current_session.messages` must use `state.messages` or a snapshot.

## Surprises and Discoveries

- TUI resume is already paged; the long-session cost appears when history is fully hydrated.
- Bundle load JSON-round-trips every loaded message.
- Skipping that round-trip without `shrink_to_fit` raised live string capacity on the fixture from 10,301,996 to 11,727,596 bytes. Shrinking after attach restored the baseline live size.
- Screen hashes changed across runs until the fixture pinned the session UUID. The only differing line was the public session id.

## Recovery and Rollback

Revert the branch commits. Session files stay readable because the on-disk format does not change.

## Completion Record

Changed files: `src/main.rs`, `src/session.rs`, `src/automatic_tasks.rs`, `src/plan.rs`, `src/long_session_memory_tests.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`, this plan.
Commands and results: baseline and after measurements in `long_session_memory`; `cargo build --locked --offline --bin ca` passed; `cargo fmt --all -- --check` passed; `python3 scripts/check-pyramid.py` passed; `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed; `cargo test --locked --offline --bin ca` finished 5200 passed, 0 failed, 44 ignored after merging `main` at `aa5a4f9`.
Artifacts: pinned request SHA-256 `869f90add26dab4ae00d246ba3e51b9af822c1253eb6829c5f397dd9e3c537de`; pinned screen SHA-256 `fb10e957567d11ac2a8d462b8dd0061097fe811cf60ed197f5aeadf5a4c098ef`.
Remaining risks: `current_session.messages` now holds empty stubs, so any new reader of that field's content must snapshot from `state.messages`. Process RSS includes the test harness.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`.
