# OBS-339 — Finished-turn receipt card

Status: COMPLETE
Owner/session: cursor/turn-receipt-card-50c2
Last updated: 2026-12-14

## Goal

After an interactive turn goes idle, the TUI shows a host-only card with the file tools that finished, the commands that ran and their reported exit status, and the turn's context, output, and cache figures. The card is not a transcript message.

## Non-Goals

- Wrapping or dashboarding other coding CLIs, a desktop or mobile shell, desktop computer use, a second self-improvement runtime, a new session database, multi-language SDKs, a remote execution mesh, consumer-app automation, or a swarm task board.
- A shadow git of shell edits. File rows come from file tools. `/diff` remains the tree view.
- Changing `Host ledger` text or the opt-in `Host meter` user line.
- A live frontier-versus-local quality comparison of `tool_discovery = "thin"`.
- A one-command worktree implementer/reviewer. `repository_automation`, `/worktree`, `/multi-run`, `/plan`, and `/review` already cover that composition.
- `ca audit` rules for `AGENTS.md` and skill bundles. None of the Dec 12–14 harnesses add a linter `ca` lacks.
- SessionV4 schema changes. The receipt is process-local and is empty after a reload until the next completed response.

## Evidence and Current Behavior

- Source: `src/turn_ledger.rs` appends `Host ledger` onto the assistant message. Exit codes are `0` when `ToolStatus::Done` and `1` otherwise. Paths come from `write_file`, `search_replace`, and `edit_file` only. `src/jobs.rs` `JobInfo::formatted_output` already starts command output with `exit code: N`.
- Source: `src/model_meter.rs` appends `Host meter` as a user message only when `agent.model_meter` is set and the reply has no tool calls. The model can read that line.
- Source: `src/tui/render.rs` gives the bottom slot to the approval card, otherwise the group feed.
- Observation, Tack (https://github.com/Kris1225-hash/tack, AGPL-3.0, read 2026-12-14): the terminal prints a receipt after a turn from the checkpoint diff, command exit codes, cost, tokens, and cache. No Tack source is copied.
- Inferred: a host card fed by the existing tool calls and usage is the finished-turn observability idea the Dec 11 review left open, and Tack is the harness that makes the shape concrete.

## Scope

Allowed files:
- `src/turn_receipt.rs` (create)
- `src/main.rs` (module, one note call, one clear)
- `src/app.rs` (one process-local field)
- `src/model_meter.rs` (`known_cost` visibility only)
- `src/tui/render.rs` and `src/tui/render_tests.rs`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/role_run.rs`, `src/workspace_materialization.rs`, `src/worktree.rs`, `crates/ca-automation/`
- Session schema and approval classification

Runtime state affected: process-local `AppState.turn_receipt`. No config key. No session field.

Interfaces and dependencies: `UsageInfo`, `ToolCall` output, `model_meter::known_cost`, the bottom card slot in `render`.

## Design and Invariants

`note_completed_response` runs when an assistant message is committed. The first note in a turn records the index of the latest real user message. Later notes add completion tokens and replace context, cache, and single-request cost with the latest response. A second request drops the dollar figure so a summed prompt is not priced as one call.

`view` reads tool calls after that index when the card is drawn. `Done` file tools (`write_file`, `edit_file`, `search_replace`, `hashline_edit`, `apply_patch`, `delete_file`) contribute paths. `run_command` contributes the command and a first-line `exit code: N`, or the `status:` line, or `failed` when the call errored with no code. Shell edits are not inferred.

The bottom slot stays approval, then group feed, then this card. The card is hidden while `turn_lifecycle` is active. A new user turn clears it. Nothing is written into `messages`.

## Milestones

### M1 — Receipt from tool calls and usage
- `src/turn_receipt.rs` and unit tests
- A command whose output starts with `exit code: 7` renders `exit 7`
- Validation: `cargo test --bin ca turn_receipt -- --test-threads=1`

### M2 — Idle TUI card
- Field, note/clear hooks, bottom-slot render, wide/narrow snapshot
- Approval and group feed still cover the slot
- Validation: the render snapshot test plus the unit tests

## Acceptance Criteria

- An idle state with a finished edit and `exit code: 7` draws `Turn receipt`, the path, and `exit 7`, and does not draw that text from a new message.
- The same state draws no receipt while the turn is active, while an approval card is open, or while a group feed has entries.
- A no-tool reply with usage draws context, output, and cached tokens and no file or command rows.
- Two priced responses omit the dollar amount. One priced response keeps `known_cost`.
- `Host ledger` behavior is unchanged.

## Validation

Focused:
- `python3 scripts/check-change.py --selector turn_receipt_reads_real_exit_codes_and_file_tools --selector turn_receipt_card_snapshots --release` when Clippy on this host allows it.
Completion:
- `./scripts/verify.sh` is not required for this card. Record it as not run.
Manual/visual:
- No live terminal session in this run.
Blocked checks:
- `bash tools/bug257_install.sh` needs macOS `codesign` and an installed `ca`. This host has neither.

## Progress

- [x] Comparison of the seven harnesses against `main`
- [x] M1 unit tests
- [x] M2 card and snapshot
- [x] Focused check recorded. Clippy on this Linux host stops on pre-existing files outside the diff.

## Decisions

- Decision: host card, not a transcript line.
  Evidence: `model_meter` is already a model-visible line and skips tool turns. Tack prints the receipt for the person.
  Consequence: `messages` stay free of receipt text. Reload does not restore the card.
- Decision: do not scan the working tree for shell edits.
  Evidence: `local_finish::changed_outside` walks mtimes and is local-mode only. `src/tui/` must not block on that walk.
  Consequence: the card names `/diff` when a command ran.

## Surprises and Discoveries

- `JobInfo::formatted_output` already puts `exit code: N` on the first line. The ledger does not read it.
- Linux Clippy failures in `src/role_run.rs`, `src/workspace_materialization.rs`, `src/worktree.rs`, and `crates/ca-automation` are pre-existing and out of this diff.

## Recovery and Rollback

Idempotence: the note replaces usage fields and re-reads tool calls. Repeating a note for a new response accumulates; repeating view is pure.
Recovery: drop the branch, or revert the commit. No session migration and no config key to unset.

## Completion Record

Changed files: `src/turn_receipt.rs`, `src/main.rs`, `src/app.rs`, `src/model_meter.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/snapshots/ca__tui__render_tests__turn_receipt_card.snap`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: the four `turn_receipt` tests passed. Pyramid passed. `cargo fmt --all -- --check` passed. Release build of `ca` exited 0 in 12m 16s. Clippy `--bin ca --no-deps -D warnings` failed on pre-existing findings in `src/role_run.rs`, `src/workspace_materialization.rs`, and `src/worktree.rs`. Clippy without `--no-deps` also failed on pre-existing `crates/ca-automation` findings. Those files were not edited.
Artifacts: none. `./scripts/verify.sh` was not run. Install was not run.
Remaining risks: the card is empty after a session reload until the next completed response. Shell edits are not listed. A multi-request turn omits the dollar figure.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, and `ARCHITECTURE.md`.
