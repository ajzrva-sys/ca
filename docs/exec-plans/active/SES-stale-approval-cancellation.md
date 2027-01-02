# SES-stale-approval-cancellation — Reject late approvals and pair cancelled tool calls

Status: ACTIVE
Owner/session: cursor/stale-approval-cancellation-7ba1
Last updated: 2027-01-02

## Goal

After Ctrl-C or another turn interrupt, a late approval for a tool call from the interrupted batch cannot execute, and every interrupted or in-flight tool call is paired with an explicit cancellation marker in `turn_journal` and in the conversation used on the next prompt and on session resume.

## Non-Goals

- A second executor, workflow engine, or self-improvement runtime.
- Changing `SessionV4` schema fields.
- Weakening or bypassing approval, permission, checkpoint, or sandbox checks.
- Desktop control or system-wide features.
- Copying veriDSH or oracle source. The borrowed idea is the observable contract only: reject the late approval, keep completed results, and record a cancellation marker for unfinished calls.

## Evidence and Current Behavior

- `interrupt_active_turn` in `src/main.rs` aborts stream/tool/approval tasks, bumps `stream_generation`, calls `turn_journal::cancel_started_tools`, and clears `approval_queue`.
- Late `StreamMsg::ToolApproved` with an old generation is dropped by the stream loop. The approval task can still reach `journaled_tool` / `before_tool` if abort is late.
- `cancel_started_tools` marks only `Started` journal records `Cancelled`. Tools waiting for approval are not journaled until `before_tool`.
- `before_tool` lets a `Cancelled` idempotent call `Run` again. A late approval of `read_file` can therefore execute after interrupt.
- `after_tool` writes `Finished` even if the call was already `Cancelled`.
- `preserve_interrupted_assistant` drops unresolved tool calls. If any call in the batch is unfinished, it drops the whole `tool_calls` list, including completed results. Tests `steering_preserves_partial_text_and_removes_unresolved_tool_metadata` and `interrupted_tool_set_discards_provider_state_and_the_partial_exchange` currently assert that drop.
- Resume already distinguishes user-cancelled journal records from crash-started records. Cancelled non-idempotent commands still wait for `y`.
- `src/request_repair.rs` stubs missing tool results only on the request copy. Canonical history can still omit the pair after interrupt.
- Inferred: a late `y` after interrupt does not approve because the queue is cleared. The remaining hole is an in-flight or delayed approval callback that still executes the tool.

## Scope

Allowed files:
- `src/turn_journal.rs`
- `src/main.rs`
- `src/app.rs` if the approval queue needs an explicit late-callback reject
- `ARCHITECTURE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `docs/exec-plans/active/SES-stale-approval-cancellation.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `SessionV4` schema
- Approval rule evaluation and permission outcomes for live, non-interrupted cards

Runtime state affected:
- In-flight turn journal sidecar
- Process-local cancelled tool-call fence
- Canonical conversation tool-call outputs after interrupt

Interfaces and dependencies:
- Existing `ApprovalQueue`, `journaled_tool`, `interrupt_active_turn`, session resume, and `turn_journal` phases

## Design and Invariants

1. Interrupt fences every unresolved tool-call id from the active assistant message, the approval queue, and started journal records.
2. `before_tool` refuses a fenced id. Resume confirmation can still run a cancelled call after `y`, in a new process or after the live fence is not the resume path.
3. Interrupt writes a `Cancelled` journal record for every unfinished call, including calls that never reached `before_tool`. The record stores id, name, and argument digest only.
4. `after_tool` does not replace `Cancelled` with `Finished`.
5. Completed tool results stay. Unfinished calls receive output `Cancelled` and `ToolStatus::Error`. Provider `response_items` from the interrupted exchange are cleared.
6. Session resume pairs unresolved message tool calls whose journal phase is `Cancelled`.
7. Approval checks stay in front of execution. A late callback cannot skip them.

## Milestones

### M1 — characterization tests
- Journal tests for late `before_tool` after cancel, pending-call cancellation markers, and `after_tool` not overwriting cancel.
- Interrupt tests for paired conversation markers and late approval rejection.
- Expected: new tests fail on current `main` behavior.

### M2 — implementation
- Fence, journal pairing, conversation pairing, resume pairing.
- Update the two interrupt preservation tests to the new pairing contract.

### M3 — validation
- Focused tests, format, clippy as far as this Linux host allows, release build.
- Install skipped if `codesign` or installed `ca` is absent.

## Acceptance Criteria

- After cancel, `before_tool` for that call does not return `Run` while the live fence is held.
- Interrupt writes `phase: cancelled` for started and never-started unfinished calls, without argument secrets.
- `after_tool` leaves a cancelled record cancelled.
- Interrupt keeps a completed tool result and pairs the unfinished sibling with `Cancelled`.
- A late approval callback for a fenced id does not execute the tool.
- Resume of a cancelled journal pairs any still-unresolved matching message call.
- Existing crash resume, secret-hiding, and cancelled non-idempotent `y` confirmation still hold.
- Approval of a live card still requires the existing card checks.

## Validation

Focused:
- `cargo test --bin ca --locked turn_journal::tests -- --test-threads=8`
- `cargo test --bin ca --locked interrupt_ -- --test-threads=8`
- `cargo test --locked --offline --bin ca -- workflow_pause_invalidates_pending_approval_and_fences_the_call cancelled_turn_does_not_present_a_queued_approval late_approval_answer_after_workflow_pause_is_rejected live_approval_stays_bound_to_the_current_turn_generation steer_interrupt_clears_approval_and_pairs_cancelled -- --test-threads=8`
- `python3 scripts/check-change.py` with those selectors

Completion:
- `cargo fmt --all -- --check`
- Clippy on the `ca` binary as far as pre-existing host findings allow
- `cargo build --locked --offline --release --bin ca`

Manual/visual:
- Not required for this journal/approval gate. No TUI layout change is planned.

Blocked checks:
- `tools/bug257_install.sh` needs macOS `codesign` and an installed `ca`.
- Workspace `./scripts/verify.sh` is not the small-change gate and currently fails Linux Clippy in untouched files.

## Progress

- [x] Current interrupt, approval, and journal behavior inspected
- [x] Characterization tests written
- [x] Implementation landed
- [x] Focused validation recorded

## Decisions

- Decision: keep cancellation markers in the existing journal phases and conversation tool outputs.
  Evidence: SES-292 already stores `Cancelled` without argument text; `ToolCall.output` is what the next prompt reads.
  Consequence: no `SessionV4` field is added.
- Decision: use a process-local fence for live late approvals, and keep resume `y` confirmation for cancelled non-idempotent commands.
  Evidence: a new process has an empty fence; SES-292 resume still has to distinguish crash from interrupt.
  Consequence: live late callbacks fail closed; resume policy stays.

## Surprises and Discoveries

- `start_completed_tool_batch` journals a call only at `before_tool`, so a card waiting for `y` is absent from the journal until approval.
- Interrupt currently discards completed sibling results when any call in the batch is unfinished.
- On `daa47b3`, Ctrl-C, Esc, and steer already fence the card. Workflow pause and an interaction-cancelled workflow pause did not: they cancelled the lifecycle without bumping `stream_generation`, clearing the card, or fencing the call. A later `ToolBatch` could present that approval again.

## Recovery and Rollback

Idempotence: cancelling an already cancelled call is a no-op. Pairing an already paired `Cancelled` output is a no-op.
Recovery: revert the branch. Delete `{scope}/turn-journal/` to drop the sidecar. Saved sessions keep whatever messages were written.

## Completion Record

Changed files:
- `src/turn_journal.rs`
- `src/main.rs`
- `src/app.rs`
- `src/stale_approval_tests.rs`
- `ARCHITECTURE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `TESTING.md`
- `docs/exec-plans/active/SES-stale-approval-cancellation.md`

Commands and results:
- Original interrupt fence (2026-12-23): `cargo test --locked --offline --bin ca -- turn_journal::tests interrupt_marks_started_tools_cancelled interrupt_pairs_unfinished_calls_and_rejects_late_approval -- --test-threads=1`: 17 passed.
- 2027-01-02 follow-up on `daa47b3`: before the workflow-pause fence, `workflow_pause_invalidates_pending_approval_and_fences_the_call`, `cancelled_turn_does_not_present_a_queued_approval`, and `late_approval_answer_after_workflow_pause_is_rejected` failed; `steer_interrupt_clears_approval_and_pairs_cancelled` already passed.
- After the fence: `cargo test --locked --offline --bin ca -- workflow_pause_invalidates_pending_approval_and_fences_the_call cancelled_turn_does_not_present_a_queued_approval late_approval_answer_after_workflow_pause_is_rejected live_approval_stays_bound_to_the_current_turn_generation steer_interrupt_clears_approval_and_pairs_cancelled interrupt_pairs_unfinished_calls_and_rejects_late_approval late_before_tool_after_cancel_is_rejected a_late_approval_for_card_a_does_not_run_card_b -- --test-threads=8`: 8 passed.
- `cargo build --locked --offline --bin ca` finished.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- `cargo test --locked --offline --bin ca` finished 5005 passed, 0 failed, 44 ignored.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270102T005056Z-36100/report.json` passed pyramid, the five focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` exited 1: this host has no `target/release/ca`, no installed `ca`, and no `codesign`.

Artifacts:
- Original receipt `scratch/check-change/runs/20261223T132706Z-12231/report.json`
- Follow-up receipt `scratch/check-change/runs/20270102T005056Z-36100/report.json`

Remaining risks:
- A tool that already started a side effect before interrupt can still finish that side effect; the late result is not applied, and the journal stays `Cancelled`.
- Headless and service turns do not use the interactive turn journal.
- Child-agent approval cards stay on the live child snapshot. Parent interrupt does not cancel those children.
- Resume `y` for a cancelled non-idempotent command remains the SES-292 confirmation path.

Harness updates:
- `ARCHITECTURE.md`, `CONTINUITY.md`, and `NEXT_STEPS.md` name the interrupt fence and cancellation pairing.
