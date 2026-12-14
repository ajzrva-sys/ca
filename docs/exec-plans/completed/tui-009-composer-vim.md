# TUI-009 — Composer vim visual modes and emacs motion chords

Status: COMPLETE
Owner/session: composer vim item 9
Last updated: 2026-12-14

## Goal

The composer vim mode can edit in visual and visual-line as well as normal and insert. Operators, motions, text objects, counts, paste, undo, redo, and dot-repeat work on the draft. A few emacs motion chords live on the existing keymap. Ctrl+C, Enter, Esc, and approval keys stay fixed. There is no second editor mode.

## Non-Goals

A full emacs mode. Rebinding safety keys. Diff, theme, transcript search, or other TUI-review items.

## Evidence and Current Behavior

`VimMode` in `src/app.rs` was only `Normal` and `Insert`. `handle_vim_normal` in `src/tui/input.rs` implemented a short command list, and `d` / `y` acted on the whole draft. Ctrl+A/E/W/U were hardcoded and rejected by the keymap. Ctrl+K and Ctrl+L both opened the model picker.

## Scope

Allowed files:
- `src/app.rs`
- `src/keymap.rs`
- `src/tui/input.rs`
- `src/tui/input_tests.rs`
- `src/tui/mod.rs`
- `src/tui/vim.rs`
- keymap snapshots under `src/tui/snapshots/`
- `scripts/pyramid-baseline.txt` (comment ceiling only)

Forbidden files/areas:
- oracles, other TUI-review items, approval policy

Runtime state affected: none. Composer editing stays in process memory.

## Design and Invariants

`src/tui/vim.rs` owns the modal state machine. `handle_vim` in `src/tui/input.rs` applies the resulting splice through the existing composer edit path, so undo history, atomic chips, and the kill ring stay intact. Plain `j` / `k` still use the wrapped composer rows and history. Operator line motions use hard newlines and do not enter history.

Ctrl+A/E/W/U/K are keymap actions. Ctrl+L remains the model picker. Ctrl+R repeats a composer undo only while vim is in normal or visual; otherwise it still opens previous sessions. Ctrl+C, Enter, Esc, and approval letters are still not keymap bindings.

## Milestones

### M1 — Engine and wiring
- Visual, visual-line, operators, motions, text objects, counts, paste, undo, redo, and dot-repeat.
- Emacs chords on the keymap.
- Validation: the focused `cargo test --bin ca` selectors below.

## Acceptance Criteria

- `v` / `V` select and `d` / `c` / `y` act on that selection.
- `w` `b` `e` `0` `^` `$` `gg` `G` `f` `F` `t` `T` `;` `,` move or operate, with a count.
- `iw` `aw` `i"` `i(` and the other quote and bracket objects work with `d` / `c` / `y`.
- `p` / `P`, `u`, and Ctrl+R redo a composer edit in vim. `.` repeats the last change.
- Ctrl+A/E/W/U/K are rebindable. Ctrl+C, Enter, and Esc are not.
- Existing `h` `l` `w` `b` `x` unicode tests still pass.

## Validation

Focused, 2026-12-14, `cargo test --offline --bin ca`:
- `vim` (14 tests) passed
- `keymap::tests` passed
- `emacs_motion_chords_move_and_kill_without_opening_a_second_mode` passed
- `ctrl_l_opens_picker_and_ctrl_k_kills_to_the_line_end` passed
- `typed_keymap_dispatches_custom_one_and_default_two_stroke_without_shadowing_sessions` passed
- `keymap_manager_and_capture_snapshots` and `keymap_bare_and_error_snapshots` passed
- `dynamic_keymap_help_labels_follow_the_effective_bindings` passed
- `ctrl_w_deletes_unicode_word_and_unicode_whitespace`, `home_end_are_hard_line_local_while_ctrl_variants_span_the_draft`, `mixed_unicode_edit_sequence_never_leaves_invalid_cursor`, and `composer_undo` passed

`cargo fmt --all` was clean. `python3 scripts/check-pyramid.py` passed after lowering the `src/tui/input.rs` comment ceiling from 43 to 38. `cargo build --offline --bin ca` finished the dev profile.

`cargo clippy --offline --no-deps -p ca --bin ca --tests -- -D warnings` failed on untouched files: `src/worktree.rs` (unused helpers) and `src/role_run.rs` (`u32` casts). `cargo clippy` without `--no-deps` also fails in `crates/ca-automation` on unused items and same-type casts. Those files were not edited.

`./scripts/verify.sh` was not run.

## Progress

- [x] Visual and visual-line modes
- [x] Motions, operators, text objects, counts, paste, undo, redo, dot-repeat
- [x] Emacs motion chords on the keymap
- [x] Safety keys stay fixed

## Decisions

- Decision: Ctrl+K deletes through the end of the line. Ctrl+L opens the model picker.
  Evidence: the task named Ctrl+K as an emacs chord, and Ctrl+L was already a picker binding.
  Consequence: keymap snapshots show `Ctrl+L` for Switch model.
- Decision: Ctrl+U deletes back to the hard line start instead of clearing attachments unconditionally.
  Evidence: that is the emacs/readline chord. A one-line draft at the end still clears.
  Consequence: `mixed_unicode_edit_sequence_never_leaves_invalid_cursor` still passes.

## Surprises and Discoveries

Strict Clippy on this Linux host fails in `src/worktree.rs`, `src/role_run.rs`, and `crates/ca-automation` before it can accept the ca bin. Those failures are outside this diff.

## Recovery and Rollback

Idempotence: the focused tests can be rerun. The comment ceiling only moved down.
Recovery: revert this commit. No runtime config or installed binary was changed.

## Completion Record

The composer vim engine is `src/tui/vim.rs`. The keymap actions are `composer_draft_start`, `composer_draft_end`, `composer_kill_word`, `composer_kill_to_start`, and `composer_kill_to_end`.
