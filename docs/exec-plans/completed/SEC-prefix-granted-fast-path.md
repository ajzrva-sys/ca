# SEC-prefix-granted-fast-path — Remove the latent prefix-grant execute path

Status: COMPLETED
Owner/session: cursor/remove-prefix-granted-fast-path-5e0c
Last updated: 2027-01-01

## Goal

A stored command-prefix grant cannot execute a `run_command` before deny rules, yolo residuals, destructive-edit holds, provenance holds, checkpoint holds, or hidden-command holds. The live approval card does not grant a prefix from `A`.

## Non-Goals

- Editing `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Loosening any approval, adding a new always-allow key, or auto-granting a command.
- Changing live card keys `y`/`n`/`g`/`s`/`p`/`a`/`x`/`e`/`v`.
- Moving crate-root tests out of `src/main.rs` (open PR #101).
- Changing yolo handling of residual commands that already auto-run without a prefix grant.

## Evidence and Current Behavior

- On `daa47b3`, `reclassify_pending_approval` in `src/main.rs` computed `prefix_granted` from `ApprovalQueue::granted_prefix()` and, when true, returned `PendingExecution` before `BrokerDecision::DeniedByRule` and the later residual/hold checks.
- `granted_prefix()` is set only by `CardAnswer::Always` in `bind_answer` and `decide`.
- Production set `CardAnswer::Always` only from the TUI `KeyCode::Char('A')` arm in `run_tui`.
- `approval_shortcut` owns `y/n/g/a/s/x/e/p/v`, digits, Enter, arrows, and Esc. It does not own `A`. `approval_card_owns_key` therefore never delivers `A` to that arm.
- Search of `src/` found `granted_prefix`, `remember_always_grant`, and `CardAnswer::Always` only in `src/app.rs` and those two `src/main.rs` sites.
- Characterization on the unfixed tree: `deny_rule_still_denies_a_prefix_granted_command` failed because reclassify executed with `pre_resolved: None`; `residual_command_under_a_prefix_grant_still_asks` failed because a planted `sudo` prefix executed `sudo ls`; `live_card_a_does_not_grant_a_prefix` passed.

## Scope

Allowed files:
- `src/main.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/exec-plans/README.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- sandbox sources
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: none.

Interfaces and dependencies: `reclassify_pending_approval`, `ApprovalQueue::{granted_prefix,bind_answer,remember_always_grant}`, live-card key ownership in `src/tui/input.rs`.

## Design and Invariants

Nothing on the live card reaches `CardAnswer::Always`. Delete the `prefix_granted` early return and the dead `A` arm. Leave the `ApprovalQueue` Always helpers in place so a test can still plant a prefix and prove reclassify ignores it. Deny, residual, destructive, provenance, checkpoint, and hidden-command checks stay on their current paths. A prefix grant must not turn a Deny or hold into an Allow.

New tests live in `prefix_grant_approval_tests` after the later `src/main.rs` test modules, not in the giant `mod tests` that PR #101 moves.

## Milestones

### M1 — Characterization tests
- Add tests that plant a prefix grant, then reclassify a deny-ruled command and a residual.
- Add a test that `A` on a live card does not own the key, does not set `granted_prefix`, and does not add a session grant.
- Result: deny and residual tests failed on the fast path; the `A` test passed.

### M2 — Remove the dead path
- Delete the `prefix_granted` early return.
- Delete the unreachable `Char('A')` Always arm.
- Result: the three tests pass.

### M3 — Validation
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- focused tests, then `cargo test --locked --offline --bin ca`

## Acceptance Criteria

- A deny rule matching a prefix-granted command still denies.
- A residual command under a prefix grant still asks.
- `A` on a live card does not grant a prefix or a session grant.
- `src/permission.rs`, sandbox, and `evaluate_harness` are unchanged.

## Validation

Focused: `deny_rule_still_denies_a_prefix_granted_command`, `residual_command_under_a_prefix_grant_still_asks`, `live_card_a_does_not_grant_a_prefix`.
Completion: the M3 commands.
Manual/visual: none. Live card keys are unchanged.
Blocked checks: record host install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 characterization tests fail on deny/residual
- [x] M2 dead path removed
- [x] M3 verification
- [ ] PR opened, not merged

## Decisions

- Decision: delete the dead path instead of moving the prefix check later.
  Evidence: live card ownership excludes `A`; production Always is only that arm.
  Consequence: a planted `granted_prefix` no longer affects reclassify.
- Decision: keep `ApprovalQueue` Always helpers.
  Evidence: tests plant a prefix through `bind_answer(..., Always)` without going through the live card.
  Consequence: production no longer writes `always_prefix`; a later rewire of `A` still cannot skip deny unless someone also restores the early return.

## Surprises and Discoveries

- After the fast path was removed, yolo reclassify still executed `sudo ls` both with and without a planted prefix (`Some(true)`). Allowlist asked in both cases (`None`). The residual test therefore uses Allowlist, where the fast path had skipped the ask. Changing yolo residual handling is outside this cut.
- `cargo build --locked --offline --bin ca` first failed because the git dependency `nono` and crates.io packages were absent from the empty cache, then because `libssl-dev` was missing. `cargo fetch --locked` and `libssl-dev` restored the offline build.

## Recovery and Rollback

Idempotence: deleting an already-absent fast path is a no-op.
Recovery: restore `src/main.rs` from git. No session or config files change.

## Completion Record

Changed files: `src/main.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, `docs/exec-plans/README.md`, this plan.
Commands and results: characterization deny/residual tests failed before the production change; `live_card_a_does_not_grant_a_prefix` passed. After the change, `cargo build --locked --offline --bin ca` finished. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused tests passed (3). `cargo test --locked --offline --bin ca` finished 5003 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T230753Z-47000/report.json` passed pyramid, the focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` exited 1: this host has no `target/release/ca`, no installed `ca`, and no `codesign`.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20270101T230753Z-47000/report.json`.
Remaining risks: `CardAnswer::Always` can still be planted from tests or a future keybinding; reclassify no longer honors it. Yolo still auto-runs some residual commands that evaluate as `Prompt` rather than `ExplicitPrompt`.
Harness updates: CONTINUITY, NEXT_STEPS, TESTING, INDEX, exec-plan README.
