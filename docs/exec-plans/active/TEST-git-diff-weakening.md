# TEST-git-diff-weakening — Pre-completion git-diff test-weakening check

Status: ACTIVE
Owner/session: cursor/git-diff-test-weakening-2d77
Last updated: 2026-12-23

## Goal

Before ca treats a coding turn as complete, the host inspects uncommitted git diffs and commits made during the turn, flags deleted tests, deleted or relaxed assertions, and newly added skips with file and line or hunk details, and holds Done until those findings are gone. The agent cannot approve the findings itself.

## Non-Goals

- A second executor, self-improvement runtime, or desktop-wide hook.
- Copying Redhand source. The public README is idea evidence only.
- Changing session schema, permission floors, or sandbox policy.
- Merging the pull request.

## Evidence and Current Behavior

- Source: `src/test_integrity.rs` compares `ReviewTracker` receipts and emits an advisory `Test integrity: N findings` note. `src/main.rs` `note_test_integrity` and headless completion warnings do not hold Done.
- Source: interactive completion uses `automatic_review::run_barrier` and `apply_interactive_final_review`. Headless completion emits success after optional review.
- Source: receipt checks miss a clean working tree after the agent commits a weakened test, and they omit line or hunk locations.
- Inferred: a git baseline captured at turn start plus `git diff <start-head>` against the working tree covers uncommitted edits and commits made during the turn.

## Scope

Allowed files:
- `src/test_integrity.rs`
- `src/automatic_review.rs`
- `src/main.rs`
- `src/headless.rs`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: process-local turn baseline and completion hold. No session schema change.

## Design and Invariants

- At turn start, capture git HEAD and dirty or untracked test-file contents.
- At completion, compare that baseline with the current working tree, including files changed by commits during the turn.
- Scope stays on test paths and test regions in Rust, Python, JS/TS, and Go.
- Findings carry path, line, and hunk or changed-line detail.
- Interactive completion holds and does not Finalize while findings remain. Independent review approval cannot clear them.
- Headless completion fails closed with the finding text. The model cannot mark Done.
- Non-git workspaces keep the receipt check. Receipt findings also hold completion so Done is not silent.
- Git runs through `ca_automation::git_metadata` with bounded output. Render paths use the cached report.

## Milestones

### M1 — Git baseline, diff scan, and fixtures
- edits: `src/test_integrity.rs`
- expected: uncommitted and committed deleted assertions and added skips flag with path and line; clean diffs stay empty
- validation: `cargo test --locked --offline --bin ca test_integrity_git`

### M2 — Completion hold
- edits: tracker baseline, interactive hold, headless fail-closed
- expected: reviewer approval cannot Finalize while findings remain
- validation: focused `test_integrity` and completion tests

### M3 — Gates
- `python3 scripts/check-change.py --selector test_integrity_git --selector test_integrity`

## Acceptance Criteria

- Uncommitted deleted assertions flag with file and line.
- Uncommitted added skips flag with file and line.
- The same two classes flag after a commit during the turn with a clean working tree.
- Clean diffs, added tests, and non-test edits do not flag.
- Interactive and headless completion do not succeed while findings remain.
- Existing `test_integrity` language fixtures still pass.

## Validation

Focused: `python3 scripts/check-change.py --selector test_integrity_git --selector test_integrity --selector test_integrity_note`
Completion: focused receipt, `cargo fmt --all -- --check`
Manual/visual: not required
Blocked checks: full `./scripts/verify.sh` is not required for this bounded change

## Progress

- [x] M1 git checker
- [x] M2 completion hold
- [x] M3 validation

## Decisions

- Decision: capture a turn-start git baseline instead of scanning only current uncommitted dirt.
  Evidence: the task requires commits made during the turn, including a clean tree after commit.
  Consequence: `ReviewTracker` stores the baseline and refreshes the git report at completion.
- Decision: host findings hold Done even if independent review approved.
  Evidence: the agent must not self-approve critical test weakening.
  Consequence: previous advisory-only completion tests change.

## Surprises and Discoveries

- An advisory receipt check already exists and stays as the non-git fallback.

## Recovery and Rollback

Idempotence: the checker is a read of git and receipts. Recomputing the report is safe.
Recovery: revert the feature branch. No session or config migration.

## Completion Record

Changed files: `src/test_integrity.rs`, `src/automatic_review.rs`, `src/main.rs`, `src/headless.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results: `cargo test --locked --offline --bin ca test_integrity` passed (19). `automatic_review` (23) and `hrs293` (17) passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261223T133914Z-17107/report.json` failed at the pre-existing pyramid ceilings for `src/agent/subagent.rs` and `src/main.rs`. Clippy `-D warnings` still fails on pre-existing findings outside this change. `cargo build --release --locked --offline --bin ca --all-features` finished; `target/release/ca --version` printed `ca 0.1.225`.
Artifacts: focused test log; check-change receipt named here.
Remaining risks: static heuristics can miss rewritten assertions that keep the same tokens. Non-git workspaces use receipts only.
Harness updates: continuity, next steps, architecture, and the knowledge index.
