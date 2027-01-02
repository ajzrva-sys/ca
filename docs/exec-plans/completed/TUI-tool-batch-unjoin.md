# TUI-tool-batch-unjoin — Keep the TUI loop live during a tool batch

Status: COMPLETE
Owner/session: cursor/tui-tool-batch-unjoin-d4c0
Last updated: 2027-01-01

## Goal

While an interactive tool batch is running, the TUI loop still processes redraw ticks and Esc/cancel. The batch worker still uses a 32 MiB stack and boxed tool futures. `StreamMsg::ToolBatch` resumes the turn. A batch outcome whose generation is stale after cancel is ignored.

## Non-Goals

- Headless or service tool execution, unless those paths join the same worker.
- Approval, permission, sandbox, or `evaluate_harness` changes.
- Moving `mod tests` out of `src/main.rs`.
- Installing `ca` on a host that has no `codesign` or installed binary.

## Evidence and Current Behavior

- `start_completed_tool_batch` in `src/main.rs` spawns thread `ca-tool-batch` with a 32 MiB stack, then `thread.join()`s it before returning. The join result is a dummy `runtime.spawn(async {})` handle.
- `run_tui` calls that function at soft-pause resume, after response hooks, and after a provider `Finish` that has tools. The same task waits on `stream_rx.recv()` and `tui.next_event_async()`.
- The worker already sends `StreamMsg::ToolBatch(outcome, generation)`. The loop already drops a message whose generation is not `state.stream_generation`.
- Esc during an active turn sets `InputAction::StopTurn`. `stop_active_turn` / `interrupt_active_turn` abort `tool_task_handle` and bump `stream_generation`.
- Headless and service run tools on their own paths and do not call `start_completed_tool_batch`.
- Inferred: because the TUI task is inside `join()`, keys, ticks, redraws, approval cards that arrive during a long auto-allowed tool, and Esc cannot run until the batch finishes.

## Scope

Allowed files:
- `src/main.rs`
- `src/app.rs` only if a one-batch-at-a-time flag is required
- `docs/exec-plans/completed/TUI-tool-batch-unjoin.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `evaluate_harness`
- `oracles/`, `reference/`, `ca-hrs-252/`
- Headless/service runners unless they share this join

Runtime state affected: none. Tests use disposable process state.

Interfaces and dependencies: `StreamMsg::ToolBatch`, `stream_generation`, `tool_task_handle`, `interrupt_active_turn`.

## Design and Invariants

- Spawn `ca-tool-batch` with the existing 32 MiB stack. Do not join it on the TUI task.
- Keep `pin_execute_pending_tools_*` boxed futures.
- Return a `JoinHandle` that stays pending until the worker finishes. Aborting that handle, or `interrupt_active_turn`, signals a watch cancel so the worker drops the batch future. Decision-reuse starts that drop the handle still cancel through the `AppState` sender.
- The worker still sends `StreamMsg::ToolBatch` with the generation captured at start. Cancel bumps generation; the loop ignores the stale outcome.
- One in-flight batch per turn. A second start while a batch is running does not spawn another worker.
- Approvals stay on the existing pending-card path after `ToolBatch`. This change does not auto-grant or skip a card.
- Headless and service stay unchanged.

## Milestones

### M1 — Characterization
- Add a test gate keyed by tool-call id. The batch waits on that gate.
- Prove `start_completed_tool_batch` returns while the gate is held, then prove a select loop handles Tick and Esc before the gate is released.
- Expected before the fix: start does not return while the gate is held.

### M2 — Unjoin
- Remove the TUI-task `join()`. Wire cancel through the returned handle. Resume on `StreamMsg::ToolBatch`.
- Keep generation discard and one batch at a time.

### M3 — Validation
- Focused tests, fmt, pyramid, clippy `--bin ca --no-deps`, debug build, full `cargo test --bin ca` twice.

## Acceptance Criteria

- `start_completed_tool_batch` returns while a gated batch is still running.
- While that batch is held, a loop select handles a redraw tick and Esc/cancel.
- Esc updates turn state immediately and signals cancel through `tool_task_handle`.
- A `ToolBatch` whose generation does not match after cancel is ignored.
- Existing unavailable-tool and await-job batch tests still pass.
- Approval, permission, sandbox, and `evaluate_harness` are unchanged.

## Validation

Focused:
- `cargo test --locked --offline --bin ca tool_batch_loop -- --test-threads=1`
- `cargo test --locked --offline --bin ca resolved_unavailable_tool_call_never_enters_execution`
- `cargo test --locked --offline --bin ca await_job_tool_batch_reports_waiting_for_managed_job`

Completion:
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo build --locked --offline --bin ca`
- `cargo test --locked --offline --bin ca` twice at default parallelism

Manual/visual: live TUI watch of a long tool was not requested as a gate.

Blocked checks: record host install if `codesign` or installed `ca` is missing.

## Progress

- [x] M1 characterization tests written
- [x] M2 unjoin implemented
- [x] M3 validation recorded

## Decisions

- Decision: keep the 32 MiB `ca-tool-batch` thread and boxed futures; only remove the TUI-task join.
  Evidence: CONTINUITY records the stack overflow fix on that thread and on 32 MiB Tokio workers.
  Consequence: cancel must reach the worker without joining it.
- Decision: aborting the returned handle drops a cancel sender; the worker `select!`s that cancel against the batch future.
  Evidence: `interrupt_active_turn` already aborts `tool_task_handle`.
  Consequence: Esc uses the existing stop path and the UI can update before the worker exits.
- Decision: keep a clone of the cancel sender on `AppState` and signal it from `interrupt_active_turn`.
  Evidence: certified decision reuse starts a batch and drops the returned handle.
  Consequence: Esc still cancels that worker even when `tool_task_handle` was not stored.

## Surprises and Discoveries

- Headless does not call `start_completed_tool_batch`. The join is an interactive-loop defect.
- With the join in place, the gated loop test hung because the TUI task never yielded, so `tokio::time::timeout` could not fire.
- Certified reuse dropped the batch handle after start. Cancel therefore also lives on `AppState`, not only on the returned handle.

## Recovery and Rollback

Idempotence: the spawn path can be retried after a failed start because a failed spawn leaves no in-flight flag. Tests install a per-call-id gate and remove it on drop.

Recovery: restore the `thread.join()` return if the unjoin path regresses. No session or config migration.

## Completion Record

Changed files: `src/main.rs`, `src/app.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results:
- `cargo test --locked --offline --bin ca tool_batch_loop -- --test-threads=1` passed: 2.
- `cargo test --locked --offline --bin ca resolved_unavailable_tool_call_never_enters_execution` passed.
- `cargo test --locked --offline --bin ca await_job_tool_batch_reports_waiting_for_managed_job` passed.
- `cargo test --locked --offline --bin ca completed_provider_boundary_retains_tool_call_without_starting_tool` passed.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- `cargo build --locked --offline --bin ca` finished.
- Two full `cargo test --locked --offline --bin ca` runs at default parallelism each finished 5002 passed, 0 failed, 44 ignored.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T211539Z-55082/report.json` passed pyramid, the focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: `scratch/check-change/runs/20270101T211539Z-55082/report.json`.
Remaining risks: a live TUI watch of a long tool was not run. Dropping a running tool future on cancel does not add a new process-kill path beyond the existing abort of in-flight tool work.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`.
