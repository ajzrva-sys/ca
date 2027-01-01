# SEC-destructive-edit-approval — Ask before edits that delete most of a file

Status: COMPLETED
Owner/session: cursor/destructive-edit-approval-a014
Last updated: 2027-01-01

## Goal

An edit or write that would delete more than half of a non-trivial existing file requires explicit user approval, even in modes that would otherwise auto-allow the edit. The approval card names the loss, for example `removes 412 of 530 lines`. Approving the card still applies the rewrite.

## Non-Goals

- Editing `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Auto-approving, auto-granting, or skipping an approval.
- Blocking the rewrite after the user approves it.
- Changing deny-rule precedence.

## Evidence and Current Behavior

- `src/precise_edit.rs` applies exact-string replacements. It does not measure how much of the file the result would remove.
- Interactive `tool_needs_approval` returns false for `ApprovalMode::RunEverything`. `AutoReview` treats built-in writes as safe through `auto_review_safe_invocation`.
- `BrokerDecision::AllowedByRule` executes immediately in `execute_pending_tools_in_privacy_context`.
- Headless yolo executes writes without a human. Service waits only when the broker decision is not `AllowedByRule`.
- `execute_code` cannot raise a card; a call that needs approval returns an error.
- A child yolo write becomes `AllowedByRule` in `resolve_policy_prompt`.

## Scope

Allowed files:
- `src/precise_edit.rs`
- `src/config.rs`
- `src/main.rs`
- `src/headless.rs`
- `src/service.rs`
- `src/execute_code.rs`
- `src/agent/subagent.rs`
- `src/automatic_review.rs`
- `src/tui/render.rs`, `src/tui/render_tests.rs`
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`

Runtime state affected: process-local threshold copied from config at load. No session format change.

## Design and Invariants

- Default loss threshold is 50 percent of lines or bytes, whichever trips first. Loss must be strictly greater than the threshold.
- A file is non-trivial when it has at least `destructive_edit_min_lines` lines (default 20) or at least 512 bytes.
- Small files, new files, growth, and edits at or below the threshold keep the previous approval path.
- The check can only add a prompt. Deny still wins. An existing prompt is not duplicated.
- Headless with no approver fails with the loss reason. `execute_code` returns that approval is required. Service asks the client when the call would otherwise run.
- `[agent] destructive_edit_loss_percent` and `[agent] destructive_edit_min_lines` follow the existing `[agent]` config pattern.

## Milestones

### M1 — Detector and failing tests
- Add loss measurement and proposed-content simulation in `src/precise_edit.rs`.
- Expected: threshold, small-file, and auto-mode tests fail before the gates exist.

### M2 — Approval gates
- Hold interactive, headless, service, script, child, and automatic-review writes that trip the detector.
- Show the loss reason on the approval card.

### M3 — Validation
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- focused tests, then `cargo build --locked --offline --bin ca` and `cargo test --locked --offline --bin ca`

## Acceptance Criteria

- A yolo or auto-review rewrite that removes more than 50 percent of a 20-line file queues one approval card and does not write.
- The card reason names the removed line count.
- Exactly 50 percent loss does not trip the hold.
- A small file rewrite stays on the previous auto-allow path.
- A deny rule still denies.
- After approval, the rewrite can proceed.
- Headless yolo fails with the loss reason instead of writing.

## Validation

Focused: `cargo test --locked --offline --bin ca destructive_edit`
Completion: fmt, pyramid, clippy `--bin ca --no-deps`, full `--bin ca` tests after building `ca`.
Manual/visual: approval card render test.
Blocked checks: record install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 detector and tests
- [x] M2 gates
- [x] M3 validation

## Decisions

- Decision: keep the check out of `src/permission.rs`.
  Evidence: the task forbids loosening that file; yolo and auto-review already skip the broker prompt for writes.
  Consequence: each approval gate applies a second, tightening hold after the broker decision.
- Decision: default threshold 50 percent, min 20 lines or 512 bytes.
  Evidence: the task asked for 50-60 percent and a non-trivial size floor.
  Consequence: ordinary small-file rewrites stay auto-allowed; large shrinks ask.

## Surprises and Discoveries

- Auto-review currently treats built-in writes as safe invocations, so the hold must cover auto-review as well as yolo.

## Recovery and Rollback

Idempotence: re-running tests is safe. Recovery: revert the branch commits. No session migration.

## Completion Record

Changed files: `src/precise_edit.rs`, `src/config.rs`, `src/main.rs`, `src/headless.rs`, `src/service.rs`, `src/execute_code.rs`, `src/agent/subagent.rs`, `src/automatic_review.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused tests passed: `destructive_edit` (6), `destructive_write` (6), `yolo_small_file_rewrite_stays_auto_allowed`, `every_command_id_is_one_feature_map_row`. `cargo build --locked --offline --bin ca` finished. `cargo test --locked --offline --bin ca` finished 4952 passed, 0 failed, 44 ignored.
Artifacts: none
Remaining risks: a failed proposed-content simulation does not hold; the later tool execution still fails without writing. Install was not attempted until after the PR.
Harness updates: CONTINUITY, NEXT_STEPS, USER_GUIDE, CONFIGURATION, ARCHITECTURE, INDEX, TESTING.
