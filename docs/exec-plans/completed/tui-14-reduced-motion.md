# TUI-14 — Reduced motion

Status: COMPLETE
Owner/session: item 14 of the TUI review
Last updated: 2026-12-14

## Goal

A person can turn animation off. Spinners and the other working marks stay on one glyph, and the TUI does not redraw only to advance an animation frame.

## Non-Goals

- Theme colors, syntax highlighting, status-line fields, review diffs, and the other review items.
- A settings-sheet row. The switch is config.
- Changing the 180 ms frame for a non-zero `fps`.
- Cursor blink. That caret still toggles on its own tick.
- Linux Clippy failures in files this change does not edit.

## Evidence and Current Behavior

- `AnimationConfig` in `src/ui_settings.rs` had only `fps`, default 30. Nothing read `fps`.
- `running_spinner_glyph` in `src/tui/render.rs` cycles `⠋⠙⠹⠸` from the subsecond clock.
- Exploration groups, activity headers, partial tool rows, and the empty streaming line use a static `⟳`.
- `turn_animation_due` in `src/main.rs` redraws a running turn, child, job, or watch every 180 ms. Token events still draw immediately.

## Scope

Allowed files:
- `src/ui_settings.rs`
- `src/app.rs`
- `src/panes.rs`
- `src/main.rs`
- `src/tui/render.rs`
- `src/tui/render_tests.rs`
- `src/tui/transcript_cache.rs`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- theme, diff, syntax, status-line, and other review-item files
- `src/role_run.rs`, `src/workspace_materialization.rs`, `src/worktree.rs`, `crates/ca-automation`

Runtime state affected: none. The setting is read from config at TUI start. No session file changes.

Interfaces and dependencies: `[ui.animation] reduced_motion` and `[ui.animation] fps`. Missing keys stay at fps 30 and motion on.

## Design and Invariants

`AnimationConfig::motion_reduced` is true when `reduced_motion` is true or `fps` is 0. `run_tui` copies that into `AppState.reduced_motion`. New panes copy the flag.

When the flag is set, every working mark is `●`. The braille spinner does not advance. `turn_animation_due` returns false, so a tick does not call `draw` for animation. A token, a cursor blink, a status change, or a pending transcript layout still draws. The transcript cache key includes the flag, and the off-thread layout copy carries it, so a later rebuild does not paint the spinner back.

Elapsed labels update on the next real redraw. They do not schedule their own frame.

## Milestones

### M1 — config predicate
- `reduced_motion` on `AnimationConfig`, default false
- `fps = 0` is the same predicate
- test `reduced_motion_defaults_off_and_fps_zero_is_equivalent`

### M2 — static marks and no animation redraw
- render and the tick gate
- tests `reduced_motion_renders_static_working_indicators` and `reduced_motion_does_not_schedule_animation_frames`

## Acceptance Criteria

- Default config still animates. A running tool at subsecond 0 shows `⠋` and at 540 ms shows `⠸`. A partial tool still shows `⟳`.
- `reduced_motion = true` with fps 30, and fps 0 with the flag false, both count as reduced motion.
- With the flag on, the running tool, the thinking line, and a second timestamp 540 ms later stay on `●` and do not show `⠋`, `⠙`, `⠹`, `⠸`, or `⟳`.
- `turn_animation_due` is false for a running turn at 180 ms and at 5 s when reduced motion is on, and still true at 180 ms when it is off.

## Validation

Focused, on this Linux host:
- `python3 scripts/check-pyramid.py` exited 0.
- `cargo fmt --all -- --check` exited 0.
- `cargo test --bin ca -- reduced_motion a_running_turn_does_not_redraw_on_every_tick running_tool_shows_elapsed_and_spinner --test-threads=1` finished in 0.05s after the compile: 5 passed, 0 failed, 4528 filtered out. Names: `reduced_motion_renders_static_working_indicators`, `running_tool_shows_elapsed_and_spinner`, `a_running_turn_does_not_redraw_on_every_tick`, `reduced_motion_does_not_schedule_animation_frames`, `reduced_motion_defaults_off_and_fps_zero_is_equivalent`.
- `cargo build --bin ca` finished the dev profile in 4m 03s, exit 0. The binary emitted the existing unused-helper warnings in `src/worktree.rs`.

Completion: `./scripts/verify.sh` was not run.

Manual/visual: not run. This host has no interactive terminal session.

Blocked checks:
- `tools/bug257_install.sh` is a macOS codesign installer. This host is Linux, so the binary was not installed.
- `cargo clippy --bin ca -- -D warnings` stops in `crates/ca-automation` (unused items, same-type casts, `manual_range_contains`). Those files were not edited.
- `cargo clippy --bin ca --no-deps -- -D warnings` then fails on untouched `src/worktree.rs` (unused helpers), `src/role_run.rs` (`u32::from` on `libc` mode bits), and `src/workspace_materialization.rs` (the same `u32::from` cast). `src/tui/render.rs` is not in that list. The `render_tool_call` argument count stays at 7 by passing a `MotionClock`.

## Progress

- [x] Config predicate and fps 0 equivalence
- [x] Static working marks
- [x] Animation-frame redraw skipped
- [x] Focused tests

## Decisions

- Decision: config only, no settings-sheet row.
  Evidence: the review names `AnimationConfig`. A sheet row shares the appearance catalog with the other review items.
  Consequence: a running TUI reads the flag at start.
- Decision: `●` is the still mark, including the marks that were already a single `⟳`.
  Evidence: a frozen braille frame looks like a stuck spinner. The review asks for static indicators.
  Consequence: default motion still uses `⟳` and the braille cycle.
- Decision: this stayed a completed plan instead of a new `active/` file.
  Evidence: `docs/exec-plans/README.md` says not to add an `active/` plan unless the task names that plan. The event-loop edit is one predicate on the existing tick.
  Consequence: the record lives here and is linked from `NEXT_STEPS.md`.

## Surprises and Discoveries

- `AnimationConfig.fps` was stored and unused. Only `0` changes behavior. Other values still use the 180 ms frame.
- The transcript layout cache does not include the subsecond clock, so a spinner frame changes when the layout is rebuilt. Reduced motion makes the rebuilt glyph the same mark.

## Recovery and Rollback

Idempotence: the config field defaults off. Re-applying the patch does not rewrite sessions.
Recovery: revert this commit. Older builds ignore the new key. No migration.
