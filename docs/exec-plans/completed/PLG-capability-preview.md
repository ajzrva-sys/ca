# PLG-capability-preview — Disclose plugin capabilities before enable

Status: COMPLETE
Owner/session: cursor/plugin-capability-preview-adf5
Last updated: 2027-01-01

## Goal

Before a plugin is enabled, `ca` shows the programs, write paths, network access, and hooks it declares. A manifest with no declarations is labeled `declares nothing; treat as full access`. Enable stays off by default and needs explicit confirmation after that preview. A capability change on update shows the diff and needs re-confirmation.

## Non-Goals

- Native plugin runtimes, marketplaces, or automatic activation.
- Weakening approval, `src/permission.rs`, sandbox policy, or `evaluate_harness`.
- Copying Rho or other source-project implementation.

## Evidence and Current Behavior

On `main` at `36c7691`:

- `src/plugin.rs` already kept added plugins disabled and required `--confirm` / TUI `confirm <id>` before enable.
- TUI `/plugin enable <id>` showed `render_show`, which listed derived labels such as `process` and `hooks` and hid hook/MCP command text.
- `PluginManifest` had `deny_unknown_fields` and no capability declaration table.
- Catalog update replaced a disabled record and did not show a capability diff.
- `--plugin-dir` loaded a process-only plugin as enabled without a capability preview.
- CLI `ca plugin enable` required `--confirm` and did not print the preview.

## Scope

Allowed files:
- `src/plugin.rs`, `src/plugin_catalog.rs`, `src/main.rs` (print `--plugin-dir` preview only)
- `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/tui/render_tests.rs`, plugin snapshot
- `tests/cli.rs`
- `docs/USER_GUIDE.md`, `docs/CLI_REFERENCE.md`, `docs/.INDEX.md`, `ARCHITECTURE.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- User runtime config/sessions

Runtime state affected: profile plugin registry gains optional last-confirmed declaration fields with serde defaults.

Interfaces and dependencies: `plugin.toml` / `plugin.json` optional `[capabilities]` table; existing enable confirmation IDs stay required.

## Design and Invariants

- Optional `[capabilities]` declares `programs`, `write_paths`, `network`, and `hooks`.
- Enable/show/install preview lists those declarations plus observed MCP/hook programs and hook commands. Secrets, headers, and env values stay hidden. `Debug` still omits commands.
- Missing `[capabilities]` prints exactly `declares nothing; treat as full access`.
- Declared programs/hooks must cover observed MCP commands and hook events; a mismatch refuses enable.
- Plugins remain disabled after add/install/update. Enable needs exact confirmation after the preview.
- Catalog update copies last-confirmed declaration, disables the plugin, prints the capability diff when it changed, and enable preview repeats that diff until the user confirms again.
- `--plugin-dir` prints the same preview to stderr before process-only load. The flag remains the opt-in for that process.

## Milestones

### M1 — Failing characterization tests
- Add preview, undeclared, CLI confirm, and update-diff tests.
- Expected: new assertions fail on current `main`.

### M2 — Preview, confirmation, and update reconfirm
- Parse declarations, render preview, require confirmation after preview, show update diffs.
- Expected: focused plugin tests pass.

### M3 — Docs and gates
- Update USER_GUIDE, FEATURE_MAP, CLI reference, continuity, next steps.
- Run the named verification commands.

## Acceptance Criteria

- Enable preview lists declared programs, write paths, network, and hooks, including hook commands that can intercept tool or shell use.
- A manifest without `[capabilities]` shows `declares nothing; treat as full access`.
- Enable without confirmation leaves the plugin disabled.
- Catalog update that changes declarations prints the diff, leaves the plugin disabled, and enable preview shows the diff until reconfirm.
- Existing digest, collision, and disabled-by-default behavior stays.

## Validation

Focused:
- `cargo test --locked --offline --bin ca plugin::tests -- --test-threads=1` — 16 passed
- `cargo test --locked --offline --bin ca plugin_catalog -- --test-threads=1` — 5 passed
- `cargo test --locked --offline --bin ca plugin_manager_snapshots` — 1 passed
- `cargo test --locked --offline --bin ca every_command_id_is_one_feature_map_row` — 1 passed
- `cargo test --locked --offline --test cli local_plugin_is_inert_confirmed_and_composed_without_native_code -- --exact` — 1 passed
- `cargo test --locked --offline --test cli signed_catalog_stages_updates_and_rolls_back_without_auto_activation -- --exact` — 1 passed

Completion:
- `cargo fmt --all -- --check` — passed
- `python3 scripts/check-pyramid.py` — passed
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` — passed
- `cargo build --locked --offline --bin ca` — finished
- `cargo test --locked --offline --bin ca` — 4942 passed, 0 failed, 44 ignored

Manual/visual: TUI plugin enable snapshot updated and `plugin_manager_snapshots` passed.

Blocked checks: `./scripts/verify.sh` was not run. Install was not run: this host has no `codesign` and no installed `ca`.

## Progress

- [x] M1 failing tests
- [x] M2 implementation
- [x] M3 docs and gates

## Decisions

- Decision: keep confirmation as the exact plugin ID after the preview.
  Evidence: current CLI/TUI already use that token; the missing piece is disclosure before that token is accepted.
  Consequence: scripts that already pass `--confirm` still work, and a bare `enable` now prints the preview and refuses.
- Decision: treat a missing `[capabilities]` table as undeclared full access rather than refusing enable.
  Evidence: existing plugins have no declaration table; the task asks to say so plainly and keep enable opt-in.
  Consequence: undeclared plugins can still enable after the warning and exact confirmation.

## Surprises and Discoveries

- Current preview hid command text on purpose (`capability_preview_is_derived_without_exposing_commands`). This task requires showing programs and hook commands on the enable preview. `Debug` still redacts them.
- New tests failed on `main`: undeclared preview lacked the full-access phrase, and `[capabilities]` was rejected as unknown TOML.

## Recovery and Rollback

Disable the plugin or restore the previous `ca` binary. Registry records with new optional fields still load on the previous binary only if that binary ignores unknown JSON fields; current `PluginRecord` uses `deny_unknown_fields`, so rollback of the binary after enable-with-new-fields needs the previous registry or a disable/remove. Prefer disable before rollback.

## Completion Record

Changed files: `src/plugin.rs`, `src/plugin_catalog.rs`, `src/main.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/tui/snapshots/ca__tui__render_tests__plugin_manager.snap`, `tests/cli.rs`, `docs/USER_GUIDE.md`, `docs/CLI_REFERENCE.md`, `docs/.INDEX.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: focused plugin/catalog/snapshot/CLI tests passed; fmt, pyramid, and `--no-deps` Clippy passed; full `--bin ca` finished 4942 passed, 0 failed, 44 ignored after building `ca`.
Artifacts: full-suite log from `cargo test --locked --offline --bin ca`.
Remaining risks: `--plugin-dir` still loads for that process after the stderr preview; the flag remains the opt-in. Undeclared plugins can enable after the full-access warning. `./scripts/verify.sh` was not run.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/USER_GUIDE.md`, `docs/CLI_REFERENCE.md`.
