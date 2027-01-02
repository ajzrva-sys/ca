# TEST-isolated-worker-handshake-race — Publish isolated-worker handshake files atomically

Status: COMPLETE
Owner/session: cursor/isolated-worker-handshake-race-396d
Last updated: 2027-01-02

## Goal

`isolated_worker::tests::release_worker_runs_one_command_only_after_confinement_and_acceptance` no longer fails under parallel `cargo test --bin ca` because a waiter reads a handshake file after `exists()` and before the writer finishes the bytes. Confinement and acceptance assertions stay the same. Sandbox grants stay the same or stricter.

## Non-Goals

- Approvals, `src/permission.rs`, sandbox policy, and `evaluate_harness`.
- Sleeps, retries of the test, or `#[ignore]`.
- Merging the pull request.

## Evidence and Current Behavior

- `src/isolated_worker.rs` `serve_ready` published `ready.json` with `std::fs::write`. That call creates the destination, then writes the bytes.
- `launch_confined` waited until `ready.json` existed, then parsed it. A torn read returned `ready identity is unreadable`.
- The worker waited until `dispatch.json` existed, then parsed it. A torn read exited without running the command, and the host reported no command result.
- Busy-polling a real confined Linux worker on `daa47b3` observed an empty `ready.json` 70 times in 200 launches. The production 20 ms poll missed that window in 200 launches. The named test passed in isolation, in 60 `isolated_worker` module runs with `--test-threads=32`, and in two full `cargo test --locked --offline --bin ca` runs on `daa47b3` (5000 passed, 0 failed, 44 ignored). PR #119 recorded one parallel full-suite failure of the named test that then passed in isolation.

## Scope

Allowed files:
- `src/isolated_worker.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox implementation, `crates/ca-automation/src/self_improvement/harness.rs`
- Oracle and `reference/` trees

Runtime state affected: none. Tests use tempfile directories.

## Design and Invariants

- Handshake files are written to a sibling temp path and renamed onto the final name. Readers never observe a created-but-empty `ready.json`, `dispatch.json`, or `result.json`.
- Host and worker wait until the JSON handshake parses. An empty or incomplete file is not treated as ready.
- A command still runs only after confinement reports `process-protection` and the host accepts the ready identity.
- A timeout still kills the worker and does not fall back in-process.
- On handshake timeout, the host kills the child before reading stderr so a live worker cannot block that read.

## Milestones

### M1 — Characterize
- Reproduce the torn `ready.json` read on the confined worker. Done.

### M2 — Atomic publish
- Publish handshake files by temp write plus rename. Wait for a complete JSON report. Done.

### M3 — Validate
- Focused tests, format, pyramid, clippy, module loops, and full suite. Done.

## Acceptance Criteria

- `release_worker_runs_one_command_only_after_confinement_and_acceptance` still requires `process-protection` before the command, rejects a mismatched grant, rejects a missing capability, and runs the accepted command once.
- `empty_ready_file_is_not_a_complete_handshake` treats an empty `ready.json` as incomplete.
- `published_handshake_file_is_complete_when_visible` never observes a torn published report.
- Busy-polling the confined worker after the fix sees a complete `ready.json` on every launch.

## Validation

Focused: `cargo test --locked --offline --bin ca isolated_worker -- --test-threads=32` finished 8 passed, 0 failed.
Completion: `cargo build --locked --offline --bin ca` finished. `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, and `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Before the fix, 60 module runs passed and two full suites each finished 5000 passed, 0 failed, 44 ignored. After the fix, 60 module runs passed. Two full suites each finished 5002 passed, 0 failed, 44 ignored. Two other full suites failed only the open #102 identity-scan flake. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270102T012425Z-192267/report.json` passed pyramid, the four focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings.
Manual/visual: none.
Blocked checks: `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`. `./scripts/verify.sh` was not run.

## Progress

- [x] Characterized the torn handshake read.
- [x] Published handshake files atomically.
- [x] Record after-fix loop and full-suite counts.

## Decisions

- Decision: fix production handshake publication rather than lengthening the test timeout.
  Evidence: busy-poll of the real worker saw empty `ready.json` files.
  Consequence: sandbox policy is unchanged; the handshake is stricter because a visible file now contains the complete report.

## Surprises and Discoveries

- The 20 ms production poll often misses the create-then-write window, which matches a flake that passes in isolation and fails once under parallel load.

## Recovery and Rollback

Revert `src/isolated_worker.rs` and the harness notes. No runtime state is migrated.

## Completion Record

Changed files: `src/isolated_worker.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan.
Commands and results: busy-poll of a real confined Linux worker saw empty `ready.json` 70/200 before the fix and 0/200 after. Focused `isolated_worker` tests finished 8 passed. Before the fix, 60 module runs with `--test-threads=32` passed and two full suites each finished 5000 passed, 0 failed, 44 ignored. After the fix, 60 module runs passed. Two full suites each finished 5002 passed, 0 failed, 44 ignored. Two other full suites failed only the open #102 identity-scan flake. `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, and `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270102T012425Z-192267/report.json` passed pyramid, the four focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings.
Artifacts: `/tmp/full-suite-before-1.log`, `/tmp/full-suite-before-2.log`, `/tmp/full-suite-after-1.log` through `/tmp/full-suite-after-4.log`, `scratch/check-change/runs/20270102T012425Z-192267/report.json`.
Remaining risks: `./scripts/verify.sh` was not run. Install was not run on this host.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`.
