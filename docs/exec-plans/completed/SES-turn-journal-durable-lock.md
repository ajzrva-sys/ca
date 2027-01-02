# SES-turn-journal-durable-lock — Durable journal lock and persist errors

Status: COMPLETE
Owner/session: cursor/turn-journal-durable-lock-e017
Last updated: 2027-01-01

## Goal

The in-flight turn journal takes an exclusive lock on every platform and reports cancel/close persist failures to the caller.

## Non-Goals

- Changing resume confirmation, the 1s lock-retry window, or journal schema.
- Loosening approvals, `src/permission.rs`, sandbox policy, or `evaluate_harness`.
- Adding `fs2` or `fd-lock`.

## Evidence and Current Behavior

- `src/turn_journal.rs` `lock_exclusive` uses non-blocking `flock` on Unix. The `cfg(not(unix))` arm ignores the file and returns `Ok(())`.
- `install_lock_retrying_brief_holders` retries `WouldBlock` for 1s. `resume` keeps that retry and still treats a live owner as no crash.
- `cancel_unfinished_tools` writes cancelled markers with `let _ = store_document(...)`.
- `close` writes the closed document with `let _ = store_document(...)` when a checkpoint is kept, and drops persist errors on the delete path.
- `interrupt_active_turn` in `src/main.rs` ignores the cancel result. Turn completion calls `turn_journal::close` and ignores errors.
- The pinned toolchain is Rust 1.97.1. `std::fs::File::try_lock` is available. `src/harness_questionnaire.rs` and `src/personality_preferences.rs` already use it. `fs2` and `fd-lock` are not dependencies.

## Scope

Allowed files:
- `src/turn_journal.rs`
- `src/main.rs`
- `src/turn_journal_persist_tests.rs` (new test module)
- `ARCHITECTURE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `TESTING.md`
- `docs/exec-plans/completed/SES-turn-journal-durable-lock.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- Open PR files for #92–#103 except the small caller updates in `src/main.rs`

Runtime state affected:
- `{session scope}/turn-journal/{session id}.lock` exclusive ownership on non-Unix targets.

Interfaces and dependencies:
- Existing `install_lock`, `resume`, cancel, and close paths.
- TUI `status_message` and process stderr.

## Design and Invariants

Unix keeps `flock(LOCK_EX | LOCK_NB)`. Non-Unix `lock_exclusive` calls a factored `lock_file_exclusive` helper that uses `File::try_lock`. `WouldBlock` maps to the existing live-owner error so the 1s retry still applies. Any other lock error is returned. The helper never returns `Ok` without holding the lock.

`cancel_unfinished_tools` and `close` return `io::Result`. A persist failure is returned after the in-memory cancel fence is applied. `close` keeps the open journal and lock when persist fails. Callers set a TUI status warning and write the same warning to stderr.

## Milestones

### M1 — characterization tests
- Persist-failure tests for cancel and close.
- Portable exclusive-lock test that runs on Linux.
- Validation: the new tests fail on the current ignore/no-op behavior once the API returns errors; lock exclusivity is asserted on the factored helper.

### M2 — lock and persist reporting
- Implement the non-Unix lock, propagate persist errors, and surface warnings from interrupt and turn completion.

## Acceptance Criteria

- A second process cannot take the journal lock on a platform that uses `lock_file_exclusive`. Failure to lock is an error.
- Cancel persist failure returns an error and is visible on TUI status and stderr.
- Close persist failure returns an error, leaves the journal held, and is visible the same way.
- Resume still waits out a brief foreign lock holder for up to 1s.

## Validation

Focused:
- `cargo test --locked --offline --bin ca turn_journal -- --test-threads=1` passed: 23 passed, 0 failed.

Completion:
- `cargo build --locked --offline --bin ca` finished.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- `cargo test --locked --offline --bin ca` finished 5005 passed, 0 failed, 44 ignored.

Manual/visual:
- Not run. Status text is asserted in the persist-warning test.

Blocked checks:
- Windows runtime lock behavior is not executed on this Linux host. The factored helper is tested here.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.

## Progress

- [x] Confirmed `main` at `daa47b3` still has the no-op non-Unix lock and ignored persist errors
- [x] Tests and implementation
- [x] Focused and completion checks recorded

## Decisions

- Decision: use `File::try_lock` on non-Unix instead of a create-new lock file.
  Evidence: MSRV/toolchain 1.97.1 includes `File::try_lock`, and the crate already uses it.
  Consequence: process death releases the lock; no stale lock-file owner protocol is required.

## Surprises and Discoveries

- This Linux host needed `libssl-dev` before `cargo build --locked --offline --bin ca` could finish. The crate cache was populated with `cargo fetch --locked` first because the snapshot had no registry.

## Recovery and Rollback

Idempotence: lock acquisition and journal writes stay retry-safe. A failed persist leaves the previous durable bytes in place.
Recovery: revert this branch. Existing journals remain version 1 JSON plus the sibling lock file.

## Completion Record

Changed files:
- `src/turn_journal.rs`
- `src/main.rs`
- `src/turn_journal_persist_tests.rs`
- `ARCHITECTURE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `TESTING.md`
- `docs/exec-plans/completed/SES-turn-journal-durable-lock.md`

Commands and results:
- `cargo build --locked --offline --bin ca` finished.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- Focused `turn_journal` tests: 23 passed.
- Full `cargo test --locked --offline --bin ca`: 5005 passed, 0 failed, 44 ignored.

Artifacts:
- None beyond the command output above.

Remaining risks:
- Windows exclusive locking was not executed on this host.

Harness updates:
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, and `TESTING.md`.
