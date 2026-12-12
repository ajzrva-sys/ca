# SES-292 — Fsynced in-flight turn journal

Status: ACTIVE
Owner/session: cursor/inflight-turn-journal-81aa
Last updated: 2026-12-12

## Goal

After an interactive `ca` process is killed while a tool batch is running, reopening the session surfaces side effects that already started, prepares the next provider request from the saved session, and asks before any unfinished non-idempotent command runs again.

## Non-Goals

- A second workflow or schedule engine.
- Replaying a stored provider request or response.
- Changing `SessionV4` or `/rewind`.
- Moving in-process provider retries out of `src/turn_recovery.rs`.
- Storing credentials, raw tool arguments, or provider bodies.

## Evidence and Current Behavior

- `SessionV4` in `src/session.rs` stores completed messages. `completed_turns` is what `/rewind` uses.
- `src/turn_recovery.rs` keeps `FrozenRequest` in process memory and its module note says it never serializes requests or credentials.
- `src/turn_ledger.rs` rewrites an assistant message only after tool calls exist on that message.
- `src/schedule_journal.rs` and `src/workflow.rs` already have durable journals for schedules and workflows.
- `src/undo.rs` `FileMutationBatchReceipt` carries the mutation digest, action, and per-file receipt. `src/recovery.rs` journals typed edits, not an in-flight tool batch.
- `start_completed_tool_batch` in `src/main.rs` runs the batch on a worker thread. A kill before that batch returns leaves no durable record of which calls had started.
- Inferred: a session file saved before the batch finishes can omit tool results even when files on disk already changed.

## Scope

Allowed files:
- `src/turn_journal.rs`
- `src/main.rs`
- `src/app.rs`
- `src/session.rs`
- `src/tui/input.rs`
- `ARCHITECTURE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `docs/exec-plans/active/SES-292-inflight-turn-journal.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/turn_recovery.rs` behavior, other than the caller dropping a frozen body on resume
- Session V4 schema fields

Runtime state affected:
- A new directory `{session access scope}/turn-journal/` beside the session store. One JSON file and one lock file per session id. Deleted with the session.

Interfaces and dependencies:
- `SessionAccessCoordinator::scope`
- `FileMutationBatchReceipt` digest, action, id, and safe paths
- `ToolRegistry` mutation class for repeat classification
- Interactive tool batch, approval execution, and session load

## Design and Invariants

The journal is version 1 JSON. Each tool record stores the user message id, tool call id, tool name, SHA-256 of the argument bytes, approval decision, repeat class, phase (`started` or `finished`), and an optional undo receipt (batch id, digest, action, safe paths). Argument text, file bodies, and provider payloads are not fields.

`begin` creates the file and takes an exclusive non-blocking flock before a tool batch runs. `before_tool` fsyncs a `started` record before the tool body. `after_tool` fsyncs `finished` and the undo receipt. `close` runs only after the completed turn is saved. A missing file, or a live flock, is not a crash. An open file whose owner has died is a crash.

On resume the plan lists reconciled finished calls, unfinished idempotent reads, and unfinished non-idempotent commands. `y` allows those commands to run. `n` and `Esc` keep them held. The same tool-call id is not executed again until that confirmation. A new provider request is built from the saved messages plus a short preface. `turn_recovery` continuation state is dropped while that re-prepare flag is set, then in-process retries work again.

An unreadable journal is quarantined, holds tools, and is renamed aside only after `y`.

## Milestones

### M1 — journal and crash test
- `src/turn_journal.rs` with fsync, flock, resume, and a child process that aborts after a side effect and before completion.
- Validation: `cargo test --bin ca turn_journal::tests::crash_between_tool_start_and_completion_is_reconciled_on_resume -- --exact`

### M2 — interactive wiring
- Open the journal in `start_completed_tool_batch`, record calls around dispatch, resume in `apply_session_state`, confirm with `y`/`n`, re-prepare in `start_llm_turn`, close after a saved turn, delete the file when the session is purged.

## Acceptance Criteria

- A process that dies after a tool start record is fsynced and after a side-effect file is written, but before tool completion, resumes to a plan that names the finished mutation, holds `run_command`, and allows `read_file`.
- The journal bytes do not contain the tool argument secret.
- The resume preface says the provider request is prepared from the saved session.
- A live flock is not treated as a crash.
- A clean close leaves no journal file.
- An unreadable journal does not run tools until `y` retires it.

## Validation

Focused:
- `cargo test --bin ca --locked turn_journal::tests -- --test-threads=8` passed: 5 passed, 0 failed.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261212T151639Z-17042/report.json`: pyramid, focused, and format passed. Lint failed. It is not a full gate.

Completion:
- `cargo fmt --all -- --check` passed inside that receipt.
- `cargo clippy --locked --offline -p ca --all-targets --no-deps -- -D warnings` failed on pre-existing Linux findings outside this diff: `src/agent/client_tests.rs` unused `mut`, macOS-only helpers in `src/worktree.rs`, and `u32::from` of values that are already `u32` in `src/role_run.rs` and `src/workspace_materialization.rs`. `src/turn_journal.rs` is not in that list.
- `./scripts/verify.sh` uses workspace Clippy. On this Linux host that stage fails in untouched `crates/ca-automation` on `libc` casts that are already the destination width (`unnecessary_cast` / `useless_conversion`) plus `manual_range_contains` in `private_files/native.rs`. Those files were not edited.

Manual/visual:
- Not run. The resume notice is a status line, covered by the plan text assertions.

Blocked checks:
- `tools/bug257_install.sh` is a macOS `codesign` installer. This host has no installed `ca` and no `codesign`.
- Workspace `./scripts/verify.sh` cannot pass its lint stage on this Linux host because of the untouched `ca-automation` casts above.

## Progress

- [x] Journal module and crash test written
- [x] `cargo test --bin ca --locked turn_journal::tests -- --test-threads=8` passed: 5 passed, 0 failed (2026-12-12)
- [x] Interactive wiring compiled in that same test binary
- [x] Focused `scripts/check-change.py` receipt `scratch/check-change/runs/20261212T151639Z-17042/report.json`: pyramid, focused, and format passed; lint failed on untouched `ca-automation`
- [x] `./scripts/verify.sh` lint is blocked on this Linux host by those same untouched `libc` casts

## Decisions

- Decision: keep the journal beside the session access scope, not inside `SessionV4`.
  Evidence: completed turns already have a schema; the gap is the in-flight batch.
  Consequence: resume reads one sidecar file and does not migrate old sessions.
- Decision: store the undo receipt's identity and digest, not file bytes.
  Evidence: `FileMutationBatchReceipt` already hashes before/after content, and file bytes can hold secrets.
  Consequence: resume can name the mutation and can still use the existing undo stack when that process recorded it.
- Decision: treat every unfinished `run_command`, `run_privileged`, email tool, and mutating or unknown tool as non-idempotent.
  Evidence: the journal does not keep the raw command, so it cannot prove a command was safe to repeat.
  Consequence: those calls wait for `y`.

## Surprises and Discoveries

- `cargo test --bin ca --locked turn_journal::tests` passed on Linux after `libssl-dev` was installed. The crash child aborted after the side-effect file was fsynced, and resume held `run_command`, skipped the finished `write_file`, and allowed `read_file`.
- `cargo clippy -p ca --all-targets --no-deps -- -D warnings` no longer reports `src/turn_journal.rs`. It still fails on pre-existing Linux findings: unused `mut` in `src/agent/client_tests.rs`, macOS-only worktree helpers, and `u32::from` casts that are already `u32` on this host. `cargo clippy --bin ca` also fails in `ca-automation` on the same class of host-width casts. Those files were not part of this change.

## Recovery and Rollback

Idempotence: `begin` reuses an open journal held by this process. `close` removes the JSON. A crash while the file is open is reconciled again on the next resume. Confirming a repeat is not durable, so a second crash asks again.

Recovery: delete `{scope}/turn-journal/` to drop the sidecar. Saved sessions stay. Revert the branch to remove the feature. Do not rewrite `SessionV4` files for this change.

## Completion Record

Changed files:
- `src/turn_journal.rs`
- `src/main.rs`
- `src/app.rs`
- `src/session.rs`
- `src/tui/input.rs`
- `ARCHITECTURE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `docs/exec-plans/active/SES-292-inflight-turn-journal.md`

Commands and results:
- `cargo test --bin ca --locked turn_journal::tests -- --test-threads=8`: 5 passed, 0 failed.
- `python3 scripts/check-change.py` with those five selectors: pyramid passed, focused passed, format passed, lint failed. Receipt `scratch/check-change/runs/20261212T151639Z-17042/report.json`.
- `cargo clippy --locked --offline -p ca --all-targets --no-deps -- -D warnings`: failed outside this diff. No `src/turn_journal.rs` finding.

Artifacts:
- `scratch/check-change/runs/20261212T151639Z-17042/report.json`
- `scratch/check-change/runs/20261212T151639Z-17042/lint.log`

Remaining risks:
- A second crash after `y` asks again. Confirming a repeat is not written to disk.
- Workspace Clippy on Linux fails in untouched `ca-automation` because `libc` integer widths match the cast destination on this host.

Harness updates:
- `ARCHITECTURE.md`, `CONTINUITY.md`, and `NEXT_STEPS.md` name the sidecar journal.
