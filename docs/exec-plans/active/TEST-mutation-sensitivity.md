# TEST-mutation-sensitivity — Pre-completion mutation-sensitivity check

Status: ACTIVE
Owner/session: cursor/mutation-sensitivity-check-aab1
Last updated: 2026-12-29

## Goal

Before ca accepts a claim that new or changed tests prove a change works, the host reverts the turn's non-test edits in an isolated copy, runs the relevant tests, and expects at least one failure. If those tests still pass, the claim is unproven and Done is held. The agent cannot approve that finding itself.

## Non-Goals

- A second executor, self-improvement runtime, or desktop-wide hook.
- Copying Fabrika source. The public README is idea evidence only.
- Changing session schema, permission floors, or sandbox policy.
- Merging the pull request.

## Evidence and Current Behavior

- Source: `src/acceptance.rs` records host work-event, verification-receipt, and reviewer claims. Passing reviewer verdicts are `Inferred`, not independently mutation-checked.
- Source: `src/turn_ledger.rs` rewrites a "tests passed" summary when no check ran, but it does not prove the tests would fail without the source change.
- Source: `src/test_integrity.rs` and PR #50 hold Done on deleted tests, deleted or relaxed assertions, and new skips. That gate does not ask whether the remaining tests observe the source change.
- Source: interactive completion uses `automatic_review::run_barrier` and `apply_interactive_final_review`. Headless completion uses `review_checked_candidate`. Both already hold on test-weakening findings.
- Inferred: a turn-start git baseline plus an isolated worktree can revert non-test files, run changed tests, and leave the user tree untouched.

## Scope

Allowed files:
- `src/mutation_sensitivity.rs` (create)
- `src/automatic_review.rs`
- `src/main.rs`
- `src/headless.rs`
- `src/config.rs`
- `src/role_run.rs`, `src/repository_automation.rs`, `src/harness_worker.rs` (HeadlessRunConfig fields)
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/CONFIGURATION.md`, `TESTING.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: process-local turn baseline, isolated worktree, and completion hold. No session schema change.

## Design and Invariants

- At turn start, capture git HEAD and dirty file contents.
- Run only when the turn changed both test and non-test files.
- Prefer a detached git worktree over mutating the user tree. Overlay the current working files, then restore non-test paths to the turn-start baseline.
- Run a bounded test command derived from the changed tests and project manifests, with a timeout.
- Tests that fail against the reverted source mark the claim proven. Tests that still pass mark it unproven, with file and test details, and hold Done.
- Independent review approval cannot clear an unproven finding.
- If the check cannot run (disabled, no changed tests, no changed source, no runnable command, timeout, worktree failure), record skipped with a reason. Never report skipped as passed.
- Always remove the isolated worktree, including on error, timeout, or panic. The user tree stays byte-identical.
- `[agent] mutation_sensitivity` defaults on. `[agent] mutation_sensitivity_timeout_secs` defaults to 60.
- Headless and interactive completion share the same hold. The TUI starts the check on a blocking worker.

## Milestones

### M1 — Isolated checker and fixtures
- edits: `src/mutation_sensitivity.rs`
- expected: a mutation the tests catch passes; a mutation the tests miss is unproven; skip cases record a reason; the user tree is unchanged after success and failure
- validation: `cargo test --locked --offline --bin ca mutation_sensitivity`

### M2 — Completion hold and config
- edits: tracker baseline, interactive hold, headless fail-closed, config knobs
- expected: reviewer approval cannot Finalize while an unproven finding remains
- validation: focused `mutation_sensitivity` and completion tests

### M3 — Gates
- `python3 scripts/check-change.py --selector mutation_sensitivity`

## Acceptance Criteria

- Changed tests that fail after reverting non-test files pass the check.
- Changed tests that still pass after that revert are flagged with file and test details and hold Done.
- No changed tests, no changed source, no runnable command, disable, and timeout record skipped with a reason and are not reported as passed.
- The working tree matches its pre-check bytes after a pass, an unproven finding, a skip, and a failed command.
- Existing `test_integrity` completion holds still apply.

## Validation

Focused: `python3 scripts/check-change.py --selector mutation_sensitivity`
Completion: focused receipt, `cargo fmt --all -- --check`
Manual/visual: not required
Blocked checks: full `./scripts/verify.sh` is not required for this bounded change

## Progress

- [x] M1 isolated checker
- [x] M2 completion hold
- [x] M3 validation

## Decisions

- Decision: revert turn-start non-test contents in an isolated worktree rather than applying a random mutant.
  Evidence: the task asks whether the new or changed tests prove the change; reverting the change is the direct question.
  Consequence: a new source file is removed in the copy; an edited file is restored to the turn-start bytes.
- Decision: skip rather than hold when the check cannot run.
  Evidence: the task says skipped with a reason, never passed.
  Consequence: a skip note is visible and Done is not held solely for a skip.

## Surprises and Discoveries

- None yet.

## Recovery and Rollback

Idempotence: the checker reads git and writes only an isolated worktree that it always removes.
Recovery: revert the feature branch. No session or config migration. `[agent] mutation_sensitivity = false` disables the gate.

## Completion Record

Changed files: `src/mutation_sensitivity.rs`, `src/automatic_review.rs`, `src/main.rs`, `src/headless.rs`, `src/config.rs`, `src/role_run.rs`, `src/repository_automation.rs`, `src/harness_worker.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/CONFIGURATION.md`, `TESTING.md`, this plan.
Commands and results: `cargo test --locked --offline --bin ca mutation_sensitivity` passed (9). `test_integrity` passed (19). `config_store_tests` passed (111). `cargo fmt --all -- --check` passed. `python3 scripts/check-change.py --selector mutation_sensitivity --selector test_integrity` receipt `scratch/check-change/runs/20261229T140530Z-17919/report.json` failed at the pre-existing pyramid ceilings. Clippy `-D warnings` still fails on pre-existing findings outside this change. `cargo build --release --locked --offline --bin ca` finished; `target/release/ca --version` printed `ca 0.1.225`.
Artifacts: focused test log; check-change receipt named here.
Remaining risks: a large Cargo workspace can hit the timeout and skip. Non-git workspaces skip. The check reverts source rather than applying a random mutant.
Harness updates: continuity, next steps, architecture, configuration, testing, and the knowledge index.
