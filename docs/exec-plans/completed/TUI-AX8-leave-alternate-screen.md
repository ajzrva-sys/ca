# TUI-AX8 — Leave the alternate screen in screen-reader mode

Status: COMPLETE
Owner/session: cursor/screen-reader-main-screen-50d0
Last updated: 2027-01-01

## Goal

When screen-reader mode is on, the TUI runs on the terminal's main screen so a
screen reader and the terminal scrollback can keep the transcript. Default mode
still uses the alternate screen.

## Non-Goals

- Changing default (non-screen-reader) terminal setup.
- A new inline transcript printer that writes completed turns into scrollback
  while the session is still running. The last frame stays on the main screen
  after exit, suspend, and editor handoff.
- A settings-sheet row, mouse-mode change, or palette change.
- Changing approval, permission, sandbox, or `evaluate_harness`.
- Adding a Ctrl+Z keybinding. This product has no job-control suspend key.
  Suspend/resume is the existing lifecycle used by editor, `/raw`, tmux attach,
  and auth handoff.

## Evidence and Current Behavior

- TUI-AX8 is complete in
  `docs/exec-plans/completed/TUI-AX8-screen-reader-mode.md`. That slice stores
  `TerminalLifecycle.screen_reader` and still calls `EnterAlternateScreen`.
- `TerminalLifecycle::enter_with_screen_reader` in `src/tui/event.rs` always
  enters the alternate screen. `resume` does the same.
- Mouse capture, keyboard enhancement, and focus-change acquisition currently
  require `alternate_screen_entered`.
- `Tui::new` in `src/tui/event.rs` enters the terminal before
  `run_tui` in `src/main.rs` calls `tui.set_screen_reader`. The flag must be
  known at enter time.
- `Tui::suspend_for` / `suspend_for_future` are the editor and handoff path.
- Panic restore is `Drop` of `TerminalLifecycle`, covered by
  `panic_unwinding_releases_terminal_state`.
- Resize is `Event::Resize` in `src/tui/input.rs` plus ratatui autoresize on
  draw. It does not depend on the alternate screen.
- `docs/USER_GUIDE.md` and `docs/CONFIGURATION.md` still say the session uses
  the alternate screen.

## Scope

Allowed files:

- `src/tui/event.rs`
- `src/tui/input_tests.rs`
- `src/tui/render_tests.rs`
- `src/main.rs` (pass the flag into TUI construction only)
- `src/personality_questionnaire.rs` only if `Tui::new` gains a required
  argument
- `docs/USER_GUIDE.md`
- `docs/CONFIGURATION.md`
- `docs/.INDEX.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- this plan

Forbidden files/areas:

- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/permission.rs`, sandbox sources,
  `crates/ca-automation/src/self_improvement/harness.rs`
- the giant `mod tests` in `src/main.rs`

Runtime state affected: none. The flag is still read from config and the
environment at session start.

Interfaces and dependencies:

- `[ui] screen_reader` and `CA_SCREEN_READER` stay as they are.
- Screen-reader sessions skip `EnterAlternateScreen` and `LeaveAlternateScreen`.
- Default sessions keep the current `raw-on, alt-on, …, alt-off, raw-off`
  sequence.

## Design and Invariants

- Enter order stays raw mode first. Screen-reader mode then skips the alternate
  screen and still acquires focus, keyboard enhancement, mouse (when enabled),
  and bracketed paste.
- Cleanup stays reverse order. Screen-reader cleanup never emits `alt-off`.
- Cursor color and the window title still reset on exit and suspend.
- `resume` reacquires the same screen the session entered. A paste failure
  during resume releases every mode that was reacquired and does not enter the
  alternate screen in screen-reader mode.
- Partial setup failure releases only acquired state.
- Default mode traces stay unchanged.
- The last main-screen frame remains after exit so a screen reader can still
  review it. Ratatui still draws a fullscreen frame on that main screen.

## Milestones

### M1 — failing lifecycle tests

- Replace `screen_reader_mode_still_enters_the_alternate_screen` with traces
  that omit `alt-on` / `alt-off`.
- Cover enter/exit, suspend/resume, panic restore, paste-setup failure, and
  mouse capture on the main screen.
- Add a resize input test and a screen-reader render snapshot or text test.

### M2 — skip the alternate screen

- `enter_with_screen_reader` and `resume` skip alternate-screen commands when
  the flag is set.
- Keyboard, mouse, and focus acquisition run on the main screen.
- `Tui` construction receives the flag before enter.
- Default `Tui::new` stays on the alternate screen.

### M3 — docs and harness

- USER_GUIDE and CONFIGURATION describe main-screen mode.
- CONTINUITY, NEXT_STEPS, and the index record the follow-up as done.

## Acceptance Criteria

- Screen-reader enter/drop trace is
  `raw-on, key-on, paste-on, paste-off, key-off, raw-off`.
- Default enter/drop still includes `alt-on` and `alt-off`.
- Screen-reader suspend/resume never records `alt-on` or `alt-off`, and resume
  reacquires raw mode, keyboard enhancement, and paste.
- Panic unwind in screen-reader mode releases paste, keyboard, and raw mode
  without `alt-off`.
- Bracketed-paste setup failure in screen-reader mode releases acquired state
  without `alt-off`.
- Mouse capture in screen-reader mode records `mouse-on` without `alt-on`.
- Resize still updates viewport size when screen-reader mode is on.
- A screen-reader render still contains the spoken tool words after a resize.
- Default mode is unchanged.

## Validation

Focused:

- `cargo test --locked --offline --bin ca screen_reader -- --test-threads=8`
- `python3 scripts/check-pyramid.py`
- `cargo fmt --all -- --check`

Completion:

- `cargo build --locked --offline --bin ca`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo test --locked --offline --bin ca`
- `./scripts/verify.sh` is not required for this slice.

Manual/visual: not run unless a live terminal is available. Deterministic
lifecycle traces and renders are the checks.

Blocked checks: live screen-reader walkthrough, replacing an installed `ca` if
this host has no install target.

## Recovery and Rollback

Idempotence: the flag still defaults off, so an old config keeps the alternate
screen. Reverting this branch restores the previous enter path. No session
rewrite and no config rewrite.

Recovery: revert this branch.

## Progress

- [x] M1 failing lifecycle tests
- [x] M2 skip the alternate screen
- [x] M3 docs and harness

## Decisions

- Decision: keep the fullscreen ratatui frame on the main screen.
  Evidence: the current renderer lays out transcript, composer, and overlays
  against the full terminal. An inline viewport would be a second renderer.
  Consequence: during the session the live frame occupies the main screen.
  After exit the last frame remains for review and scrollback.
- Decision: do not add Ctrl+Z job control in this slice.
  Evidence: `src/tui/input.rs` has no Ctrl+Z binding, and raw mode currently
  delivers Ctrl+Z as a key. The named suspend/resume path is
  `TerminalLifecycle::{suspend,resume}`.
  Consequence: tests cover that lifecycle. A later job-control key can reuse it.

## Surprises and Discoveries

- `Tui::new` currently enters the terminal before `set_screen_reader`. Passing
  the flag after enter would leave the session on the alternate screen.

## Completion Record

Changed files: `src/tui/event.rs`, `src/main.rs`, `src/tui/input_tests.rs`,
`src/tui/render_tests.rs`,
`src/tui/snapshots/ca__tui__render_tests__screen_reader_main_screen_transcript.snap`,
`docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`, `docs/.INDEX.md`,
`CONTINUITY.md`, `NEXT_STEPS.md`, this plan.

Commands and results:
- Before the lifecycle change, `cargo test --locked --offline --bin ca screen_reader -- --test-threads=8` failed the new main-screen traces because enter still recorded `alt-on`.
- `cargo build --locked --offline --bin ca` finished, exit 0.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `python3 scripts/check-exec-plan.py docs/exec-plans/active/TUI-AX8-leave-alternate-screen.md` passed before the move.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- `cargo test --locked --offline --bin ca screen_reader -- --test-threads=8` passed: 14 passed, 0 failed.
- `cargo test --locked --offline --bin ca tui::event::lifecycle_tests -- --test-threads=8` passed: 24 passed, 0 failed.
- `cargo test --locked --offline --bin ca` finished 5009 passed, 0 failed, 44 ignored.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.

Artifacts: lifecycle traces in `src/tui/event.rs` tests; snapshot
`screen_reader_main_screen_transcript`.

Remaining risks: the live frame still occupies the main screen rather than
printing completed turns into scrollback during the session. After exit the
last frame remains. A live screen-reader walkthrough was not run. This product
still has no Ctrl+Z job-control binding; suspend/resume is the editor and
handoff path.

Harness updates: this plan, `CONTINUITY.md`, `NEXT_STEPS.md`,
`docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`, `docs/.INDEX.md`.
