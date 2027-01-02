# STEER-running-command-background — Detach a running command when the user steers

Status: COMPLETE
Owner/session: cursor/steer-running-command-background-fc23
Last updated: 2027-01-01

## Goal

When the user steers while a foreground `run_command` is still running, `[agent] steer_running_command` can move that same process into a managed background job. The default stays the current interrupt-and-kill path.

## Non-Goals

- Changing approval, sandbox, `src/permission.rs`, or `evaluate_harness`.
- Re-running the command or asking for a second approval.
- Editing `start_completed_tool_batch`.
- Changing Ctrl+B promotion or `execute_code` promotion failure.

## Evidence and Current Behavior

- Live steer uses `InputAction::Steer` and `prepare_interrupt_submission`, which aborts the tool task.
- Aborting `await_foreground_job_owned` drops `ForegroundWaitGuard`, which cancels a still-foreground job.
- `promote_owned` already moves a foreground job to the background without restarting it. Ctrl+B uses that path. `run_command` already returns a background receipt when the waiter sees `ForegroundJobOutcome::Promoted`.
- Queued `QueueDelivery::Steer` items are injected at the next provider boundary by `inject_queued_steers`.
- Main at `daa47b3` has no `steer_running_command` setting.

## Scope

Allowed files:
- `src/steer.rs`, `src/jobs.rs`, `src/config.rs`, `src/agent/tools.rs`, `src/main.rs` (Steer handler only)
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, this plan

Forbidden files/areas:
- `start_completed_tool_batch`
- `src/permission.rs`, sandbox modules, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: process job registry only. No user config or session writes during tests.

## Design and Invariants

- `cancel` (default): current interrupt. The foreground waiter abort still kills the command.
- `wait`: if a marked `run_command` is running, queue the steer for the next tool boundary and leave the command in the foreground.
- `background`: promote each marked running `run_command` with the existing job record, then queue the steer. The waiter returns `Promoted`. The tool result names the job id and `await_job`. Output, sandbox, owner, workspace lease, and mutation capture stay on that job.
- Only jobs started by `run_command` are marked. `execute_code` stays unmarked.
- Promotion does not restart the process or change approval state.

## Milestones

### M1 — Characterization
- Default remains cancel. Existing promotion and waiter-abort tests stay intact.

### M2 — Implementation
- Config, job marks, steer helper, tool receipt, TUI hold path.

### M3 — Verification
- Focused tests, fmt, pyramid, clippy `--bin ca --no-deps`, full `--bin ca` tests.

## Acceptance Criteria

- Steering in `background` during a long fake `run_command` produces a background job, keeps earlier and later output, and returns `await_job` usage.
- `cancel` still kills the foreground command.
- `wait` leaves the command in the foreground.
- Default config is `cancel`.

## Validation

Focused: `steer_background_moves_a_running_command_and_keeps_output`, `steer_wait_leaves_the_running_command_in_the_foreground`, `steer_cancel_still_kills_the_foreground_command`, `steer_background_run_command_returns_await_job_usage_and_keeps_output`, `steer_running_command_defaults_to_cancel_and_parses_modes`, `unmarked_model_jobs_are_not_steer_run_commands`.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`, `cargo test --locked --offline --bin ca`.
Manual/visual: not required for this host-only path.
Blocked checks: live TUI steer during a real provider turn.

## Progress

- [x] Confirmed main lacks this setting and already has Ctrl+B promotion.
- [x] Implementation and tests.
- [x] Validation recorded.

## Decisions

- Decision: default `steer_running_command` is `cancel`.
  Evidence: live steer currently interrupts and the foreground waiter abort kills the command.
  Consequence: existing sessions keep the current kill-on-steer behavior until the user opts in.
- Decision: hold the turn and queue `QueueDelivery::Steer` instead of interrupting after a wait or background detach.
  Evidence: `inject_queued_steers` already applies at the provider boundary after tools finish.
  Consequence: the model receives the moved-job tool result before the steer text.

## Surprises and Discoveries

- Ctrl+B promotion and `ForegroundJobOutcome::Promoted` already exist. This change reuses them.

## Recovery and Rollback

Revert this branch. Do not rewrite user config. Tests use disposable temp directories and unique job owners.

## Completion Record

Changed files: `src/steer.rs`, `src/jobs.rs`, `src/config.rs`, `src/agent/tools.rs`, `src/main.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan.
Commands and results: focused selectors passed; `cargo build --locked --offline --bin ca` finished; `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, and `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed; `cargo test --locked --offline --bin ca` finished 5006 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T235325Z-35770/report.json` passed pyramid, the focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings. `bash tools/bug257_install.sh` exited 1: this host has no release candidate, no installed `ca`, and no `codesign`.
Artifacts: full-suite log from `cargo test --locked --offline --bin ca`.
Remaining risks: live TUI steer during a real provider turn was not run. `./scripts/verify.sh` was not run. A failed background promotion leaves the command in the foreground and still queues the steer.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`.
