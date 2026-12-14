# TUI-AX8 — Screen-reader mode

Status: COMPLETE
Owner/session: screen-reader mode
Last updated: 2026-12-14

## Goal

A person can turn on a screen-reader mode with `[ui] screen_reader` or `CA_SCREEN_READER`. Fenced and inline code lose syntax color. Approval and tool states read as the words pending, accepted, denied, and failed. A selection that the screen otherwise shows only by color is wrapped in `⟦ ⟧`. Spinners render as static words. The session still enters the alternate screen.

## Non-Goals

- Leaving the alternate screen so the terminal's own scrollback contains the transcript. That is the follow-up.
- Diff backgrounds, theme files, status-line context percent, transcript search, vim, per-child colors, tab progress, extra palettes, or animation fps. Other jobs own those.
- A settings-sheet row. The flag is the config file and the environment variable.
- Forcing the mono palette. `NO_COLOR` already does that.

## Evidence and Current Behavior

- `UiConfig` in `src/ui_settings.rs` is the persisted UI table. `NO_COLOR` is read in `palette()` and is not a config field.
- `src/markdown.rs` highlights fenced code with syntect `base16-ocean.dark`.
- Approval rows in `approval_row_lines` and `child_approval_card_lines` use `approval_accept` and `approval_deny` as foreground. Privilege and email cards color `[y]` and `[n]` the same way. The header uses `approval_pending`.
- `render_tool_call` shows pending, running, done, and error as `⋯`, a braille frame, `✓`, and `✗`. `⟳` marks an in-progress activity group, an exploration group, a partial tool call, and an empty thinking line.
- `highlight_selection` recolours the selected transcript line and does not change its text.
- `TerminalLifecycle::enter` in `src/tui/event.rs` always calls `EnterAlternateScreen`.
- Inferred: a denial the user issued is the tool output `Tool denied by user`. Other errors, including a command that prints `permission denied`, stay failures.

## Scope

Allowed files:
- `src/ui_settings.rs`
- `src/app.rs`
- `src/panes.rs`
- `src/main.rs`
- `src/tui/event.rs`
- `src/tui/render.rs`
- `src/tui/render_tests.rs`
- `src/tui/transcript_cache.rs`
- `src/markdown.rs`
- `docs/CONFIGURATION.md`
- `docs/USER_GUIDE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- approval permission decisions, session format, and tool execution
- diff painting, theme catalogs, status-line fields, and transcript search

Runtime state affected: none. The flag is read from config and the environment when a session starts. No config file is rewritten by this change.

Interfaces and dependencies:
- `[ui] screen_reader` (bool, default false). Omitted when false.
- `CA_SCREEN_READER`: unset uses the config flag. `0`, `false`, `no`, and `off` force off. Any other set value, including empty, forces on.
- `AppState.screen_reader` is that resolved value.
- `Tui::set_screen_reader` stores the same flag on the terminal lifecycle. `enter` still enters the alternate screen.

## Design and Invariants

Screen-reader mode is off unless the config flag or the environment variable turns it on. Rendering reads `AppState.screen_reader`. The transcript cache copies that field and includes it in the layout key and the markdown memo key, so a plain frame cannot reuse a colored one.

Syntax highlighting is a `MarkdownPalette` flag. Off uses the body text color for fenced lines and inline code. Chrome borders stay. Diff painting is unchanged.

Tool words replace the glyph only while the mode is on:
- pending stays pending
- running replaces the spinner and is static text
- done is accepted
- error is denied when the output contains `tool denied` or `denied by user`, and failed otherwise

Approval cards append `· pending` on the title, `· accepted` on an allow row, and `· denied` on a deny row. The selected approval row and a scrollback selection are wrapped in `⟦ ⟧`.

`TerminalLifecycle` records the flag and still enters the alternate screen. The follow-up is to skip `EnterAlternateScreen` when the flag is set.

## Milestones

### M1 — flag
- `UiConfig.screen_reader`, env resolver, `AppState.screen_reader`, startup copy, pane copy
- validation: `screen_reader_config_and_env_override`

### M2 — plain rendering
- markdown syntax flag, approval words and brackets, tool words, static spinners, transcript selection brackets, cache keys
- validation: the render and markdown tests named in Acceptance Criteria

### M3 — alternate screen stays
- lifecycle stores the flag and still enters the alternate screen
- validation: `screen_reader_mode_still_enters_the_alternate_screen`

## Acceptance Criteria

- A missing config field and `CA_SCREEN_READER` unset leave the mode off. `screen_reader = true` turns it on. `CA_SCREEN_READER=1` turns it on over a false flag. `CA_SCREEN_READER=off` turns it off over a true flag.
- With the mode on, a fenced Rust sample and an inline code span use the body text color. With the mode off, syntect still paints the fence.
- An approval card contains `· pending`, `· accepted`, and `· denied`, and the selected row contains `⟦`. The same card with the mode off does not contain `⟦`.
- A privilege approval card uses the same three words.
- A pending tool reads `pending`, a finished tool reads `accepted`, `Tool denied by user` reads `denied`, and any other error reads `failed`. A running tool and the idle thinking line do not use a braille frame or `⟳`.
- Scrollback selection wraps the selected line in `⟦ ⟧`.
- Entering the terminal with the flag set still records `alt-on`.

## Validation

Focused:
- `cargo test --locked --offline --bin ca screen_reader -- --test-threads=8`
- `python3 scripts/check-pyramid.py`
- `cargo fmt --all -- --check`

Completion:
- `cargo build --locked --offline --bin ca`
- Strict Clippy on this Linux host is already red in `src/role_run.rs`, `src/workspace_materialization.rs`, `src/worktree.rs`, and `crates/ca-automation`. Those files stay untouched. Do not treat that lint as a regression from this change.
- `./scripts/verify.sh` is not required for this slice.

Manual/visual: not run. The checks are deterministic renders.

Blocked checks: full workspace Clippy, full `verify.sh`, and replacing an installed `ca` if this host has no install target.

## Recovery and Rollback

Idempotence: the flag defaults off, so a second load of an old config stays off. Rendering with the flag off keeps the previous glyphs and colors.

Recovery: revert this branch. No migration, no session rewrite, and no installed-binary replacement is required to undo the source change.

## Progress

- [x] M1 flag
- [x] M2 plain rendering
- [x] M3 alternate screen stays

## Decisions

- Decision: the environment variable overrides the config flag in either direction.
  Evidence: `NO_COLOR` is presence-only, which cannot turn a saved flag back off.
  Consequence: `0`, `false`, `no`, and `off` are the off tokens. Every other set value is on.
- Decision: done tools read `accepted` and user denials read `denied`.
  Evidence: the requested words are pending, accepted, denied, and failed.
  Consequence: a command that fails after it was allowed still reads `failed`.
- Decision: this slice does not leave the alternate screen.
  Evidence: the task says that exit is out of scope.
  Consequence: `TerminalLifecycle` stores the flag and still sends `EnterAlternateScreen`. The follow-up skips that call when the flag is set.

## Surprises and Discoveries

- The transcript snapshot builds a fresh `AppState` from a field list. The flag has to be on that list or the cached transcript ignores it.
- Comment ceilings in `scripts/pyramid-baseline.txt` do not allow new comments in the touched source files. The follow-up is recorded here and in the user docs, not as a new code comment.

## Completion Record

Changed files: `src/ui_settings.rs`, `src/app.rs`, `src/panes.rs`, `src/main.rs`, `src/markdown.rs`, `src/tui/event.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/transcript_cache.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.

Commands and results:
- `python3 scripts/check-pyramid.py` passed.
- `python3 scripts/check-exec-plan.py docs/exec-plans/completed/TUI-AX8-screen-reader-mode.md` passed before the move.
- `cargo fmt --all -- --check` passed.
- `cargo test --locked --bin ca screen_reader -- --test-threads=8` passed: 5 passed, 0 failed. `cargo test --locked --offline` could not run because the `nono` git dependency was not in the local cargo cache. OpenSSL headers were installed so the build could find `openssl`.
- `cargo build --locked --bin ca` finished in 4m 19s, exit 0. The dev profile printed 5 warnings, all in untouched `src/worktree.rs`, plus 2 warnings in untouched `crates/ca-automation`. None are in this diff.

Artifacts: `/tmp/screen-reader-test.log` (test result ok, 5 passed).

Remaining risks: the session still enters the alternate screen. The follow-up is to skip `EnterAlternateScreen` when `TerminalLifecycle.screen_reader` is set. Linux strict Clippy is already red in untouched files (`src/role_run.rs`, `src/workspace_materialization.rs`, `src/worktree.rs`, `crates/ca-automation`). Those files were not edited. `./scripts/verify.sh` was not run.

Harness updates: this plan, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`.
