# TEST-integrity — Advisory test-integrity check

Status: ACTIVE
Owner/session: cursor/test-integrity-advisory-a115
Last updated: 2026-12-21

## Goal

Before a turn completes, the host compares turn-owned file receipts and emits an advisory note when test assertions were deleted or loosened, test skips were added, or tests were deleted. The note never changes the independent review verdict, approvals, or completion.

## Non-Goals

- Blocking, approving, refusing, editing, reverting, or rerunning anything.
- Changing `ReviewReport.approved`, review findings, retries, or refusal.
- Loosening `src/permission.rs`, sandbox code, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Oracle comparison or Redhand source copy.

## Evidence and Current Behavior

- Source: completion uses `automatic_review::run_barrier` (`src/automatic_review.rs`). Verdicts come from a model `ReviewReport`. There is no deterministic test-change check.
- Source: `ReviewTracker.files` holds `FileMutationReceipt { path, before, after }` with `FileState::{Missing, Utf8}`. Shell edits enter through `command_mutations::finish` and `record_aggregate`.
- Source: `changes::is_test_path` recognizes `tests/` components, `*_test.*`, and `*.spec.*`.
- Source: uncaptured shell files stay on `FileMutationBatchReceipt.not_undoable`. Non-UTF-8 reads fail in undo capture.

## Scope

Allowed files:
- `src/test_integrity.rs` (create)
- `src/automatic_review.rs` (read-only receipt accessor, unchecked-path recording)
- `src/main.rs`, `src/headless.rs` (module, completion note)
- `src/tui/render.rs`, `src/tui/render_tests.rs` (optional display-only `/diff` badge)
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: process-local host note only. No session schema change.

## Design and Invariants

- `test_integrity::check(path, before, after)` is pure and compares occurrence counts.
- Turn aggregation suppresses a rename/move that keeps the same assertions.
- Uncaptured or non-UTF-8 files are reported as not checked.
- Output is bounded: 20 findings, 200-character messages, sanitized paths, no file bodies.
- Interactive and headless completion show `Test integrity: N findings`. `/diff` may show the same badge.
- Review outcomes stay identical with and without findings.

## Milestones

### M1 — Pure checker and fixtures
- edits: `src/test_integrity.rs`
- expected: language fixtures for deleted, loosened, skip, deleted tests; rename/add/non-test stay clean
- validation: `cargo test --bin ca test_integrity`

### M2 — Tracker receipts and completion note
- edits: accessor, shell `not_undoable`, interactive and headless notes
- expected: shell receipts included; review verdict unchanged
- validation: focused automatic_review, completion, and `/diff` tests

### M3 — Gates
- `cargo fmt`, focused tests, `python3 scripts/check-change.py`

## Acceptance Criteria

- Deleted assertions, loosened assertions, new skips, and deleted tests flag in Rust, Python, JS/TS, and Go fixtures.
- Rename/move with the same assertions does not flag. Added tests do not flag. Non-test changes do not flag.
- Shell-edit receipts are included. Uncaptured files are not checked.
- At most 20 findings; messages at most 200 characters; paths sanitized; no file bodies.
- Approved, findings, refusal, and retry review outcomes stay the same with findings present.
- Existing automatic_review, completion, and `/diff` tests pass.

## Validation

Focused: `python3 scripts/check-change.py --selector test_integrity --selector automatic_review --selector hrs293 --selector working_tree_diff`
Completion: `cargo fmt --all -- --check` and the focused check receipt
Manual/visual: `/diff` badge is display-only
Blocked checks: full `./scripts/verify.sh` is not required for this bounded change

## Progress

- [x] M1 pure checker
- [x] M2 completion wiring
- [x] M3 validation

## Decisions

- Decision: keep findings off `ReviewReport` so the model verdict cannot change.
  Evidence: `run_barrier` returns `ReviewReport` as the completion authority.
  Consequence: the host note is a separate advisory channel.
- Decision: aggregate occurrence counts across the turn so a move is not a deletion.
  Evidence: the task requires rename/move with the same assertions to stay clean.
  Consequence: per-file `check` remains available; turn reporting uses `check_receipts`.

## Surprises and Discoveries

- Headless records typed mutations only while `review_changes` is on. Integrity recording must still see those receipts when review is off.
- `is_test_path` does not match `test_*.py` or `*.test.js`. Integrity scope also treats those names and Rust `#[cfg(test)]` / `#[test]` regions as tests.

## Recovery and Rollback

Idempotence: the checker is a pure read of receipts. Recomputing the note is safe.
Recovery: revert the feature branch. No session or config migration.

## Completion Record

Changed files: `src/test_integrity.rs`, `src/automatic_review.rs`, `src/main.rs`, `src/headless.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results: focused `cargo test --bin ca` selectors passed (58). `cargo fmt --all -- --check` passed. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261221T132809Z-16378/report.json` failed at the pre-existing pyramid ceiling for `src/agent/subagent.rs` (64, ceiling 61). Clippy `-D warnings` still fails on pre-existing `crates/ca-automation` findings.
Artifacts: focused test log above; check-change receipt named here.
Remaining risks: occurrence counts can miss a rewritten assertion that keeps the same token counts. The check stays advisory.
Harness updates: continuity, next steps, architecture, and the knowledge index.
