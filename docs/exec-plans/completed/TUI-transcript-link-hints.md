# TUI — Keyboard link hints in the transcript

Status: COMPLETE
Owner/session: cursor/transcript-link-hints-507f
Last updated: 2027-01-01

## Goal

A keyboard-only user can enter transcript link mode with `/links`, pick a visible safe link by hint, copy its sanitized destination, optionally open an `http`/`https` destination, and leave with Esc without changing the composer.

## Non-Goals

- No vedi/GPL source is copied.
- No automatic open or fetch.
- No change to approvals, `src/permission.rs`, sandbox, or `evaluate_harness`.
- No status-line field changes and no `/diff` inspect-key changes.
- `file` and `mailto` destinations can be copied when they pass `safe_link_destination`; they are never opened.

## Evidence and Current Behavior

- Markdown links are stored per layout as `Vec<crate::markdown::MarkdownLink>` (`src/tui/transcript_cache.rs` `Layout.links`, `src/markdown.rs` `MarkdownLink`).
- `apply_hyperlinks` (`src/tui/render.rs`) wraps matching label cells in OSC 8 when `state.terminal_hyperlinks_supported` is set. Matching scans the drawn buffer for the sanitized label graphemes.
- `safe_link_destination` (`src/terminal_awareness.rs`) allows `http`/`https` with a host, `mailto`, and workspace-contained `file` paths. Control characters, over-long values, `javascript:`, and `file` paths outside the workspace are rejected.
- Mouse drag copies through `copy_text_to_clipboard_or_osc52` (`src/tui/input.rs`). There is no `/links` command and no keyboard path that lists, copies, or opens transcript destinations.
- Clipboard failure already uses `Clipboard unavailable; nothing was copied`.

## Scope

Allowed files:
- `src/tui/link_hints.rs` (new)
- `src/tui/mod.rs`, `src/tui/transcript_cache.rs`, `src/tui/render.rs`, `src/tui/input.rs`
- `src/tui/input_tests.rs`, `src/tui/render_tests.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`
- `src/app.rs`, `src/main.rs`
- `src/tui/snapshots/` for the link-mode snapshot and the command-discovery count
- `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/USER_GUIDE.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- Status-line field rendering owned by open PR #70
- `/diff` inspect keys owned by open PR #69
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected:
- Process-only `AppState.transcript_link_mode` and cached visible-link hits. Nothing is written to the session or sent to the model.

Interfaces and dependencies:
- `/links` slash command
- `safe_link_destination`
- `copy_text_to_clipboard_or_osc52`
- Platform opener (`/usr/bin/open` or `xdg-open`) with the URL as a single argument, never a shell string

## Design and Invariants

1. `/links` enters link mode. Composer text and cursor stay unchanged.
2. Visible links come from the last drawn transcript buffer plus cached layout links. Matching reuses the same label scan as `apply_hyperlinks`.
3. Only destinations that pass `safe_link_destination` receive hints. Hints are `a`…`z`, then `aa`…, in display order, de-duplicated by sanitized destination.
4. Type the hint to select. `c` copies the sanitized destination. `o` or Enter opens only `http`/`https`. Esc leaves link mode.
5. Link mode never sends to the model and never fetches the URL.
6. Opening is user-initiated, uses `Command` argv, and refuses `file` and `mailto`.

## Milestones

### M1 — Characterization and failing tests
- Add focused tests for hint order, unsafe destinations, copy, Esc, visible-row filtering, and a render snapshot.
- Expected: tests fail before the mode exists.

### M2 — Link mode
- Collect, hint, paint, copy, optional open, Esc.
- Expected: focused tests pass.

### M3 — Validation and harness
- `cargo fmt --all -- --check` and focused `cargo test --locked --offline --bin ca` filters.
- Record pre-existing pyramid/clippy failures. Do not run the post-task install on this host.

## Acceptance Criteria

- Hint assignment is stable and in display order.
- `javascript:`, control characters, and `file` outside the workspace get no hint.
- Selecting a hint and pressing `c` passes exactly the sanitized destination to a fake clipboard function.
- Esc exits and leaves composer content and cursor unchanged.
- Narrow terminal and scrolled transcript: hints only for visible rows.
- Render snapshot of link mode.
- `/links` is one FEATURE_MAP row.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca link_hint`
- `cargo test --locked --offline --bin ca transcript_link`
- `cargo test --locked --offline --bin ca every_command_id_is_one_feature_map_row`

Completion:
- Same focused filters after the last edit.

Manual/visual:
- Snapshot covers the drawn hints. A live terminal session is not required for this PR.

Blocked checks:
- `python3 scripts/check-pyramid.py` currently fails on pre-existing comment ceilings in `src/agent/subagent.rs` and `src/main.rs`.
- Clippy currently fails on findings in untouched files.

## Progress

- [x] Inspected current hyperlink, layout, clipboard, and slash-command paths.
- [x] Focused tests.
- [x] Link mode implementation.
- [x] Focused validation recorded.

## Decisions

- Decision: Enter with `/links` rather than a composer key.
  Evidence: A letter key would collide with typing. `/copy` is the existing keyboard copy command.
  Consequence: FEATURE_MAP and `CommandId` gain one row.
- Decision: Include explicit `o`/Enter open for `http`/`https` only.
  Evidence: The brief allows optional open with those constraints.
  Consequence: `file` and `mailto` stay copy-only.
- Decision: Reuse `apply_hyperlinks` label matching on the drawn buffer.
  Evidence: OSC 8 already locates labels that way, including wrapped rows.
  Consequence: Hints appear only on currently visible matched cells.
- Decision: Keep OSC 8 wrapping sequential after extracting `match_label_cells`.
  Evidence: A later identical label must still match the next visible occurrence after the first cells gain escape bytes.
  Consequence: Hint collection still scans the pre-OSC8 buffer.

## Surprises and Discoveries

- `apply_hyperlinks` skips a label that maps to two destinations, and it matches only the first remaining visible occurrence of that label.
- Render holds `&AppState` and `TranscriptCache::render` already holds `inner.borrow_mut()`, so visible-link hits are stored on that same `Inner` rather than through a second borrow.
- Hint paint overlays the first cells of the matched label, so the snapshot shows `aocs` / `buide` for `docs` / `guide`.
- Adding `/links` changes the command-discovery snapshot count from 119 to 120.

## Recovery and Rollback

Idempotence: tests and `/links` can be repeated. Opening a URL is a user action and is not retried automatically.
Recovery: revert the feature branch. No session format or config migration is involved.

## Completion Record

Changed files: `src/tui/link_hints.rs`, `src/tui/mod.rs`, `src/tui/transcript_cache.rs`, `src/tui/render.rs`, `src/tui/input.rs`, `src/tui/input_tests.rs`, `src/tui/render_tests.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/tui/snapshots/ca__tui__render_tests__transcript_link_mode.snap`, `src/tui/snapshots/ca__tui__render_tests__command_discovery.snap`, `src/app.rs`, `src/main.rs`, `docs/USER_GUIDE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results:
- `cargo fmt --all -- --check` passed.
- `cargo test --locked --offline --bin ca link_hint -- --test-threads=1` passed: 4.
- `cargo test --locked --offline --bin ca transcript_link -- --test-threads=1` passed: 6.
- `cargo test --locked --offline --bin ca every_command_id_is_one_feature_map_row -- --test-threads=1` passed: 1.
- `cargo test --locked --offline --bin ca osc8_links_are_sanitized -- --test-threads=1` passed: 1.
- `cargo test --locked --offline --bin ca command_palette_snapshots -- --test-threads=1` passed: 2.
- `cargo test --locked --offline --bin ca tui::commands -- --test-threads=1` passed: 63.
- `python3 scripts/check-pyramid.py` was not re-run; it currently fails on the pre-existing `src/agent/subagent.rs` and `src/main.rs` comment ceilings.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` was not re-run; it currently fails on findings in untouched files.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run: this task asked for fmt and focused tests, and this host has no `codesign` and no installed `ca`.
Artifacts: link-mode snapshot at `src/tui/snapshots/ca__tui__render_tests__transcript_link_mode.snap`.
Remaining risks: two-letter hints appear only after 26 visible destinations; a live opener was not exercised.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/USER_GUIDE.md`.
