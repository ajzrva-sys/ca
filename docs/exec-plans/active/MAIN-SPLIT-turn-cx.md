# MAIN-SPLIT — Extract TurnCx / ApprovalCx and turn helpers

Status: ACTIVE
Owner/session: cloud agent MAIN-SPLIT turn context cut
Last updated: 2027-01-02

## Goal

Introduce `TurnCx` and `ApprovalCx` for the per-turn and approval handles passed around `run_tui`, and move turn interrupt, workflow-pause, and tool-batch finish helpers into `src/turn/` with no behavior change.

## Non-Goals

- Moving `execute_pending_tools*`, `start_llm_turn`, or `run_tui` itself.
- Changing approval grant/skip behavior, `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Touching draft PR #124 / branch `privacy/outbound-redaction`.
- Raising any pyramid comment ceiling.

## Evidence and Current Behavior

- `main` at `75137fd` has no `TurnCx`, `ApprovalCx`, or `src/turn/` module.
- `src/main.rs` is 51,576 lines. `run_tui` starts at line 5134 and owns four task handles: `cancel_handle`, `tool_task_handle`, `approval_task_handle`, `goal_task_handle`.
- `TurnTaskHandles` borrows those four handles. `interrupt_active_turn`, `apply_requested_workflow_pause`, `stop_active_turn`, and `prepare_interrupt_submission` take that borrow set.
- `approval_queue.bind_turn(state.stream_generation)` binds a live card to the current stream generation. `approval_answer_is_live` rejects a late answer after interrupt or workflow pause.
- `StreamMsg::ToolBatch` finishes a tool batch inline in `run_tui`.
- Crate-root tests live in `src/main_tests.rs`. Interrupt and stale-approval tests also live in `src/stale_approval_tests.rs` and `src/turn_journal_persist_tests.rs`.

## Scope

Allowed files:
- `src/main.rs`
- `src/turn/mod.rs` (create)
- `src/main_tests.rs` or a small new test module
- `src/stale_approval_tests.rs`, `src/turn_journal_persist_tests.rs` only if call sites must follow a moved helper
- `scripts/pyramid-baseline.txt` if comment counts move
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/exec-plans/README.md`
- this plan
- `docs/exec-plans/active/MAIN-SPLIT-tests-module.md` only to point at this next cut

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `evaluate_harness`
- `oracles/`, `reference/`, `ca-hrs-252/`
- draft PR #124 / `privacy/outbound-redaction`

Runtime state affected: none.

Interfaces and dependencies: crate-root child module `turn`. Private `src/main.rs` helpers stay callable from that child. Existing tests keep `use super::*`.

## Design and Invariants

`TurnCx` owns the stream, tools, approval, and goal `JoinHandle`s that `run_tui` currently keeps as four locals. `TurnCx::handles` rebuilds the existing `TurnTaskHandles` borrow set. Turn lifecycle stays on `AppState`; helpers still read `state.turn_lifecycle`.

`ApprovalCx` binds the approval queue to `state.stream_generation` and answers whether a live card still matches that generation. Late answers stay rejected. No approval is skipped or auto-granted.

Moved helpers keep the same bodies:
- `interrupt_active_turn`
- `apply_requested_workflow_pause`
- tool-batch finish extracted from `StreamMsg::ToolBatch`

`stop_active_turn` and `prepare_interrupt_submission` stay in `src/main.rs` and call the moved interrupt helper.

## Milestones

### M1 — Baseline
- Record `src/main.rs` line count and `cargo test --locked --offline --bin ca -- --list`
- expected: counts captured on `75137fd`

### M2 — Context structs and helper move
- Add `TurnCx` / `ApprovalCx` and `src/turn/`
- Point `run_tui` at `TurnCx`
- Move the named helpers with identical bodies
- expected: crate compiles; snapshots unchanged

### M3 — Verification
- Same `--list` count as M1
- `cargo test --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo build --locked --offline --bin ca`

## Acceptance Criteria

- `--list` line count is identical before and after, plus any new focused tests named in this plan.
- Full `--bin ca` tests keep the same pass/fail/ignore totals as the pre-move run on this host, plus those new tests.
- Interrupt, workflow pause, and tool-batch finish keep the same approval fence and generation binding.
- Approvals, permission, sandbox, and `evaluate_harness` are untouched.

## Validation

Focused: existing stale-approval and interrupt tests, plus new `turn::` context tests.
Completion: the M3 commands.
Manual/visual: none. CLI/TUI behavior is unchanged.
Blocked checks: record host install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 baseline counts
- [x] M2 structs and helper move
- [x] M3 verification
- [x] PR opened, not merged: https://github.com/ajzrva-sys/ca/pull/134

M1: `src/main.rs` was 51,576 lines. `--list | wc -l` was 5266 (5264 tests). Baseline full `--bin ca` finished 5220 passed, 0 failed, 44 ignored. The first baseline full run used `CARGO_TARGET_DIR=/tmp/ca-baseline-target` and failed `read_lints_runs_as_an_owned_managed_offline_job` with `Blocking waiting for file lock on build directory`; the same test passed in isolation, and the default-target rerun passed.
M2: `src/main.rs` is 51,266 lines. `src/turn/mod.rs` is 388 lines.

## Decisions

- Decision: keep `TurnTaskHandles` as the borrow view of `TurnCx`.
  Evidence: existing tests and helpers already take that borrow set.
  Consequence: call sites in `run_tui` use `turn.handles()`; tests can still build `TurnTaskHandles` from local `None` handles.
- Decision: leave `start_llm_turn` and `execute_pending_tools*` in `src/main.rs`.
  Evidence: the task names step 1 as context structs plus interrupt/pause/tool-batch finish.
  Consequence: later cuts can move those functions onto this interface.

## Surprises and Discoveries

- `finish_tool_batch` takes `state: &mut AppState`, so the moved body passes `state` rather than `&mut state`. Clippy `-D warnings` rejects the extra borrows.
- `--update` cannot raise a new file from an absent ceiling of 0, so `comment src/turn/mod.rs 4` was written by hand. `src/main.rs` fell from 162 to 158 because four interrupt comments moved with the helper.

## Recovery and Rollback

Idempotence: re-running the extract on an already-moved tree must detect `src/turn/mod.rs` and stop.
Recovery: restore `src/main.rs` from git and delete `src/turn/`. No session or config files change.

## Completion Record

Changed files: `src/main.rs`, `src/turn/mod.rs`, `scripts/pyramid-baseline.txt`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/exec-plans/README.md`, `docs/exec-plans/active/MAIN-SPLIT-tests-module.md`, this plan.
Commands and results: `--list` 5266/5264 before, 5268/5266 after; baseline full `--bin ca` 5220 passed, 0 failed, 44 ignored; after full `--bin ca` 5222 passed, 0 failed, 44 ignored; fmt, pyramid, clippy `--no-deps -D warnings`, and `cargo build --bin ca` passed.
Artifacts (receipt paths, logs): `/tmp/ca-baseline-list.txt`, `/tmp/ca-after-list.txt`.
Remaining risks: later cuts still need `execute_pending_tools*` and `run_tui`.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, TESTING, INDEX, exec-plan README.
