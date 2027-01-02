# SEC-auto-review-honesty — Describe auto-review accurately and confirm the card `a` key

Status: COMPLETED
Owner/session: cursor/auto-review-honesty-d7f1
Last updated: 2027-01-01

## Goal

User-facing auto-review help, docs, and TUI labels describe the current classifier: local tools, including file writes and shell commands, can auto-run inside the sandbox, while network, privilege, external communication, destructive edits, provenance-held fetches, checkpoints, and deny/ask rules still ask. The approval-card `a` key requires a second confirming press before switching the session to yolo. `auto_review_safe_invocation` stays unchanged.

## Non-Goals

- Changing `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Restoring a read-only auto-review classifier.
- Removing yolo, `/yolo`, or Shift+Tab cycling into yolo.
- Skipping, auto-granting, or auto-denying an approval.
- Changing headless default approval, TUI default approval, or deny-rule precedence.
- Duplicating in-flight work: edit-preview hold bypass, execute_code sandbox, service destructive hold, non-blocking TUI tool batch, web_fetch SSRF, provenance, MCP double-start, session temp cleanup, main.rs tests split, automation flake.

## Evidence and Current Behavior

- `src/permission.rs` `auto_review_safe_invocation` (about lines 647-676) returns true for any builtin without Network, Privilege, or ExternalCommunication capability, including `write_file` and `run_command` with any command. Tests at `src/main.rs` (about 68541-68551) and `src/permission.rs` (about 1796-1806) lock that in.
- Safety for those auto-runs comes from the sandbox (default required), deny rules, network/privilege gates, provenance, checkpoints, and the destructive-edit hold.
- Clap help and `docs/CLI_REFERENCE.md` still say `--auto-review` automatically executes read-only tools. `docs/GETTING_STARTED.md` repeats that claim.
- TUI default approval is `auto-review` (`src/config.rs` `default_approval`). Headless defaults to require-approval unless `--auto-review` or `--yolo` (`src/main.rs` about 3762-3768).
- Approval card key `a` (`src/app.rs` `ApprovalAction::Yolo`, handler in `src/main.rs` about 7833) currently sets `ApprovalMode::RunEverything` and runs the current card on one press.
- `/auto-review` status copy, doctor, config hub, and `/auto-review` feature-map text still say "safe-tool".
- CLI_REFERENCE.md is captured help. There is no generator script in this tree.

## Scope

Allowed files:
- `src/main.rs` (clap help, `/auto-review` status copy, card `a` confirm, tests)
- `src/app.rs` (yolo confirm state, yolo row label)
- `src/tui/render.rs`, `src/tui/render_tests.rs`, approval snapshots
- `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/tui/dashboard.rs`
- `src/doctor.rs`
- `docs/CLI_REFERENCE.md`, `docs/USER_GUIDE.md`, `docs/GETTING_STARTED.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`

Runtime state affected: process-local yolo confirm arm on the current approval card. No session format change. No config write.

## Design and Invariants

- First card `a` (including Enter or digit on the yolo row) arms confirmation, keeps the card pending, and does not change approval mode.
- Second `a` within 3 seconds confirms, switches the session to yolo, and then runs the current card through the existing yolo path.
- Timeout, deny, or any other approval key cancels the arm. `y` after an armed confirm still means run once.
- Hidden-command hold still applies to `a`.
- Checkpoint, email, and privilege cards still reject `a`.
- After confirm, the status line names yolo for this session.
- Help text for `--auto-review` must not say read-only.
- Never skip or auto-grant an approval.

## Milestones

### M1 — Characterization
- Add a failing help-text test that `--auto-review` does not say read-only.
- Add failing tests that the first card `a` does not switch to yolo.

### M2 — Honest labels and confirm
- Update clap help, CLI_REFERENCE, USER_GUIDE, GETTING_STARTED, TUI labels, doctor, and `/auto-review` copy.
- Require a second `a` to switch the card to yolo.
- Update snapshots and tests.

### M3 — Validation
- Focused tests, fmt, pyramid, clippy `--bin ca --no-deps`, `cargo build --bin ca`, full `cargo test --bin ca`.

## Acceptance Criteria

- `ca --help` and `docs/CLI_REFERENCE.md` describe auto-review as auto-running local tools, including writes and shell commands, inside the sandbox, and still asking for the named gates.
- USER_GUIDE documents the TUI auto-review default versus the headless require-approval default.
- First card `a` leaves the card pending and does not set yolo.
- Second `a` within the window sets yolo and runs the current card.
- Help-text test fails if `--auto-review` help says read-only.
- `auto_review_safe_invocation` is unchanged.

## Validation

Focused:
- `cargo test --locked --offline --bin ca auto_review_help`
- `cargo test --locked --offline --bin ca yolo_card`
- `cargo test --locked --offline --bin ca approval_prompt`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`

Completion:
- `cargo build --locked --offline --bin ca`
- `cargo test --locked --offline --bin ca`

Manual/visual:
- Live TUI confirm of the `a` card key was not required if snapshot and unit tests cover the confirm line and status text.

Blocked checks:
- `bash tools/bug257_install.sh` if this host has no `codesign` or installed `ca`.
- `./scripts/verify.sh` unless a later instruction asks for the full gate.

## Progress

- [x] M1 characterization tests
- [x] M2 labels, docs, and confirm
- [x] M3 validation

## Decisions

- Decision: Keep `auto_review_safe_invocation` semantics. Restoring a read-only classifier is an owner design choice, not this change.
  Evidence: the task forbids changing that function.
  Consequence: docs describe current auto-run of local writes and commands.
- Decision: Confirm with a second `a`, not `y`.
  Evidence: `y` already means run once. Using `y` as yolo confirm would make an accidental `a` then `y` switch the session to yolo.
  Consequence: the confirm line says `a again to confirm`.
- Decision: Do not change Shift+Tab or `/yolo`.
  Evidence: the task names the approval card key `a`.
  Consequence: those paths still enter yolo in one action.

## Surprises and Discoveries

- `docs/GETTING_STARTED.md` repeats the read-only claim even though the task named CLI_REFERENCE and USER_GUIDE. It is updated so the same false help does not remain.
- CLI_REFERENCE is captured help with no generator. The consistency test reads clap help and the captured page.
- `scripts/check-change.py` copies a disposable source tree that omits `docs/`. The help-consistency test reads those pages at runtime when `docs/` is present, and still checks clap help when the disposable tree has no `docs/`.

## Recovery and Rollback

Idempotence: help, docs, and confirm-state edits can be reapplied. Snapshot updates rewrite the named `.snap` files.
Recovery: revert this branch. Do not reset `main`. Do not change permission, sandbox, or harness evaluation to recover.

## Completion Record

Changed files: `src/main.rs`, `src/app.rs`, `src/doctor.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/tui/dashboard.rs`, approval snapshots, `docs/CLI_REFERENCE.md`, `docs/USER_GUIDE.md`, `docs/GETTING_STARTED.md`, `docs/.INDEX.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused tests passed: `auto_review_help_does_not_claim_read_only`, `yolo_card` (6), `approval_card_first_a_shows_yolo_confirm_prompt`, `hidden_command` (5). `cargo build --locked --offline --bin ca` finished. Live `./target/debug/ca --help` shows the rewritten `--auto-review` text. First full `cargo test --locked --offline --bin ca` finished 5007 passed, 1 failed, 44 ignored: `automation::tests::recorded_delivery_prepares_cold_identity_inventory_without_repeating_execution` failed in parallel and passed in isolation. A later full run finished 5008 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T215740Z-88112/report.json` passed pyramid, focused selectors, and format, then failed lint because Clippy without `--no-deps` reports pre-existing `crates/ca-automation` findings.
Artifacts: `scratch/check-change/runs/20270101T215740Z-88112/report.json`
Remaining risks: restoring a read-only auto-review classifier is an owner design choice and was not done. Shift+Tab and `/yolo` still enter yolo in one action. Install was blocked: this host has no `codesign` and no installed `ca`.
Harness updates: CONTINUITY, NEXT_STEPS, INDEX, CLI_REFERENCE, USER_GUIDE, GETTING_STARTED.
