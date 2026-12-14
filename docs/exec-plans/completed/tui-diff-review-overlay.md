# TUI — Review diff overlay for `/diff`

Status: COMPLETE
Owner/session: review-diff overlay
Last updated: 2026-12-14

## Goal

`/diff` opens a review overlay that is unified below 110 columns and side by side at 110 or wider. `[` / `]` jump hunks, `n` / `p` move between files, `m` marks a file reviewed, and Esc closes the overlay. Config `ui.diff_view` is `auto`, `split`, or `unified`.

## Non-Goals

- Inline transcript and approval diffs (`render_diff_lines_expanded`) stay as they are.
- Diff word backgrounds, theme-following syntax colors, and the other TUI-review items stay out of this change.
- `/commit` keeps its list, subject, and confirm flow. Esc from a commit diff still returns to the file list.

## Evidence and Current Behavior

- Source: `CommandId::Diff` in `src/main.rs` opens `ChangeReviewState` for `ChangeReviewPurpose::Inspect`.
- `render_change_review` draws one unified paragraph. Enter opens a tracked file. Esc from that diff returned to the file list.
- OpenCode `/diff` uses `diffs.view` of `auto` | `split` | `unified`, `[` / `]` for hunks, `n` / `p` for files, and `m` to mark reviewed.
- Claude `/diff` uses a wide layout once the terminal is at least 110 columns.
- Narby `/review` marks a file reviewed. This overlay uses OpenCode's keys, as the task states them.
- Inferred: "side by side" is the split diff (removed column beside added column) inside the existing full-screen overlay, not a second conversation pane.

## Scope

Allowed files:
- `src/ui_settings.rs`, `src/app.rs`, `src/changes.rs`, `src/main.rs`
- `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/input.rs`, `src/tui/input_tests.rs`
- `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`
- `src/tui/snapshots/` for the review snapshots
- this plan, `CONTINUITY.md`, `NEXT_STEPS.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `render_diff_lines_expanded` and approval snapshot behavior
- Linux Clippy failures in untouched files

Runtime state affected: process-only review marks and the open overlay. No session format change. No config migration; missing `diff_view` is `auto` and is omitted when the config is serialized.

Interfaces and dependencies: `[ui] diff_view = "auto"|"split"|"unified"`.

## Design and Invariants

- `DiffView::split(columns)` is true for `split`, false for `unified`, and for `auto` when `columns >= 110`.
- The overlay records its width while drawing. Hunk jumps use that width, or `viewport_width` before the first draw.
- Side-by-side rows pair a run of removals with the following additions. Context is copied to both columns. A legend row is `- removed` | `+ added`.
- The current hunk header is prefixed with `▸`.
- `n` / `p` in the diff open the next or previous tracked file and skip untracked paths. In the file list they move the selection.
- `m` toggles a review mark on the path being shown. Marks live on the overlay state.
- Esc closes an inspect diff. `q` still returns to the file list. Commit diffs are unchanged.
- Inline diff rendering is not removed.

## Acceptance Criteria

- Narrow auto renders unified text. Width 110 auto renders two columns.
- `unified` stays one column at 120. `split` stays two columns at 64.
- `[` / `]` set the scroll to that hunk's row for the active layout.
- `n` / `p` skip untracked files. `m` toggles the mark. Esc closes the inspect diff.
- Snapshot tests cover both layouts.
- `/commit` diff snapshots and Esc behavior stay as they are.

## Validation

Recorded on this Linux host:

- `cargo fmt --all -- --check` passed.
- `cargo test --locked --bin ca` passed 12 focused tests: `review_diff_pairs_removed_and_added_lines`, `diff_view_defaults_to_auto_and_accepts_split_or_unified`, `working_tree_diff_snapshots`, `working_tree_change_list_snapshots`, `review_diff_side_by_side_snapshot`, `review_diff_layout_follows_width_and_config`, `escape_closes_working_tree_diff_review`, `commit_diff_escape_returns_to_the_file_list`, `review_diff_jumps_hunks_files_and_marks_reviewed`, `every_command_id_is_one_feature_map_row`, `commit_review_list_and_diff_snapshots`, `change_review_opens_only_tracked_file_diffs`.
- `cargo build --locked --bin ca` finished. The dev profile printed 5 pre-existing unused-function warnings in `src/worktree.rs`.
- `cargo clippy --locked --bin ca --no-deps -- -D warnings` failed on untouched files: `src/worktree.rs`, `src/role_run.rs`, and `src/workspace_materialization.rs`. Linting dependencies also fails in `crates/ca-automation`. None of those files are in this diff.
- `python3 scripts/check-pyramid.py` passed.
- `./scripts/verify.sh` was not run. The macOS install script was not run.

## Recovery and Rollback

Revert this branch. Default config without `diff_view` still parses. No installed binary is replaced on this Linux host; the install script is macOS `codesign` based.

## Progress

- Layout, keys, snapshots, and validation are recorded above.

## Surprises and Discoveries

- `viewport_width` is the pane width minus 2, so hunk jumps record the overlay width at draw time instead of reusing that field alone.

## Decisions

- Side-by-side means removed and added columns inside the existing overlay.
- 110 is the auto threshold, taken from Claude's wide-diff width.
- Inspect Esc closes the overlay. Commit Esc still returns to the list.

## Completion Record

The overlay is in the branch. Unified and side-by-side snapshots are under `src/tui/snapshots/`. Inline diffs and the commit review flow were left in place.
