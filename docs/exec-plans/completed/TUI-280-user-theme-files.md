# TUI-280 — User theme files

Status: COMPLETE
Owner/session: user theme files
Last updated: 2026-12-14

## Goal

A JSON theme file in the ca config directory's `themes/` folder, and optionally in a project's `.ca/themes/`, names a built-in `base` and overrides existing `ThemePalette` fields. Unknown keys and bad colors are rejected with a clear error, and ca uses the base. The file appears in `/theme`, previews immediately, and reloads when it changes.

## Non-Goals

- An in-TUI hex editor.
- New palette tokens, syntax themes, ANSI/256 fallback, or extra built-in themes.
- Diff backgrounds, status-line context percent, screen-reader mode, or any other item from the TUI review.

## Evidence and Current Behavior

- `UiTheme` in `src/ui_settings.rs` is a closed seven-value enum persisted as `ui.theme`.
- `ThemePalette` in `src/tui/render.rs` is built only from that enum, plus the light auto palette and the `NO_COLOR` mono palette.
- `/theme` in `src/tui/render.rs` lists `UiTheme::ALL`, previews the highlighted row, and Enter saves the built-in.
- The ca config directory is `RuntimePaths.config_root` (`~/.config/ca`). Named profiles store their toml under `profiles/`.
- Inferred: a file schema that accepts only `base` plus existing palette field names keeps the closed token set the earlier theme plan required.

## Scope

Allowed files: `src/ui_settings.rs`, `src/tui/render.rs`, `src/tui/commands.rs`, `src/tui/input.rs`, `src/tui/render_tests.rs`, `src/tui/FEATURE_MAP.md`, `src/app.rs`, `src/main.rs`, `src/config.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, this plan, `CONTINUITY.md`, `NEXT_STEPS.md`.

Forbidden files/areas: oracle and reference trees, other TUI-review items, approval, session format, and the installed binary.

Runtime state affected: none in this change. Theme files are read when a user creates them. Saving a selection writes `ui.theme` and `ui.user_theme` in the active profile.

Interfaces and dependencies: JSON theme files, `ui.user_theme`, `/theme`.

## Design and Invariants

A theme file is one JSON object. `base` is `default`, `ocean`, `amber`, `mimocode`, `mono`, `rose-pine`, or `terminal`. Every other key is a `ThemeColorSlot` matching a `ThemePalette` field. Colors are `#RGB`, `#RRGGBB`, `rgb(r, g, b)`, `reset`, or a named ANSI color. A bad file keeps its base when that base parsed, drops every override, and shows the error in `/theme`.

Files live in `{config root}/themes/*.json` and `{cwd}/.ca/themes/*.json`. The file stem is the id. A project file with the same id replaces the config file. At most 32 files load from each directory, and a file over 64 KiB is rejected. `NO_COLOR` still forces the mono palette. There is no editor that writes a color from the TUI.

`/theme` lists built-ins first, then user files. Highlighting a valid file paints the base plus overrides. Enter saves `ui.theme` to the base and `ui.user_theme` to the id. The open session re-reads the files about once a second, and again when `/theme` opens.

## Milestones

### M1 — schema

- Parse and load tests reject unknown keys and bad colors and keep `base`.
- Validation: `user_theme_accepts_base_and_known_palette_fields`, `user_theme_rejects_unknown_keys_and_bad_colors_but_keeps_base`, `user_theme_files_load_from_config_and_project_and_reload`, `missing_user_theme_falls_back_without_a_catalog_entry`.

### M2 — `/theme`

- The picker lists a file, previews its surface, and falls back to the base after rejection.
- Enter saves a valid file and refuses a rejected one.
- Validation: `user_theme_preview_uses_overrides_and_rejection_uses_the_base`, `user_theme_enter_saves_the_file_and_a_rejected_file_does_not`, `user_theme_selection_persists_and_a_builtin_clears_it`.

## Acceptance Criteria

- A valid file changes a palette field and a rejected file leaves that field at the base color.
- Unknown keys and bad colors name the problem. The base still paints.
- `/theme` shows the file with a preview, and a changed file is picked up without restarting.
- Existing built-in theme snapshots stay the same when no theme file is loaded.
- `NO_COLOR` still selects mono.

## Validation

Focused: `env -u NO_COLOR cargo test --locked --bin ca -- user_theme theme_preview_and_bare theme_no_match theme_filter_isolated theme_bare_mode dashboard_uses_selected_theme user_theme_selection ui_save_results_update every_command_id_is_one theme_and_statusline defaults_preserve_existing` — 17 passed, 0 failed.

Completion: `cargo build --locked --bin ca` finished the dev profile. `python3 scripts/check-pyramid.py` exited 0. `cargo fmt` was run on the touched Rust files.

Manual/visual: not run. This host has no interactive terminal session for `/theme`.

Blocked checks: `./scripts/verify.sh` was not run. `tools/bug257_install.sh` is a macOS codesign installer and was not run on this Linux host. `cargo clippy --locked --bin ca -- -D warnings` failed in `crates/ca-automation` before the bin. `cargo clippy --locked --bin ca --no-deps -- -D warnings` then failed only in untouched files: five unused functions in `src/worktree.rs`, three `u32` conversions in `src/role_run.rs`, and one in `src/workspace_materialization.rs`. Those files were not edited.

## Progress

- [x] Schema, loader, and rejection tests.
- [x] `/theme` list, preview, save, and reload.
- [x] Schema documented in `docs/CONFIGURATION.md`.

## Decisions

- Decision: theme files are flat JSON, `base` plus palette field names, not a nested color editor.
  Evidence: the review asks for overrides of existing `ThemePalette` fields and forbids an in-TUI hex editor.
  Consequence: an unknown key is an error, and the token list stays the compiled palette.
- Decision: `ui.user_theme` stores the file id and `ui.theme` stores that file's base.
  Evidence: `ui.theme` is already the closed built-in enum. A missing file can still paint that base.
  Consequence: choosing a built-in clears `ui.user_theme`.
- Decision: project `.ca/themes/<id>.json` replaces the same id from the config directory.
  Evidence: the review names both directories.
  Consequence: one id appears once, and the project file wins.

## Surprises and Discoveries

- This shell sets `NO_COLOR=1`. Color assertions have to run with that variable unset. With it set, ca correctly paints the mono palette, including over a user theme.
- Raw strings of the form `r#"..."#` cannot hold a hex color because `"#` ends the string. The tests use `r##"..."##`.

## Recovery and Rollback

The change is additive. Revert the branch to restore compiled-only themes. A profile that gained `ui.user_theme` still loads on an older binary only if that binary ignores unknown toml keys; this tree accepts the key. No session or credential file is rewritten by the implementation itself.

## Completion Record

Changed files: `src/ui_settings.rs`, `src/app.rs`, `src/config.rs`, `src/main.rs`, `src/tui/commands.rs`, `src/tui/input.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/FEATURE_MAP.md`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.

Commands and results: focused tests 17 passed. Dev build finished. Pyramid check exited 0.

Artifacts: `/tmp/user-theme-tests.log`, `/tmp/user-theme-build.log`, `/tmp/user-theme-clippy.log`.

Remaining risks: strict Clippy on this Linux host still fails in untouched files. The full `./scripts/verify.sh` gate was not run.

Harness updates: `CONTINUITY.md` and `NEXT_STEPS.md` name this feature. `docs/CONFIGURATION.md` is the schema.
