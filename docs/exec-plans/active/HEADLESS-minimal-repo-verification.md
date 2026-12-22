# HEADLESS-minimal-repo-verification — Skip missing project verifiers in headless runs

Status: ACTIVE
Owner/session: cursor/headless-minimal-repo-verify-4d32
Last updated: 2026-12-22

## Goal

A headless `ca -p` run on a git workspace with no recognized project verifier finishes with exit 0 after a successful edit, instead of exit 10. A workspace that has a recognized verifier still fails closed when that verifier fails. Headless review runs only when `--check` or `--check-converge` asks for it. Interactive `[agent] review_changes` stays default-on.

## Non-Goals

- Changing approval, sandbox, `src/permission.rs`, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Inventing a verifier for a repository the shared engine cannot check.
- Changing interactive TUI review defaults.
- Merging the pull request.

## Evidence and Current Behavior

- `src/main.rs` copies `config.agent.review_changes` into `HeadlessRunConfig`. `AgentConfig` defaults that flag to true.
- `src/headless.rs` sets `review_enabled` from `config.review_changes` and, after mutations, runs `native_automatic_verification` when `mechanistic.automatic_verification` is true (also default).
- Native verification ends in `crates/ca-automation/src/mechanistic/executor.rs` with `no typed verification recipe matches the changed-file ecosystem` when tracked files include none of `Cargo.toml`, `Package.swift`, `package.json`, `pyproject.toml`, `pytest.ini`, or `*_test.py`.
- A failed automatic verification sets `verification_failed`. Terminal completion then emits `codex-team verification remains unresolved` and exit 10.
- `src/automatic_review.rs` `run_barrier` treats a failed candidate verification as an unapproved review.
- `Inferred`: a git repo with only `calc.py` and `test_calc.py` has a native revision, so automatic verification runs, finds no recipe, and exits 10 even after the edit succeeded. `test_calc.py` does not match the engine's `*_test.py` rule.
- Generated default config serializes `review_changes = true`, so presence of that key is not a reliable user opt-in. Headless review therefore keys off `--check` / `--check-converge`.

## Scope

Allowed files:
- `src/headless.rs`
- `src/main.rs`
- `src/config.rs`
- `src/mechanistic_delegation.rs`
- `src/automatic_review.rs`
- `docs/USER_GUIDE.md`
- `docs/CONFIGURATION.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox modules, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- Approval grant paths

Runtime state affected:
- Headless process exit code, warning text, and whether the independent review child starts. No session schema change.

Interfaces and dependencies:
- Reads workspace files to detect a recognized verifier.
- Reads CLI `--check` / `--check-converge`.
- Does not change tool schemas or approval classification.

## Design and Invariants

- Detect a recognized project verifier from workspace files the engine can already use: `Cargo.toml`, `package.json`, `pyproject.toml`, `pytest.ini`, `Package.swift`, `go.mod`, or a `*_test.py` file. Skip `.git`, `target`, and `node_modules`.
- When headless automatic verification is on and no recognized verifier exists, skip verification, emit a warning, and leave `verification_failed` false.
- When a recognized verifier exists, keep the current authorize / verify / repair / exit-10 path, including parent denial of `verify_changes`.
- Candidate verification inside independent review uses the same skip so `--check` on a minimal repo can still finish.
- Headless `review_changes` is true only when `--check` or `--check-converge` is set. Interactive mode still uses `config.agent.review_changes`.
- Never skip or auto-grant an approval.

## Milestones

### M1 — Characterization tests
- Add headless tests for a minimal repo exit, a failing Cargo verifier, review skipped without `--check`, and `--check` still reviewing.
- Expected: new tests fail on current behavior where applicable.

### M2 — Skip and headless review gate
- Add verifier detection, skip missing-verifier automatic verification, and gate headless review on `--check`.
- Expected: new tests pass; existing `headless` and `automatic_review` tests pass.

### M3 — Docs and focused validation
- Update `docs/USER_GUIDE.md`, `CONTINUITY.md`, and `NEXT_STEPS.md`.
- Run `cargo fmt --all -- --check` and focused `headless`, `automatic_review`, and `config` tests.

## Acceptance Criteria

- Minimal git repo with `calc.py` / `test_calc.py` and no recognized manifest exits 0 after a successful headless edit, with a skip warning.
- Git repo with `Cargo.toml` and a failing `cargo test` still exits 10.
- Headless source edit with review off does not start an independent reviewer.
- Headless `--check` / `review_changes = true` on `HeadlessRunConfig` still runs review.
- Parent denial of `verify_changes` still exits 10 when a recognized verifier is present.
- Approvals are unchanged.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca headless -- --test-threads=1`
- `cargo test --locked --offline --bin ca automatic_review -- --test-threads=1`
- `cargo test --locked --offline --bin ca config -- --test-threads=1`

Completion:
- `python3 scripts/check-change.py` with the new selectors when the environment can run it.

Manual/visual:
- None. Headless exit codes and JSON warnings are the observable result.

Blocked checks:
- Record clippy or pyramid failures that already exist on untouched files.

## Progress

- [x] M1 characterization tests
- [x] M2 skip and headless review gate
- [x] M3 docs and focused validation

## Decisions

- Decision: Headless review keys off `--check` / `--check-converge`, not the interactive `review_changes` default.
  Evidence: generated config writes `review_changes = true`, so a present key is not a user opt-in.
  Consequence: `ca -p` without `--check` does not start independent review. Interactive sessions still review by default.

- Decision: Missing-verifier automatic verification skips even when `automatic_verification` is true.
  Evidence: that flag defaults to true and is serialized into generated config.
  Consequence: default headless runs on minimal repos exit 0. A present recognized verifier still fails closed.

## Surprises and Discoveries

- The engine recognizes `*_test.py` and not pytest's `test_*.py` names, so `test_calc.py` alone is not a verifier.

## Recovery and Rollback

Idempotence: tests use disposable temp git repos. Re-running them does not touch user config.
Recovery: revert the branch commits. No install is required for this cloud run.

## Completion Record

Changed files: `src/headless.rs`, `src/main.rs`, `src/config.rs`, `src/mechanistic_delegation.rs`, `src/automatic_review.rs`, `docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: `cargo fmt --all -- --check` passed. `cargo test --locked --offline --bin ca headless -- --test-threads=1` 85 passed. `automatic_review` 23 passed. `config` 195 passed. Pyramid failed on pre-existing `src/agent/subagent.rs` comments. Clippy `--no-deps -D warnings` failed on pre-existing findings in untouched files.
Artifacts (receipt paths, logs): focused cargo test output in this session
Remaining risks: `go.mod` is treated as recognized even though the native engine has no Go recipe, so a Go-only repo can still fail verification.
Harness updates: CONTINUITY.md, NEXT_STEPS.md, USER_GUIDE.md, CONFIGURATION.md
