# TUI-pinned-prompt-frame-cost — Reuse pinned-prompt transcript layout

Status: COMPLETE
Owner/session: cursor/tui-frame-build-cost-c925
Last updated: 2027-01-02

## Goal

A warm TUI frame for a long transcript at 200x60 no longer rebuilds conversation content solely to place the pinned user prompt. Drawn snapshots stay byte-identical.

## Non-Goals

- Undo-tick I/O from open PR #113.
- Theme-fallback cell walks from open PR #123.
- Activity-row display caches from open PR #113.
- Approvals, `src/permission.rs`, sandbox, or `evaluate_harness`.

## Evidence and Current Behavior

- `paint_pinned_prompt` in `src/tui/render.rs` calls `pinned_prompt_text` on every conversation paint.
- Before this change, `pinned_prompt_text` rebuilt `conversation_content` with markdown, tool cards, and activity rows, without the transcript markdown memo.
- Captured first profile on this host, 160 messages, 80 markdown/code replies, 80 tool cards, 200 completed activity rows, 200x60: first frame 145112 µs, warm median 25416 µs, full `conversation_content` 44784 µs, windowed `conversation_content` 10899 µs, `pinned_prompt_text` 11718 µs at viewport top 0 (`pinned=false`), markdown without memo 33366 µs. Layout builds stayed 1 before and after the warm frames.
- Second profile on the same fixture, sticky prompt at the bottom: first frame 143050 µs, warm median 26458 µs. Phase costs: windowed `conversation_content` 10821 µs, `pinned_prompt_text` 11042 µs, markdown without memo 31273 µs, theme-fallback walk 4025 µs, selectable capture 1895 µs, link scan 2790 µs.
- Open PR #113 measured 28-34 ms frames with 200 activity rows and cached activity display rows. Open PR #123 cut short-transcript paint by skipping the theme-fallback walk. Neither caches the pinned-prompt rebuild.

## Scope

Allowed files:
- `src/tui/render.rs`
- `src/tui/transcript_cache.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- Undo tick and `src/undo.rs`
- Theme-fallback paint loops
- `src/permission.rs`, sandbox, `evaluate_harness`

Runtime state affected: process-only pinned-prompt index on `TranscriptCache`.

## Design and Invariants

- `TranscriptCache` stores a pinned-prompt index keyed by the same layout inputs plus the pinned message window.
- A matching key reuses heights, prompt rows, and line text. Viewport scrolling only reruns sticky placement.
- Cache miss rebuilds `conversation_content` with the markdown memo, then stores the index.
- Prompt text, offsets, and snapshots stay the same.

## Milestones

### M1 — Baseline profile
- Reproduce a 200x60 long-transcript frame and record per-phase times.

### M2 — Cache the pinned-prompt index
- Add a failing reuse test, then reuse the index across frames.
- Keep snapshots identical.

## Acceptance Criteria

- A second `pinned_prompt_text` call with unchanged inputs does not rebuild conversation content.
- Invalidating the transcript rebuilds the pinned prompt and shows the new text.
- Existing pinned-prompt and fold tests stay green.
- `tui::render` snapshots stay unchanged.

## Validation

Focused: `pinned_prompt_reuses_cached_conversation_content`, `pinned_prompt_rebuilds_after_transcript_invalidate`, `frame_build_with_long_transcript_timing`, `renderer_folds_a_tool_run_and_pins_the_user_prompt`, `tui::render`.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`, `cargo test --locked --offline --bin ca`.
Manual/visual: snapshots must stay identical.
Blocked checks: record if install or codesign is unavailable.

## Progress

- [x] Confirmed main still rebuilds pinned-prompt content every frame.
- [x] Baseline timing recorded.
- [x] Reuse test failed before the cache (`pinned_builds` 1 then 2).
- [x] Cached pinned-prompt index.
- [x] Completion checks.

## Decisions

- Decision: Cache a pinned-prompt index rather than reuse the painted layout lines.
  Evidence: Paint builds content with `include_transient=true` and `group_activity=focused`. Pinned placement uses `false, false`.
  Consequence: Snapshot text stays on the previous placement inputs.

## Surprises and Discoveries

- Warm frames still spent about 11 ms in `pinned_prompt_text` after the transcript layout cache hit. Activity-row assembly was not the remaining cost.

## Recovery and Rollback

Revert the branch commits. No session or config format changes.

## Completion Record

Changed files: `src/tui/render.rs`, `src/tui/transcript_cache.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan.
Commands and results: `cargo build --locked --offline --bin ca` passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `python3 scripts/check-exec-plan.py docs/exec-plans/completed/TUI-pinned-prompt-frame-cost.md` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused tests passed: `pinned_prompt_reuses_cached_conversation_content`, `pinned_prompt_rebuilds_after_transcript_invalidate`, `frame_build_with_long_transcript_timing`, `renderer_folds_a_tool_run_and_pins_the_user_prompt`. `tui::render` finished 400 passed, 0 failed, 1 ignored with `NO_COLOR` unset and again with `NO_COLOR=1`. After the cache, three timing runs recorded first frames 154368, 135667, and 135712 µs, warm medians 15224, 14514, and 14508 µs, and pinned-prompt reuse 39, 32, and 33 µs. The first full `cargo test --locked --offline --bin ca` finished 5002 passed, 1 failed, 44 ignored: `automation::tests::recorded_delivery_prepares_cold_identity_inventory_without_repeating_execution` failed in parallel and passed in isolation. A second full run finished 5003 passed, 0 failed, 44 ignored. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: timing lines from `frame_build_with_long_transcript_timing`.
Remaining risks: a pinned-prompt cache miss still rebuilds windowed conversation content once. Warm frames still pay paint, link, and selectable-capture cost.
Harness updates: CONTINUITY, NEXT_STEPS, TESTING, INDEX.
