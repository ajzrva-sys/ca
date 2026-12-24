# RUN-multi-model-human-draft-selection — Parallel multi-model drafting with human selection

Status: COMPLETE
Owner/session: cloud agent
Last updated: 2026-12-23

## Goal

The user can explicitly start `/multi-run`, have several configured models draft the same change in isolated worktrees, inspect candidate diffs and summaries, pick one candidate, and send only that draft into the parent workspace review loop. Unpicked drafts are discarded after that confirmation. Nothing is auto-picked or auto-applied.

## Non-Goals

- Replacing the default single-model session.
- A second executor, fusion apply, or automatic judge apply.
- Headless/scripted multi-run.
- Desktop control or system-wide features.
- Changing `/worktree cleanup` from clean-only for ordinary worktrees.

## Evidence and Current Behavior

- `/multi-run` (`src/multi_run.rs`, `src/main.rs` `perform_multi_run_*`) already freezes one request, assigns exact `provider/model` routes, creates one profile-owned worktree per candidate, and runs isolated child agents. Default count is 2, maximum 5. `/best-of` is an alias.
- After candidates finish, `Shift+J` runs a read-only model judge and `Shift+F` stores a fusion plan. Files are never merged. Worktrees stay user-owned. RUN-073 recorded that contract.
- The parent session model stays the default until the user starts `/multi-run`. Ordinary chat does not start candidates.
- `/diff` opens `changes::ChangeReviewState` for the current workspace. `/undo` restores recorded file mutation batches.
- `WorktreeStore::cleanup` refuses dirty worktrees. Candidate drafts are dirty, so unpicked cleanup needs a confirmed discard path.

## Scope

Allowed files:
- `src/multi_run.rs`
- `src/worktree.rs`
- `src/app.rs`
- `src/tui/commands.rs`, `src/tui/input.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, snapshots
- `src/main.rs` (orchestration only)
- `src/tui/FEATURE_MAP.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- Session schema, default model routing, approval weakening
- Runtime config/session mutation

Runtime state affected:
- Process-only multi-run picker, human winner, bounded diff previews
- Parent workspace files after an explicit pick confirmation
- Unpicked candidate worktree directories after that same confirmation
- Candidate branches remain registered as Git branches

Interfaces and dependencies:
- Existing `AgentManager` spawn path and worktree store
- Existing `/diff` overlay after apply
- Existing undo stack for the applied batch

## Design and Invariants

- `/multi-run` remains opt-in and idle-only. The session model is unchanged.
- Candidates keep distinct worktrees and exact routes. Isolation is the worktree, not a second runtime.
- The human picks the winner. The optional judge never applies files.
- Apply copies only the winner's changed paths into the parent when those parent paths still match the recorded base. A diverged parent path fails closed.
- Apply records undo receipts and opens the existing `/diff` review overlay.
- Unpicked candidate worktrees are force-discarded only after the pick confirmation. `/worktree cleanup` stays clean-only.
- Cancel still preserves worktrees.

## Milestones

### M1 — Characterization and selection state
- Failing tests for human pick, no auto-apply, isolation, apply, and unpicked discard
- `human_winner`, pickable completed candidates, bounded diff preview

### M2 — Apply and discard
- Copy winner files into the parent with undo receipts
- Confirmed dirty discard for unpicked candidate worktrees
- Open `/diff` after a successful apply

### M3 — TUI and harness
- Picker shows summary and diff excerpt
- Cancel-first pick confirmation
- Docs and snapshots

## Acceptance Criteria

- Two candidate worktrees share a base and do not see each other's edits or the parent tree.
- A judge result does not change parent files.
- Human pick plus confirmation applies only the winner and discards unpicked worktrees.
- Apply refuses a parent path that no longer matches the base.
- `/undo` can restore the applied batch.
- Default chat still uses the session model.

## Validation

Focused:
- `python3 scripts/check-change.py --selector multi_run_ --selector human_draft_ --selector discard_dirty`

Completion:
- `cargo fmt --all -- --check`
- focused tests listed above
- Clippy as recorded; pre-existing findings stay labeled

Manual/visual:
- TUI snapshots for ready/pick confirmation

Blocked checks:
- Live multi-provider drafting if credentials are absent
- `bash tools/bug257_install.sh` if this host has no `codesign` or installed `ca`

## Progress

- [x] M1 tests and selection state
- [x] M2 apply and discard
- [x] M3 TUI, docs, validation

## Decisions

- Decision: Extend `/multi-run` instead of adding a second command.
  Evidence: it already isolates routes and worktrees.
  Consequence: invocation stays `/multi-run [2-5] [request]`.
- Decision: Human pick is required even after an optional judge.
  Evidence: the user required that the agent never approve its own critical change.
  Consequence: judge remains advisory.

## Surprises and Discoveries

- `/multi-run` already implements parallel multi-model drafting, but it stops at a model judge and a read-only fusion plan.

## Recovery and Rollback

Idempotence: pick confirmation is required each time. Re-running apply after success is refused.
Recovery: `/undo` restores applied parent files. Discarded unpicked worktrees are gone; their branches remain. Revert the branch to undo the code change.

## Completion Record

Changed files: `src/multi_run.rs`, `src/worktree.rs`, `src/main.rs`, `src/app.rs`, `src/tui/{commands,input,render,render_tests}.rs`, multi-run snapshots, `src/tui/FEATURE_MAP.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: focused `human_draft_`, `multi_run_`, `discard_dirty_`, and `worktree::tests` passed (23 + 10). `cargo fmt --all -- --check` passed. `cargo build --locked --offline --release --bin ca` finished and `ca --version` printed `ca 0.1.225`. `python3 scripts/check-change.py` failed at the pre-existing pyramid comment ceilings. Clippy failed on pre-existing findings outside this diff.
Artifacts: `scratch/check-change/runs/20261223T133430Z-17336/report.json`
Remaining risks: live multi-provider drafting was not run. Apply copies UTF-8 files only and refuses a parent path that diverged from the candidate base. Unpicked branches remain after worktree discard.
Harness updates: CONTINUITY, NEXT_STEPS, USER_GUIDE, FEATURE_MAP, ARCHITECTURE
