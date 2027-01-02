# SEC-host-key-approval-hold — Strip model-supplied host keys before the destructive-edit hold

Status: COMPLETED
Owner/session: cursor/approval-hold-preview-bypass-36fe
Last updated: 2027-01-01

## Goal

A model-supplied `_ca_edit_preview` (or any other `_ca_*` host key) cannot hide a destructive write or delete from the approval hold. The hold and the approval card use the real bytes that will be written. Host code alone may attach those keys after the model arguments have been classified.

## Non-Goals

- Skipping, auto-granting, or loosening any approval.
- Loosening `src/permission.rs`, sandbox code, or `evaluate_harness`. Making `permission.rs` refuse to panic is in scope.
- Changing deny-rule precedence.
- Duplicating in-flight work listed on other PRs.

## Evidence and Current Behavior

- `src/precise_edit.rs` `proposed_content` returns `_ca_edit_preview` when that field is a string that does not start with `Formatter warning:`.
- Edit argument structs in `src/agent/registry.rs` (`WriteFileArgs`, `EditArgs`, `SearchReplaceArgs`, `PatchArgs`, `PathArgs` for `delete_file`) omit `deny_unknown_fields`, so extra keys survive `validate`.
- `prepare_tool_invocation` clones the model arguments. `formatting::prepare_with_authority` returns without stripping when formatting is off (the default) or no rule matches.
- The TUI card prefers `_ca_edit_preview` and paints at most two lines labeled `final edit contents`.
- `src/permission.rs` uses `.expect("validated batch arguments")` and `.expect("validated private batch")`.
- Interactive, headless, service, child, and `execute_code` gates all call `precise_edit::approval_reason` / `approval_reason_in`.

## Scope

Allowed files:
- `src/formatting.rs`, `src/precise_edit.rs`, `src/workspace.rs`, `src/agent/registry.rs`
- `src/permission.rs` (panic hardening only)
- `src/approval.rs`, `src/execute_code.rs`, `src/agent/subagent.rs`, `src/headless.rs`, `src/service.rs`, `src/main.rs`, `src/agent/tools.rs`
- `src/tui/render.rs`, `src/tui/render_tests.rs`
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- sandbox policy
- `crates/ca-automation/src/self_improvement/harness.rs` (`evaluate_harness`)
- `oracles/`, `reference/`

Runtime state affected: process-local formatter tickets. No session format change.

## Design and Invariants

- Strip every top-level `_ca_*` key from model-supplied arguments before validation and classification.
- Restore `_ca_edit_token` and `_ca_edit_preview` only when the token names a live host ticket whose frozen arguments match.
- Never restore a model-supplied `_ca_private_batch`. Host privacy code attaches that key after preparation.
- The destructive hold ignores a preview unless it belongs to that live ticket. Otherwise it simulates the real edit, including `delete_file` as empty content.
- The approval card shows a diff of the current file against those real proposed bytes. A live host preview may supply the formatted after-text. The card does not paint two lines of an untrusted preview.
- Edit argument structs use `deny_unknown_fields` after the strip.
- A non-object `_ca_private_batch` or non-object `move_files` arguments ask instead of panicking.
- The hold can only add a prompt. Deny still wins.

## Milestones

### M1 — Failing characterization tests
- Add tests that a model preview equal to the current file cannot hide a wipe or delete.
- Expected: those tests fail on the unfixed tree.

### M2 — Strip, hold, card, schema, panic hardening
- Strip at the model-argument boundary, compute the hold from real bytes, show the real diff, deny unknown edit fields, and stop the permission panics.

### M3 — Validation
- Focused tests, then fmt, pyramid, clippy `--bin ca --no-deps`, build, and full `--bin ca` tests.

## Acceptance Criteria

- Yolo, auto-review, and allow-rule writes or deletes that include a fake preview still hold.
- Headless yolo fails instead of rewriting or deleting.
- Service asks when an allow rule would otherwise run the call.
- A child yolo delete or wipe with a fake preview is denied until parent approval.
- `execute_code` returns that approval is required and leaves the file unchanged.
- The approval card shows the real proposed change, not the fake preview.
- A formatter-enabled edit still attaches a host preview and writes the formatted bytes after approval.
- A non-object `_ca_private_batch` does not panic permission evaluation.
- `src/permission.rs` is not loosened.

## Validation

Focused:
- `cargo test --locked --offline --bin ca model_preview`
- `cargo test --locked --offline --bin ca destructive`
- `cargo test --locked --offline --bin ca private_batch`

Completion:
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo build --locked --offline --bin ca`
- `cargo test --locked --offline --bin ca`

Manual/visual: approval card render test.
Blocked checks: install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 failing tests
- [x] M2 fix
- [x] M3 validation

## Decisions

- Decision: strip at the model-argument boundary and keep a live-ticket exception for host re-prepare.
  Evidence: `execute_tool_with_context` can call `prepare_tool_invocation` again after the host attached a formatter ticket.
  Consequence: a model cannot keep a forged preview; a host ticket survives a later prepare.
- Decision: `permission.rs` fail-closed Ask on malformed batch arguments.
  Evidence: the task allows making that file stricter or more robust, and forbids loosening it.
  Consequence: a non-object batch cannot panic or skip member path ceilings.

## Surprises and Discoveries

- `PathArgs` is shared by `delete_file`, `list_dir`, and `create_directory`. `delete_file` gets its own deny-unknown struct so listing is unchanged.
- Default service discovery is thin and does not advertise `delete_file`. The service delete test starts the session with `include_tools: ["delete_file"]`.
- A path-only `write_file` approval fixture must keep the previous JSON preview. Treating missing `content` as an empty rewrite made the card read `src/foo.rs` from the checkout.

## Recovery and Rollback

Idempotence: re-running tests is safe. Recovery: revert the branch commits. No session migration.

## Completion Record

Changed files: `src/formatting.rs`, `src/precise_edit.rs`, `src/workspace.rs`, `src/agent/registry.rs`, `src/permission.rs`, `src/execute_code.rs`, `src/agent/subagent.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/main.rs`, `src/headless.rs`, `src/service.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: characterization tests failed on `daa47b3`. After the fix, `model_preview` (10), formatter ticket tests, `private_batch` (2), `orc290` (22), and `destructive` (21) passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. `cargo build --locked --offline --bin ca` finished. `cargo test --locked --offline --bin ca` finished 5014 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T211843Z-57274/report.json` passed pyramid, focused selectors, and format, then failed lint on pre-existing `crates/ca-automation` findings. `bash tools/bug257_install.sh` exited 1 because this host has no release candidate, no installed `ca`, and no `codesign`.
Artifacts: none
Remaining risks: a live formatter ticket is trusted only while it remains in the process-local ticket store. Install depends on `codesign` and an existing `ca` binary.
Harness updates: CONTINUITY, NEXT_STEPS, USER_GUIDE, CONFIGURATION, ARCHITECTURE, INDEX, TESTING.
