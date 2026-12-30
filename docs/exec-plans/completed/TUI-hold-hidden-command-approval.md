# TUI-hold-hidden-command-approval — Hold allow while a command is hidden

Status: COMPLETE
Owner/session: cursor/hold-hidden-command-approval-54c9
Last updated: 2026-12-30

## Goal

A `run_command` approval cannot be allowed while the card hides any part of the
command. Deny, expand, edit, and navigation still work. The stored command and
the permission gate stay unchanged.

## Non-Goals

- Changing `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Auto-approving or auto-denying.
- Changing what command is stored or executed.
- Changing non-command cards (diffs, edits, email, privilege, checkpoint).
- Changing the parked-child card unless it uses the same `run_command`
  truncation. Current child cards show one fitted message line, not
  `Command:` wrap plus `… N more rows (v to expand)`.

## Evidence and Current Behavior

- `approval_card_lines` (`src/tui/render.rs`) uses `preview_budget = 3` unless
  `state.approval_queue.preview_expanded()`.
- For `run_command`, `approval_argument_lines` wraps `Command: …`. When wrapped
  rows exceed the preview budget, it shows `budget - 1` rows plus
  `    … {} more rows (v to expand)`.
- `while lines.len() + body.len() > budget && !body.is_empty() { body.remove(0); }`
  can drop command rows from the top when the card area is short.
- After `resolved` is computed in `src/main.rs`, `y`, `g`, `s`, `p`, `a`,
  digits, and Enter on an allow row can approve a command the user has not
  fully seen.
- `ApprovalAction::is_allow` is true for `EditCommand`. The hold must not use
  that helper. Edit stays available.
- Parked-child cards (`child_approval_card_lines`) render `request.message`
  through `fit_approval_row`. They do not wrap a `run_command` preview or emit
  the expand truncation line.

## Scope

Allowed files:

- `src/tui/render.rs`, `src/tui/render_tests.rs`
- `src/main.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:

- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- runtime config and session stores

Runtime state affected: process-local approval card and `status_message` only.

## Design and Invariants

- One paint helper builds the approval card lines and reports whether the
  current `run_command` text is fully visible at that width and budget.
- `approval_command_fully_visible` is true unless the current card is a
  `run_command` preview and either the expand truncation line is present or
  the top-trim loop removed a command row.
- Allow keys are `RunOnce`, `GrantExactRun`, `ToolAlways`, `PathAlways`, and
  `Yolo`. `EditCommand` is not held.
- Hold refuses the allow, keeps the card pending, sets
  `Command is not fully shown. Press v to expand, enlarge the terminal, edit, or deny.`,
  and redraws.
- Expanded cards that still cannot fit keep holding allow.
- Never auto-deny and never auto-approve.
- Card width and budget come from the same pane chrome math the renderer uses.

## Milestones

### M1 — Characterization

- Helper and hold tests named in Acceptance Criteria.
- Existing approval snapshots stay the baseline.

### M2 — Hold allow while hidden

- Shared paint helper and key-handler hold.
- Parked-child card left unchanged if it lacks the same truncation.

### M3 — Validation and harness

- Focused tests, format, release build.
- Record blocked install or pyramid failures.

## Acceptance Criteria

- Long collapsed `run_command`: `y`, `g`, `s`, `p`, `a`, and Enter on an allow
  row do not approve; status message is shown; card stays pending.
- After `v`, when the terminal fits, allow works.
- Short command that fits in 3 preview rows: allow works.
- Small card area where top-trim drops command rows: allow is held even if
  expanded.
- Deny (`n`, Esc) and Edit (`e`) still work while held.
- Non-command cards stay approvable.
- Existing approval tests and snapshots still pass.

## Validation

Focused:

- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca approval_command_fully_visible`
- `cargo test --locked --offline --bin ca hidden_command`
- `cargo test --locked --offline --bin ca approval_card`
- `cargo test --locked --offline --bin ca approval_prompt`

Completion:

- `python3 scripts/check-change.py` with those selectors when pyramid allows.
- Release build of `ca`.
- `./scripts/verify.sh` is not required for this bounded TUI hold.

Manual/visual: live terminal check is optional; deterministic render tests
cover truncation and top-trim.

Blocked checks: record pyramid, clippy, codesign, or missing installed `ca`.

## Progress

- [x] M1 characterization tests
- [x] M2 hold implementation
- [x] M3 validation and harness

## Decisions

- Decision: share one paint helper between the renderer and the visibility
  query, and compute card width/budget from the same pane chrome as draw.
  Evidence: preview truncation and top-trim both depend on width and budget.
  Consequence: the key handler does not invent a second layout.
- Decision: leave the parked-child card unchanged.
  Evidence: it does not render `run_command` with the expand truncation.
  Consequence: note that in the PR.

## Surprises and Discoveries

- `ApprovalAction::is_allow` includes `EditCommand`.

## Recovery and Rollback

Idempotence: the hold is a key-handler refusal. Re-running tests is safe.
Recovery: revert the branch commits. No session or config migration.

## Completion Record

Changed files: `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/main.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. Five `approval_command_fully_visible` tests passed. Five `hidden_command` tests passed. 19 `approval_card` tests passed. Two `approval_prompt` tests passed, including snapshots. 11 `child_approval` tests passed. 11 `agy295_inline` tests passed. `approval_edit_diff_snapshots` passed. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261230T192324Z-18122/report.json` failed at the pyramid stage on pre-existing comment ceilings. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files. `cargo build --locked --offline --release --bin ca` finished in 13m 23s and printed `ca 0.1.225`. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: `scratch/check-change/runs/20261230T192324Z-18122/report.json`.
Remaining risks: the hold uses the focused pane chrome at the current terminal size. A live PTY check was not run. Parked-child cards stay on the previous one-line message fit.
Harness updates: CONTINUITY, NEXT_STEPS, INDEX.
