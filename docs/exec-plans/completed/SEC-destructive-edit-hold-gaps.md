# SEC-destructive-edit-hold-gaps — Close service and fail-closed holes in the destructive-edit hold

Status: COMPLETED
Owner/session: cursor/destructive-edit-hold-gaps-c87c
Last updated: 2027-01-01

## Goal

A destructive edit cannot proceed on the service path after only a generic mutating-tool approval, and a client that is asked to approve that edit sees the loss summary and a bounded preview of the real proposed change. If an existing file cannot be measured, the hold asks instead of letting the edit through.

## Non-Goals

- Editing `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Auto-approving, auto-granting, or skipping an approval.
- Changing `proposed_content` or the TUI approval-card preview path. A separate in-flight change owns model-supplied `_ca_edit_preview` stripping and the render card.
- Changing deny-rule precedence.

## Evidence and Current Behavior

- `src/precise_edit.rs` `approval_reason_from` returned `None` when `undo::read_file_state` failed. That function fails for files over 1 MiB, non-UTF-8 bytes, symlinks, and non-regular files (`src/undo.rs` `MAX_UNDO_FILE_BYTES`, `read_file_state`).
- `src/service.rs` `execute_service_call` asked for client approval when the broker decision was a prompt, then ran the destructive hold only when `manual` was false. A generic allow therefore skipped the hold.
- `wait_for_approval` emitted `ApprovalRequested` with name, reason, and network only. The client could allow a wipe without the loss summary or the proposed content.
- TUI queues one approval card that names the loss and shows the edit arguments. Headless fails the call with the loss reason. Service must not treat a generic earlier allow as that hold.
- Service protocol `ca.serve.v1` events may gain optional fields. Existing `approval_digest` and `email` already use `skip_serializing_if`.
- Before the fix, `destructive_edit_unreadable_existing_file_requires_approval` failed because an oversize existing file did not hold. `service_generic_approval_does_not_satisfy_destructive_write_hold` failed because the generic allow completed the wipe. `service_allow_rule_destructive_write_approval_includes_loss_and_preview` failed because `destructive` was absent.

## Scope

Allowed files:
- `src/precise_edit.rs`
- `src/service.rs`
- `src/acp.rs` (forward the new approval detail into the existing permission title)
- `docs/SERVICE_PROTOCOL.md`, `docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `src/tui/render.rs` card preview
- `oracles/`, `reference/`

Runtime state affected: none persisted. Service events gain optional fields.

## Design and Invariants

- Readable UTF-8 files keep the existing loss measurement.
- A missing file is still a create and does not hold.
- An existing path whose current state cannot be read holds with `cannot measure change:` plus `symlink`, `not UTF-8`, `file is 3.2 MiB`, or another concrete inspect/read reason.
- Service always runs the destructive hold after any generic approval. The dedicated approval event sets `destructive: true` and includes `loss_summary` and a bounded `preview` of the real current file versus the real proposed content. Model-supplied `_ca_edit_preview` is not used for that preview.
- Optional event fields are omitted when absent so older clients still see the released approval shape.
- Deny still wins. Approvals only get stricter.

## Milestones

### M1 — Failing tests
- Add fail-closed detector tests and service tests for the second approval and the new event fields.
- Expected: those tests fail on the current tree.

### M2 — Fail-closed detector and service hold
- Hold unreadable existing files.
- Require a separate destructive service approval and emit the new fields.

### M3 — Validation
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- focused tests, then `cargo build --locked --offline --bin ca` and `cargo test --locked --offline --bin ca`

## Acceptance Criteria

- After a client allows a generic write approval, a destructive rewrite still waits for a second approval and does not write.
- That second event names the loss and includes a preview of the real change.
- An allow rule that would skip the generic prompt still asks, and that event carries the same fields.
- Oversize, non-UTF-8, and symlink targets require approval with a `cannot measure change` reason.
- A missing file and a small readable rewrite keep the previous path.
- Existing new-file service approval still completes after one allow.

## Validation

Focused: `cargo test --locked --offline --bin ca destructive` and the new service test names.
Completion: fmt, pyramid, clippy `--bin ca --no-deps`, full `--bin ca` tests after building `ca`.
Manual/visual: none. Service coverage is the JSONL harness.
Blocked checks: install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 failing tests
- [x] M2 implementation
- [x] M3 validation

## Decisions

- Decision: keep the second service approval even when the first generic event could have carried the loss text.
  Evidence: the review requires a generic earlier approval not to satisfy the hold.
  Consequence: default service writes that trip the detector need two client allows.
- Decision: compute the service preview from the real file and real tool arguments.
  Evidence: a separate change owns `_ca_edit_preview` stripping; the client must see the proposed change.
  Consequence: `proposed_content` stays untouched in this change.

## Surprises and Discoveries

- Service `write_file` already prompts on the default path, which is why skipping the hold after `manual` hid the detector on the common client flow.
- Service overwrite of an existing file still requires a prior full `read_file` in the same turn. The new service tests read the file first so the hold, not that guard, is what they measure.

## Recovery and Rollback

Idempotence: re-running tests is safe. Recovery: revert the branch commits. No session migration.

## Completion Record

Changed files: `src/precise_edit.rs`, `src/service.rs`, `src/acp.rs`, `docs/SERVICE_PROTOCOL.md`, `docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan
Commands and results: `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused `cargo test --locked --offline --bin ca destructive` finished 18 passed, 0 failed. `cargo build --locked --offline --bin ca` finished. `cargo test --locked --offline --bin ca` finished 5003 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T210805Z-36324/report.json` passed pyramid, the three focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: none
Remaining risks: `approval_reason_from` still uses `proposed_content`, which a separate in-flight change owns. The service preview uses real tool arguments and the real file. A failed proposed-content simulation of a readable file still does not hold; later tool execution fails without writing.
Harness updates: CONTINUITY, NEXT_STEPS, USER_GUIDE, CONFIGURATION, SERVICE_PROTOCOL, ARCHITECTURE, INDEX, TESTING.
