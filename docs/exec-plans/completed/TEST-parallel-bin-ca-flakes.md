# TEST-parallel-bin-ca-flakes — Isolate parallel `ca` binary tests

Status: COMPLETE
Owner/session: cursor/parallel-test-flakes-4df1
Last updated: 2027-01-01

## Goal

`cargo test --locked --offline --bin ca` with default threads no longer fails the jobs, recovery, sidecar, skill-directory reminder, identity-probe mtime, background-job reminder, turn-journal resume, or fake-tmux tests that pass in isolation or with `--test-threads=1`.

## Non-Goals

- Linux Shift+Enter snapshots, `NO_COLOR` snapshots, and host-env failures (`rg` via `/exec-daemon`, `XDG_CONFIG_HOME`, schema count, Tokio reactor baselines, `skill_cli` command builtin).
- Pyramid comment ceilings and Clippy findings in untouched files.
- Approvals, `src/permission.rs`, sandbox policy, and `evaluate_harness`.
- Merging the pull request.

## Evidence and Current Behavior

Baseline on `5e6749d`, `cargo test --locked --offline --bin ca -- --nocapture`: 4901 passed, 34 failed, 44 ignored. Known parallel flakes reproduced in a jobs/recovery/sidecar/tools/session group (`--test-threads=8`, 5 runs):

- Jobs tests start commands with cwd `/tmp`. `JobManager` leases `activity_roots` including cwd (`src/jobs.rs` around the workspace activity lease). `roots_overlap` treats `/tmp` as overlapping every tempfile under `/tmp` (`src/recovery.rs` `roots_overlap`). Exclusive restore then fails with `workspace has active local CA work`. Observed: `workspace_restore_blocks_native_command_before_process_spawn`, `native_command_retains_workspace_activity_until_terminal_status`, many `recovery::tests::*`, `bare_typed_file_mutation_obeys_global_workspace_restore_exclusion`, and job starts refused with the same ownership error.
- `capture_handles_close_when_a_job_finishes` and `finished_jobs_release_their_capture_descriptors` count process-wide `/dev/fd`. Parallel tests open unrelated descriptors (`baseline 44, after 96`).
- `read_file_names_a_nearby_skill_directory_once` uses process-global `OnceLock<Mutex<Option<LiveProximity>>>`. A different cwd rebuilds that slot and clears the reminded set, so the second read names the skill again.
- `finished_background_command_is_named_on_the_next_tool_result` records into a process-global pending queue. A parallel successful tool takes that reminder, so the asserting `read_file` sees only `hello`.
- `identity_probe_cache_rejects_same_length_rewrite_even_with_restored_mtime` fails in isolation on this host (10/10 earlier, and `--exact` now). Same-length rewrite plus restored mtime can land in one timestamp tick, so device/inode/len/mtime/ctime still match and the cache returns the old ids. This is a production cache correctness bug, not only a parallel flake.
- Sidecar tests passed in the 5 group runs and the full baseline. They still share the global workspace registry, so they stay in the retest set after jobs stop leasing `/tmp`.
- `external_runtime::tests::cancelled_download_drops_staging_and_never_registers_the_runtime` failed once in the full parallel baseline (`request ended before headers`) and passed 15/15 isolated. The mock server panics on client EOF; the test waits with fixed sleeps.

`Inferred`: instruction proximity uses the same single-slot global pattern as skill proximity.

## Scope

Allowed files:
- `src/jobs.rs` (tests: per-test cwd, owner-scoped capture fds, polling)
- `src/session.rs` (identity probe cache content hash)
- `src/skill_proximity.rs`, `src/instruction_proximity.rs`
- `src/background_reminder.rs`, `src/agent/tools.rs`
- `src/external_runtime.rs` (cancelled-download mock and wait)
- `src/turn_journal.rs` (resume retries a brief busy lock)
- `src/terminal_sessions.rs` (spawn retries `ExecutableFileBusy`)
- `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox implementation, `crates/ca-automation/src/self_improvement/harness.rs`
- Oracle and `reference/` trees

Runtime state affected: none. Tests use tempfile directories. Do not mutate user config or sessions.

## Design and Invariants

- Job tests use a unique tempfile cwd and matching roots. Policy assertions that `/tmp` is a sandbox writable root stay.
- Capture-fd tests count `/dev/fd` targets under that owner's `ca-inference-tests-*` artifact directory.
- Identity cache stores SHA-256 of the probed bytes. A stamp-matching hit re-reads and verifies the hash when `max_uncached_bytes > 0`. When the uncached byte budget is 0, stamp-only hits remain so the warmed inventory test can skip re-reads. Verification reads do not consume `max_uncached_bytes`.
- Skill and instruction proximity keep one live state per canonical root (or roots list).
- Background reminders are keyed by `JobOwner`. `attach_live_notices` takes only that owner's queue.
- Waits poll with a deadline. No `#[ignore]`.
- Workspace overlap rules stay unchanged.
- `turn_journal::resume` retries `WouldBlock` for up to 1s, then still treats a live owner as not a crash.
- Tmux spawn retries `ExecutableFileBusy` inside the existing 3s command timeout.

## Milestones

### M1 — Characterize
- Reproduce parallel group failures. Done.

### M2 — Isolate shared state
- Jobs tempfile cwd, owner-scoped fd counts, per-root proximity, owner-keyed reminders, identity hash verify. Done.

### M3 — Timing
- Replace jobs and cancelled-download fixed sleeps with deadline polls. Mock server accepts client EOF. Done.

### M4 — Validate
- Focused parallel group at least 5 times. Done.
- Full `cargo test --locked --offline --bin ca` three times with `RUST_MIN_STACK=16777216`. Done.
- `cargo fmt --all -- --check`. Done.

## Acceptance Criteria

- Named flake tests pass in isolation and in default-thread `cargo test --bin ca`.
- Identity mtime rewrite is rejected after cache warmup.
- Warmed inventory with `max_uncached_bytes = 0` still saves.
- Skill reminder is named once per workspace even when other tests use other roots.
- Background reminder stays on the next result for the same owner.
- Recovery exclusive restore of a tempfile workspace succeeds while unrelated jobs run.
- Journal resume recovers after a brief foreign lock holder exits, and a live owner is still not treated as a crash.
- Fake-tmux list succeeds while the script write fd is released within 50ms.

## Validation

Focused:
- Isolation retries of the named flakes: 5/5 each after the corresponding fix.
- Flake group (`jobs:: recovery:: schedule_compat_runtime::` plus the named tools/session tests) at default-related parallel threads: 8/8 runs, 101 passed.
- Related modules default-thread parallel: 259 passed, 0 failed, 1 ignored.
- `cargo fmt --all -- --check`: passed.

Completion:
- After rebase onto `main` at `beaf2e7`, three full parallel `--bin ca` runs of `target/debug/deps/ca-ec6a30e6515f9e4b` with `RUST_MIN_STACK=16777216` and default threads:
  - Run 1: 4935 passed, 4 failed, 44 ignored, 150.65s
  - Run 2: 4935 passed, 4 failed, 44 ignored, 150.80s
  - Run 3: 4935 passed, 4 failed, 44 ignored, 151.45s
- The 4 remaining failures are identical across the three runs and also fail in isolation: `isolated_child_command_runs_only_through_the_confined_worker`, `release_worker_runs_one_command_only_after_confinement_and_acceptance`, `linux_confinement_denies_sibling_io_and_blocks_tcp_and_udp`, and `write_access_native_export_and_seatbelt_copy_use_user_permissions`. The wrapper is not built on this host. None of the known parallel flakes failed.
- Jobs (34), recovery (52), sidecar-named tests (5), terminal_sessions (8), `read_file_names_a_nearby_skill_directory_once`, `identity_probe_cache_rejects_same_length_rewrite_even_with_restored_mtime`, `finished_background_command_is_named_on_the_next_tool_result`, `crash_without_cancelled_marker_still_holds_started_tools`, `resume_pairs_cancelled_ids_without_reopening_the_live_fence`, `resume_waits_out_a_brief_foreign_lock_holder`, and `list_retries_while_the_executable_is_still_open_for_write` passed in all three full runs.
- `terminal_sessions::` parallel module stress: 0/30 failed after the busy-exec retry. `turn_journal::` parallel module stress: 0/8 failed after the lock retry.
- `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, and `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed after the rebase.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T061008Z-540566/report.json` passed pyramid, the focused selectors, and format. Lint failed because that script runs Clippy without `--no-deps` and reports pre-existing `crates/ca-automation` findings.

Blocked checks:
- Post-task install: `bash tools/bug257_install.sh` exited 1 because this host has no `target/release/ca`, no installed `ca`, and no `codesign`.
- `check-change.py` lint without `--no-deps`: pre-existing `crates/ca-automation` findings, out of scope.

## Progress

- [x] Reproduced baseline and group flakes.
- [x] Implementation.
- [x] Validation.

## Decisions

- Decision: Keep stamp-only cache hits only when `max_uncached_bytes == 0`.
  Evidence: `warmed_identity_inventory_skips_unrelated_legacy_history_and_preserves_its_bytes` sets that budget to 0 after warmup.
  Consequence: Default saves re-read cached files and compare SHA-256, so a restored mtime cannot hide a rewrite.
- Decision: Do not serialize the whole suite.
  Evidence: The collisions are shared cwd `/tmp`, process-wide fd counts, and process-global reminder maps.
  Consequence: Tests keep default threads.

## Surprises and Discoveries

- Identity mtime test fails in isolation on this ext4 host because rewrite and mtime restore share a timestamp tick.
- Full baseline recovery tests passed once; the jobs+recovery group failed recovery restore almost every run.
- Sidecar tests did not fail in the group runs or the full baseline. They passed again after jobs stopped leasing `/tmp`.
- `cancelled_download_drops_staging_and_never_registers_the_runtime` failed in the full parallel baseline and is included with the timing fixes.
- After rebase onto `beaf2e7`, one parallel run failed `crash_without_cancelled_marker_still_holds_started_tools` and `resume_pairs_cancelled_ids_without_reopening_the_live_fence` with `resume(...).unwrap()` on `None`. `resume` maps `WouldBlock` to no plan. A child that inherits the lock fd across fork makes that look like a live owner. `resume_waits_out_a_brief_foreign_lock_holder` failed before the retry and passed after it.
- `lists_sorted_safe_summaries` failed once with `CommandFailed("")`. Parallel module runs reproduced the same empty spawn error on other fake-tmux tests. A write-then-exec loop under spawn load hit `ETXTBSY` 20/400.

## Recovery and Rollback

Revert the branch commits. No runtime state is written.

## Completion Record

Changed files: `src/jobs.rs`, `src/session.rs`, `src/skill_proximity.rs`, `src/instruction_proximity.rs`, `src/background_reminder.rs`, `src/agent/tools.rs`, `src/external_runtime.rs`, `src/turn_journal.rs`, `src/terminal_sessions.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results: after rebase onto `beaf2e7`, three full parallel `--bin ca` runs, each 4935 passed / 4 failed / 44 ignored; `cargo fmt --all -- --check`, pyramid, and `--no-deps` Clippy passed.
Artifacts: `/tmp/ca-full-parallel-baseline.log`, `/tmp/ca-full-parallel-final-{1,2,3}.log`.
Remaining risks: Linux confinement tests fail because the wrapper is not built. Default identity saves now re-read cached files to verify SHA-256. A journal lock held longer than 1s still looks like a live owner.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`.
