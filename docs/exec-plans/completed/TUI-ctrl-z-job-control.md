# TUI — Ctrl+Z job control

Status: COMPLETE
Owner/session: cloud agent Ctrl+Z suspend
Last updated: 2027-01-02

## Goal

Pressing Ctrl+Z in the interactive TUI on Unix restores the terminal, stops the process group, and on continue re-enters the TUI with a full redraw. Running jobs, pending approvals, and the agent turn stay as they were. Windows shows a status hint and does nothing else.

## Non-Goals

- Changing approval answers, `src/permission.rs`, sandbox policy, or `evaluate_harness`.
- Auto-answering or skipping a pending approval while suspended.
- Implementing Windows job control.
- Changing screen-reader main-screen behavior owned by the open screen-reader pull request.

## Evidence and Current Behavior

- `src/tui/event.rs` `TerminalLifecycle::{suspend,resume}` already releases and reacquires raw mode, alternate screen, mouse, bracketed paste, keyboard enhancement, and focus reporting. `/raw`, editor handoff, tmux attach, and auth handoff use `Tui::suspend_for`.
- The composer does not bind Ctrl+Z. `src/keymap.rs` reserved Ctrl+C and Ctrl+D, not Ctrl+Z, before this change.
- `src/main.rs` `run_tui` had no Ctrl+Z branch on `daa47b3`. Raw mode keeps the key from becoming `SIGTSTP`.
- Jobs use their own process groups (`src/jobs.rs` `process_group(0)`), so stopping ca's process group does not stop those jobs.
- Screen-reader mode on this tree still enters the alternate screen. Suspend/resume follow the same lifecycle flags the normal enter/exit path uses, including a later main-screen screen-reader path.
- `src/tui/FEATURE_MAP.md` is the slash-command catalog. Key bindings live in `/help` (`shortcut_help`) and `docs/help/FEATURE_MAP.md`.

## Scope

Allowed files:
- `src/tui/event.rs`, `src/tui/input.rs`, `src/tui/input_tests.rs`, `src/tui/mod.rs`
- `src/main.rs` (event-loop intercept only)
- `src/keymap.rs`
- `docs/help/FEATURE_MAP.md`, `docs/USER_GUIDE.md`, `docs/.INDEX.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- approval grant/skip behavior

Runtime state affected: none persisted. Suspend restores the terminal and stops the process until continue.

## Design and Invariants

1. Ctrl+Z is handled in the TUI loop before overlays, approvals, and composer routing.
2. Unix: pause input polling, `lifecycle.suspend()`, show the cursor, `killpg(getpgrp(), SIGTSTP)`, then `lifecycle.resume()`, `terminal.clear()`, and a forced draw.
3. The restore/re-enter sequence is the existing lifecycle path, so screen-reader mode follows the same enter/leave flags as normal exit.
4. Suspend does not cancel jobs, drop a pending approval, or interrupt the agent turn.
5. Windows: set a status hint. Do not change terminal mode.
6. Tests drive `TerminalLifecycle` with the existing `FakeControl` double and inject the stop callback so the test process is not stopped.

## Milestones

### M1 — Characterization
- Confirm main has no Ctrl+Z / `SIGTSTP` TUI path.
- expected: no production binding

### M2 — Restore/re-enter tests and implementation
- Add FakeControl sequence tests, then the Unix suspend path and Windows hint.
- expected: focused tests pass

### M3 — Docs and harness
- FEATURE_MAP key binding, help line, continuity, next steps
- expected: docs match the behavior

### M4 — Verification
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- focused tests, then full `cargo test --locked --offline --bin ca`

## Acceptance Criteria

- Ctrl+Z on Unix restores the terminal with the same lifecycle steps as suspend, raises `SIGTSTP` for the process group, and re-enters with a full redraw.
- A pending approval remains pending.
- Screen-reader mode uses the same restore/re-enter path.
- Windows sets a status hint and leaves the terminal alone.
- Approvals, permission, sandbox, and `evaluate_harness` are unchanged.

## Validation

Focused: `job_control`, `lifecycle_tests`, `ctrl_z`, `shortcut_help`
Completion: the M4 commands
Manual/visual: live Ctrl+Z / `fg` was not run
Blocked checks: install if `codesign` or an installed `ca` is absent

## Progress

- [x] M1 characterization: main at `daa47b3` has no Ctrl+Z TUI binding
- [x] M2 tests and implementation
- [x] M3 docs
- [x] M4 verification

## Decisions

- Decision: reuse `TerminalLifecycle::{suspend,resume}` instead of a second restore path.
  Evidence: those methods already match normal exit cleanup and are covered by FakeControl traces.
  Consequence: screen-reader suspend follows whatever enter/leave flags the lifecycle already stores.
- Decision: raise `SIGTSTP` for the process group after cooked mode is restored.
  Evidence: raw mode swallows the terminal stop character; jobs already run in separate process groups.
  Consequence: `fg` continues ca; background jobs keep running.
- Decision: compare job-control FakeControl traces against the existing suspend/resume traces instead of hardcoding alternate-screen steps.
  Evidence: open pull request 111 moves screen-reader mode onto the main screen and edits `src/tui/event.rs`.
  Consequence: a later main-screen lifecycle change keeps the same restore/re-enter assertions.

## Surprises and Discoveries

- Open pull request 111 moves screen-reader mode onto the main screen and edits `src/tui/event.rs`. This change keeps lifecycle enter/leave logic intact and only adds a job-control wrapper.
- The first focused test compile failed because the new tests rebound `control`, shadowing the FakeControl helper. The baseline traces now live in an inner block.

## Recovery and Rollback

Idempotence: repeating Ctrl+Z after continue suspends again.
Recovery: revert the branch. No session or config files change.

## Completion Record

Changed files: `src/tui/event.rs`, `src/tui/input.rs`, `src/tui/input_tests.rs`, `src/main.rs`, `src/keymap.rs`, `docs/help/FEATURE_MAP.md`, `docs/USER_GUIDE.md`, `docs/.INDEX.md`, `ARCHITECTURE.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results:
- `cargo build --locked --offline --bin ca` finished.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- Focused `cargo test --locked --offline --bin ca -- job_control ctrl_z terminal_suspend_key windows_job_control shortcut_help_lists_ctrl_z lifecycle_tests` finished 26 passed, 0 failed.
- `cargo test --locked --offline --bin ca` finished 5007 passed, 0 failed, 44 ignored.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270102T004322Z-36742/report.json` passed pyramid, the seven focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings.
- `./scripts/verify.sh` was not run.
- Live Ctrl+Z / `fg` was not run.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign`, no installed `ca`, and no `target/release/ca`.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20270102T004322Z-36742/report.json`
Remaining risks: live job-control was not watched on a real TTY; Windows behavior is a status hint only.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/USER_GUIDE.md`, `docs/help/FEATURE_MAP.md`.
