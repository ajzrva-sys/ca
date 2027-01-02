# EVAL-reviewed-session-regression — Reviewed-session fixtures and mutation check

Status: COMPLETE
Owner/session: cursor/reviewed-trace-fixtures-0c37
Last updated: 2027-01-01

## Goal

Turn any reviewed session, not only a failed one, into an offline regression fixture with an editable expectations file, then prove the fixture is sensitive by requiring every tool-call mutant to fail.

## Non-Goals

- Live model calls, network replay, or a second executor.
- Changing approval, permission, sandbox, session format, or `evaluate_harness`.
- Copying Agent VCR or other external source.
- Replacing failed-session request replay.

## Evidence and Current Behavior

- `src/eval_matrix.rs` `capture_failed_session_fixture` rejects a session unless `session_failed` is true (`session is not marked failed`).
- CLI is `ca eval-matrix export --session-file` and `replay --fixture`. There is no `capture --session`, `--reviewed`, expectations file, or `--mutate`.
- Capture already redacts with `request::safe_text` and `redact_and_strip_value`.
- `src/mutation_sensitivity.rs` mutates source versus tests at turn completion. It does not mutate recorded tool-call traces.
- Sessions store messages, tool calls, and results. They do not store original wire bodies.

## Scope

Allowed files:
- `src/eval_matrix.rs`
- `docs/exec-plans/active/EVAL-reviewed-session-regression.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/permission.rs`, sandbox, `crates/ca-automation/src/self_improvement/harness.rs`
- `src/main.rs` giant `mod tests`
- user runtime config and saved sessions

Runtime state affected: capture reads a session file or session store and writes only caller-chosen fixture and expectations paths. Replay and `--mutate` are offline and read-only except for stdout.

Interfaces and dependencies:
- Existing schema `ca.failed-session-regression.v1`
- New schema `ca.reviewed-session-expectations.v1`
- CLI `ca eval-matrix capture --session <id> --reviewed`
- CLI `ca eval-matrix replay --fixture <path> --mutate`

## Design and Invariants

- `--reviewed` is required to capture a session that is not marked failed. Failed-session `export` stays unchanged unless `--reviewed` is passed.
- Capture writes the redacted regression fixture and a sibling editable expectations file: expected tool sequence, forbidden tools, expected tool results, and final-file assertions derived from successful `write_file` / `edit_file` calls.
- Replay without `--mutate` still checks rebuilt requests. When an expectations file is present, it also checks the recorded tool sequence, forbidden tools, results, and final-file assertions.
- `--mutate` builds drop, reorder, alter-args, and swap-results mutants of the recorded tool-call sequence. The unmutated fixture must pass. Each mutant must fail. A mutant that still passes is reported as a weak fixture.
- Capture and expectations reuse the existing redaction helpers. Replay and mutation never call a live model.
- Approvals, permission, sandbox, and `evaluate_harness` stay unchanged.

## Milestones

### M1 — Reviewed capture and expectations
- Capture any reviewed session and write editable expectations.
- Focused tests for successful-session capture, redaction, and the `--reviewed` gate.

### M2 — Replay expectations and mutation check
- Check expectations on replay.
- `--mutate` fails each mutant or reports a weak fixture.
- Focused tests for pass, fail, surviving weak mutant, and CLI.

### M3 — Harness docs
- CONTINUITY, NEXT_STEPS, ARCHITECTURE, INDEX, TESTING.

## Acceptance Criteria

- A reviewed successful session exports a redacted fixture and editable expectations.
- Capture of a successful session without `--reviewed` still fails.
- Replay of the unmutated fixture passes offline.
- `--mutate` reports success only when drop, reorder, alter-args, and swap-results mutants all fail the fixture.
- A deliberately weak expectations file reports the surviving mutant.
- Secrets from the session do not appear in the fixture or expectations file.
- Existing `eval_matrix` tests still pass.

## Validation

Focused:
- `cargo test --locked --offline --bin ca eval_matrix`

Completion:
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo test --locked --offline --bin ca`

Manual/visual:
- None. Offline CLI and library behavior.

Blocked checks:
- Record host limits after the commands run.

## Progress

- [x] M1 reviewed capture and expectations
- [x] M2 replay expectations and mutation check
- [x] M3 harness docs

## Decisions

- Decision: Keep the existing failed-session schema and add a sibling expectations file.
  Evidence: request replay already uses `ca.failed-session-regression.v1`.
  Consequence: old fixtures still replay; reviewed capture adds expectations beside the fixture.

- Decision: Mutation checks expectations against the mutated recorded trace, not a live rerun.
  Evidence: the task requires offline tests and no live model.
  Consequence: `--mutate` measures fixture sensitivity, not model robustness.

## Surprises and Discoveries

- Failed-session capture currently refuses any session that is not marked failed.

## Recovery and Rollback

Idempotence: capture overwrites only the caller-chosen fixture and expectations paths. Replay and `--mutate` are read-only.
Recovery: revert the branch commits. No session or config migration.

## Completion Record

Changed files: `src/eval_matrix.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, this plan.
Commands and results: `cargo build --locked --offline --bin ca` finished. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. `cargo test --locked --offline --bin ca eval_matrix` 25 passed. `cargo test --locked --offline --bin ca` finished 5007 passed, 0 failed, 44 ignored. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts (receipt paths, logs): none.
Remaining risks: mutation checks the recorded trace offline; it does not rerun a live model. Final-file assertions derived from `write_file` arguments are only as complete as the recorded calls unless `--workspace` is passed on replay.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, INDEX, TESTING.
