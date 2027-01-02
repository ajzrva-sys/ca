# TUI-activity-undo-tick — Off-tick undo I/O and cached activity rows

Status: COMPLETE
Owner/session: cursor/tui-activity-undo-tick-f942
Last updated: 2027-01-01

## Goal

The TUI tick and redraw never block on undo-file I/O, and unchanged activity rows are reused across frames. Frame-build time for 200 activity rows and 50 changed undo files is measured before and after.

## Non-Goals

- Narrow-worker host envelope from `docs/ca-next-recommendations.md` step 3.
- Tool-batch scheduling owned by open PR #99.
- Approvals, `src/permission.rs`, sandbox, or `evaluate_harness`.
- Snapshot text changes.

## Evidence and Current Behavior

- `src/main.rs` tick calls `UndoStack::schedule_external_hunk_reads`, which `fs::metadata`s recent agent receipts on the event loop. Changed files are then read with `spawn_blocking`.
- `refresh_external_hunks` stays the synchronous turn-start path.
- `publish_activity` already reuses an unchanged `Arc<AgentActivitySnapshot>`.
- `agent_activity_rows` in `src/tui/render.rs` still clones every live snapshot's events and recent output on each transcript rebuild.
- The Dec 5 recommendation recorded those earlier steps as installed on ca 0.1.225. Main still stats undo files on the tick and still rebuilds display rows.

## Scope

Allowed files:
- `src/undo.rs`
- `src/main.rs` (tick hunk watch only)
- `src/tui/render.rs`
- `src/tui/render_tests.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/ca-next-recommendations.md`, this plan

Forbidden files/areas:
- Tool-batch code in `src/main.rs`
- `src/permission.rs`, sandbox, `evaluate_harness`
- Open PR files except the small tick hunk block in `src/main.rs`

Runtime state affected: process-only undo mtime cache and activity-row cache.

## Design and Invariants

- Tick collects watched undo paths with no disk I/O and starts `spawn_blocking` for metadata plus changed-file reads.
- A later tick applies posted results, including missing files.
- Render never opens undo files.
- Activity display rows are cached by live `Arc` pointer or summary identity. Only a changed input rebuilds that row.
- Drawn transcript text stays the same.

## Milestones

### M1 — Baseline timing
- Add timing tests for 50 changed undo files and 200 activity rows.
- Record current numbers.

### M2 — Off-tick undo I/O
- Watch list without metadata on the tick.
- Background metadata and reads.
- Tests that fail before and pass after.

### M3 — Activity row cache
- Rebuild only changed rows.
- Tests that fail before and pass after.
- Re-measure frame build.

## Acceptance Criteria

- Tick-side watch collection does not stat or read undo files.
- A missing file is applied from a background result, not on the tick.
- Unchanged activity rows are not rebuilt.
- Changing one live snapshot rebuilds only that row.
- Existing activity snapshots stay identical.
- Timing numbers are recorded.

## Validation

Focused: `external_hunk_`, `activity_row_`, `frame_build_with_200_activity_rows`, `tick_side_undo_work_for_fifty_changed_files`.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`, `cargo test --locked --offline --bin ca`.
Manual/visual: not required; snapshots must stay identical.
Blocked checks: record if install or codesign is unavailable.

## Progress

- [x] Confirmed main still stats undo files on the tick and rebuilds activity rows.
- [x] Baseline timing recorded.
- [x] Off-tick undo I/O.
- [x] Activity row cache.
- [x] Completion checks.

## Decisions

- Decision: Keep turn-start `refresh_external_hunks` synchronous.
  Evidence: It runs at turn start, not on the tick or redraw.
  Consequence: Interactive typing and animation ticks stay off disk.
- Decision: Cache live display rows by snapshot `Arc` pointer, and keep a clone of that `Arc` in the cache.
  Evidence: Production publish replaces the `Arc` when a row changes. Holding a clone makes test `Arc::make_mut` allocate a new pointer, so an in-place edit still rebuilds.
  Consequence: Unchanged rows skip the display-row clone.

## Surprises and Discoveries

- Main already moved content reads off the tick and shares snapshot `Arc`s. The remaining cost is tick-side `metadata` and per-frame display-row clones.

## Recovery and Rollback

Revert the branch commits. No session or config format changes.

## Completion Record

Changed files: `src/undo.rs`, `src/main.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/ca-next-recommendations.md`, this plan.
Commands and results: baseline undo tick schedule 456 µs and content read 185 µs for 50 files; after, watch 159 µs and background read 260 µs. Baseline 200-row frame 34783 µs then 28503 µs; after, 33362 µs then 28648 µs. Row assembly 615 µs cold and 124 µs reuse. `cargo build --locked --offline --bin ca` finished. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused undo, cache, timing, and `tui::render` tests passed. `cargo test --locked --offline --bin ca` finished 5004 passed, 0 failed, 44 ignored.
Artifacts: timing lines from the two timing tests.
Remaining risks: turn-start refresh still stats and reads on the caller. Install was not run on this host.
Harness updates: CONTINUITY, NEXT_STEPS, TESTING, INDEX, recommendations.
