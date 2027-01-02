# MAIN-SPLIT — Move `mod tests` out of `src/main.rs`

Status: ACTIVE
Owner/session: cloud agent MAIN-SPLIT tests cut
Last updated: 2027-01-01

## Goal

Move the crate-root `#[cfg(test)] mod tests { ... }` body out of `src/main.rs` into `src/main_tests.rs` with no logic change, the same test names, and the same `--bin ca` test count.

## Non-Goals

- Moving production functions, `TurnCx`/`ApprovalCx`, `execute_pending_tools*`, or `run_tui`.
- Moving the later crate-root test modules (`oracle_integration_tests`, `google_setup_tests`, `ocx_memory_debug_tests`, `agy295_inline_approval_tests`, `flt300_submission_tests`).
- Changing approvals, `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Raising the `src/main.rs` comment ceiling.

## Evidence and Current Behavior

- `src/main.rs` is 76,302 lines at `daa47b3`.
- `#[cfg(test)] mod tests {` starts at line 49451 and the module closes at line 75032. That body is 25,582 lines including the `mod tests` wrapper, about 26.8k if counted from the review's start marker through later test modules.
- 244 nonempty lines inside the module do not start with four spaces. They are raw-string contents, so a blind four-space unindent would change test fixtures.
- The module has no nested `mod` items. Test names stay `tests::<name>` after a `#[path]` move.
- Later crate-root `#[cfg(test)]` modules stay in `src/main.rs`.
- `python3 scripts/check-pyramid.py` currently passes. `scripts/pyramid-baseline.txt` records `comment src/main.rs 184`. The tests body holds 22 of those comments; the remaining `src/main.rs` holds 162.
- `--update` cannot raise a new file from an absent ceiling of 0, so the new file ceiling is written by hand at its actual count.
- `NEXT_STEPS.md` MAIN-SPLIT is Stopped because moving single production functions did not compile.

## Scope

Allowed files:
- `src/main.rs`
- `src/main_tests.rs` (create)
- `scripts/pyramid-baseline.txt`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `evaluate_harness`
- `oracles/`, `reference/`, `ca-hrs-252/`
- approval grant/skip behavior

Runtime state affected: none.

Interfaces and dependencies: crate-root child module `tests` with `use super::*` and private `src/main.rs` items.

## Design and Invariants

Keep `tests` as a child of the crate root:

```rust
#[cfg(test)]
#[path = "main_tests.rs"]
mod tests;
```

`src/main_tests.rs` is the previous module body. rustfmt unindents code and leaves raw-string contents unchanged. Test names, ignore attributes, and helper functions stay the same.

Comment ceilings: lower `src/main.rs` to the remaining count; add `src/main_tests.rs` at its actual count. Do not raise `src/main.rs`.

## Milestones

### M1 — Baseline
- Record `cargo test --locked --offline --bin ca -- --list | wc -l`
- Record incremental `cargo build --locked --offline --bin ca` time after a one-line non-test `src/main.rs` edit
- expected: counts and timings captured before the move

### M2 — Pure move
- Extract the module body to `src/main_tests.rs`
- Replace the inline module with `#[cfg(test)] #[path = "main_tests.rs"] mod tests;`
- rustfmt the new file
- expected: crate compiles; test names unchanged

### M3 — Ceilings and harness
- Update pyramid baseline and the harness pages named in Scope
- expected: `python3 scripts/check-pyramid.py` exits 0

### M4 — Verification
- Same `--list` count as M1
- `cargo test --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo build --locked --offline --bin ca`
- incremental bin rebuild timing after the same kind of one-line non-test edit

## Acceptance Criteria

- `--list` line count is identical before and after.
- Full `--bin ca` tests keep the same pass/fail/ignore totals as the pre-move run on this host.
- No production logic change in `src/main.rs` besides the module declaration.
- Pyramid passes with a lower `src/main.rs` comment ceiling and a new-file ceiling equal to the new file's comment count.
- Approvals, permission, sandbox, and `evaluate_harness` are untouched.

## Validation

Focused: compile `--bin ca` tests and compare `--list` counts.
Completion: the M4 commands.
Manual/visual: none. CLI/TUI behavior is unchanged.
Blocked checks: record host install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 baseline counts and incremental timing
- [x] M2 pure move
- [x] M3 pyramid and harness
- [x] M4 verification
- [x] PR opened, not merged: https://github.com/ajzrva-sys/ca/pull/101

M1: `--list | wc -l` was 5046 (5044 tests). Incremental `cargo build --locked --offline --bin ca` after a one-line `fn main` probe took 90.435s. Cold `cargo build --locked --offline --bin ca` took 308.207s.
M2: `src/main.rs` is 50,723 lines. `src/main_tests.rs` is 25,508 lines. After-split `--list` is identical: 5046 lines, 5044 tests, 477 `tests::` names.
M4: full `--bin ca` tests 5000 passed, 0 failed, 44 ignored. fmt, pyramid, clippy `--no-deps -D warnings`, and `cargo build --bin ca` passed. After-split incremental bin rebuild was 91.259s.

## Decisions

- Decision: one file `src/main_tests.rs`, not `src/main_tests/`.
  Evidence: the module has no nested `mod` sections; a directory would change `include_str!` relative paths if any appeared later and is unnecessary for this cut.
  Consequence: later themed splits can still happen under `src/main_tests/`.
- Decision: rustfmt after extraction rather than a blind unindent.
  Evidence: 244 raw-string lines are not module-indented.
  Consequence: the new file is formatted; fixture strings stay exact.

## Surprises and Discoveries

- The crate-root tests continue after `mod tests` in five smaller modules. This cut leaves those modules in `src/main.rs`.
- Direct `rustfmt src/main_tests.rs` used edition 2015 and failed on `async fn`. `cargo fmt --all` formatted the file with edition 2021.
- A timing-probe `git checkout -- src/main.rs` restored the pre-split file because the move was still uncommitted. The path declaration was reapplied from the same markers; `src/main_tests.rs` was left unchanged.
- Non-test incremental `cargo build --bin ca` stayed about 90s. That binary already omitted `#[cfg(test)]`, so moving the tests does not change that rebuild.

## Recovery and Rollback

Idempotence: re-running the extract on an already-moved tree must detect `src/main_tests.rs` and stop.
Recovery: restore `src/main.rs` from git and delete `src/main_tests.rs`. No session or config files change.

## Completion Record

Changed files: `src/main.rs`, `src/main_tests.rs`, `scripts/pyramid-baseline.txt`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md` if selectors need a path note, `docs/.INDEX.md`, `docs/exec-plans/README.md`, this plan.
Commands and results: `--list` 5046/5044 before and after; full `--bin ca` 5000 passed, 0 failed, 44 ignored, including a second run after restoring the uncommitted `src/main.rs` splice; fmt, pyramid, clippy, and build passed. Incremental bin rebuild 90.435s before, 91.259s after.
Artifacts (receipt paths, logs): `/tmp/ca-baseline-list.txt`, `/tmp/ca-after-list.txt`, `/tmp/ca-full-tests.log`, `/tmp/ca-full-tests-restore.log`.
Remaining risks: in-flight PRs that add tests to `src/main.rs` will need a rebase. Later crate-root test modules remain in `src/main.rs`. The next production cut is [MAIN-SPLIT-turn-cx](MAIN-SPLIT-turn-cx.md).
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, INDEX, exec-plan README.
