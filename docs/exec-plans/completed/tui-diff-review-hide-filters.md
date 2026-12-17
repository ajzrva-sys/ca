# TUI — Hide noisy files in the /diff review

Status: COMPLETE
Owner/session: diff review hide filters
Last updated: 2026-12-17

## Goal

The `/diff` and `/commit` review overlay can hide lockfiles, test files, whitespace-only diffs, and comment-only diffs. The footer shows `hidden: N`. Selection and reviewed marks stay valid. Staging, line counts, and commit still include hidden files.

## Non-Goals

- Filters are not saved in config or the session.
- Untracked file bodies are not opened to classify whitespace or comments.
- Approval, sandbox, and permission checks are unchanged.
- Inline transcript diffs are unchanged.

## Evidence and Current Behavior

- `ChangeReviewState` in `src/changes.rs` owns the review file list, selection, and reviewed paths.
- Review keys in `src/tui/input.rs` already use `b c g j k m n p q r s u [ ]`. `h`, `f`, `t`, and `l` were unused in the list and diff views.
- Subject entry still types those letters. Confirm does not use them.
- Whitespace-only and comment-only cannot be known from numstat. They need hunk text.
- Inferred: a display filter must not rebuild the commit snapshot from the visible rows.

## Scope

Allowed files:
- `src/changes.rs`, `src/main.rs`
- `src/tui/input.rs`, `src/tui/input_tests.rs`
- `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/snapshots/`
- `src/tui/FEATURE_MAP.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `src/permission.rs`
- sandbox code
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: process-only review filters. No session format change.

## Design and Invariants

- `l` toggles lockfiles. The name list includes `Cargo.lock`, `package-lock.json`, `yarn.lock`, `pnpm-lock.yaml`, `bun.lock`, `Gemfile.lock`, `poetry.lock`, `uv.lock`, `go.sum`, and the other names in `LOCKFILE_NAMES`.
- `t` toggles tests. A path matches a `tests/` directory, a `*_test.*` file name, or a `*.spec.*` file name.
- `f` toggles whitespace-only hunks. Added and removed text match after whitespace is removed.
- `h` toggles comment-only hunks. Comment syntax follows the path extension. A code change is not comment-only. A whitespace-only change is not also comment-only.
- `load_for_review` classifies tracked files from one staged diff and one unstaged diff. A failed or oversized diff leaves those flags unset. Untracked files are classified by path only.
- `j`/`k` and `n`/`p` move through visible files. Hiding the selected file moves to the next visible file, then the previous one. Reviewed paths stay.
- The commit key still looks at every staged file. Stage and unstage act on the visible selection. Addition and deletion counts on each file stay as loaded.

## Acceptance Criteria

- Each filter hides only its class, including when the filters are combined.
- Hiding a different file keeps the selected path. Hiding the selected file leaves a visible selection and keeps reviewed marks.
- `c` still opens the subject when the only staged file is hidden. `l` typed in the subject does not toggle the filter.
- The list shows `hidden: N` and omits hidden paths.
- Existing review motion keys still work.

## Validation

Focused:
- `review_hide_classifies_lockfiles_tests_whitespace_and_comments`
- `review_hide_load_marks_whitespace_and_comment_diffs`
- `review_hide_filters_skip_matching_files_and_keep_selection`
- `review_hide_diff_keys_skip_hidden_files_without_stealing_motion`
- `review_hide_filters_leave_commit_staging_and_counts`
- `review_hide_list_omits_filtered_files`
- Review list, diff, and commit snapshots updated.

Completion:
- `cargo fmt --all`
- `python3 scripts/check-change.py` with the review selectors. Record the receipt in the completion note after it runs.

Manual/visual:
- Not run. Snapshot text is the display check.

Blocked checks:
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run on this host.

## Progress

- [x] Classification and filter state
- [x] Keys, selection, and footer
- [x] Tests and snapshots

## Decisions

- Decision: `l` lockfiles, `t` tests, `f` whitespace, `h` comments.
  Evidence: those four keys are free in the list and diff matches. `b` is page up. `c` is commit.
  Consequence: the subject editor still inserts the same letters.

- Decision: comment stripping is extension-based.
  Evidence: `#` is a comment in Python and an attribute in Rust.
  Consequence: unknown extensions only treat a comment marker at the start of a line, plus block comments.

## Surprises and Discoveries

- `let` chains are rejected because the crate is not edition 2024.
- OpenSSL headers were not installed on this host. `libssl-dev` was installed so the existing crate graph could build. That is an environment package, not a repository change.

## Recovery and Rollback

The change is local to the review overlay. Revert the branch to restore the previous list and keys. No session or config migration was added.

## Completion Record

Changed files: `src/changes.rs`, `src/main.rs`, `src/tui/input.rs`, `src/tui/input_tests.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, review snapshots, `src/tui/FEATURE_MAP.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.

Commands and results: focused `review_hide` tests passed (6). Snapshot updates passed with the existing review list, diff, and commit snapshots. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261217T144907Z-16558/report.json` passed pyramid, 12 focused tests, and format. Lint failed on pre-existing `crates/ca-automation` casts and on pre-existing `src/worktree.rs`, `src/role_run.rs`, `src/workspace_materialization.rs`, and `render_tool_call`. Those functions were not edited.

Artifacts: review snapshots under `src/tui/snapshots/`.

Remaining risks: a diff larger than the git output cap is not classified, so whitespace and comment filters do not hide those files. Comment detection is a heuristic.

Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `src/tui/FEATURE_MAP.md`.
