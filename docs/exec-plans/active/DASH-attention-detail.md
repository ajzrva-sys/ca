# DASH-attention-detail — Dashboard waiting-for and answer effects

Status: ACTIVE
Owner/session: dashboard attention detail
Last updated: 2026-12-18

## Goal

On the agent dashboard, each session or child that needs attention shows what it is waiting for and what each answer does, so the user can triage without opening every session. Opening the row still goes to the normal approval or question card. The dashboard does not approve, deny, or answer.

## Non-Goals

- Dashboard keys that approve, deny, or answer.
- Changing permission, sandbox, or evaluator policy.
- Using model-authored text as the "what this answer does" line.
- Skipping or auto-granting an approval.

## Evidence and Current Behavior

- `AttentionKind::label` in `src/tui/dashboard.rs` returns only `Waiting for approval`, `Waiting for an answer`, or `Last run failed`. Attention rows use that string as the subtitle in `build_rows`.
- `src/dashboard_snapshot.rs` `capture_pane` sets `preview` from streaming text or the last assistant/user message. Child preview is `result_summary` or `recent_output`. Neither includes the pending approval or question.
- Question cards already put `(Recommended)` on the first form option (`src/interaction.rs` `RECOMMENDED_SUFFIX`). `InteractionChoice` has `description`.
- `src/approval_display.rs` `command_preview` escapes hidden and bidi characters for the approval card.
- The live approval card rows are `crate::app::approval_rows`: `y` run once, `g` grant exact, `s` this tool always, `p` this path always, `e` edit, `a` yolo, `x` always deny, `n` deny. Privilege, email, and checkpoint cards keep only `y` and `n`. Child cards keep `y` run once and `n` deny (`child_approval_rows`).
- Child waiting state stores the approval-required text on the latest activity event whose message contains `approval` (`ChildApprovalCard::sync`).

## Scope

Allowed files:
- `src/tui/dashboard.rs`
- `src/tui/render_tests.rs`
- `src/tui/snapshots/ca__tui__render_tests__agent_dashboard_*.snap`
- `docs/exec-plans/active/DASH-attention-detail.md`
- `docs/USER_GUIDE.md`
- `CONTINUITY.md`
- `NEXT_STEPS.md`

Forbidden files/areas:
- `src/permission.rs`
- sandbox code
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: none. Display only.

Interfaces and dependencies: `approval_display::command_preview`, `approval_rows`, `child_approval_rows`, `InteractionState`, child activity events.

## Design and Invariants

- Each attention row carries a bounded `attention_detail` string built from host state.
- Approvals: tool name, `command_preview` of the command or target, `network requested` when that flag is set, and a host-authored unlock line taken from the card's real rows.
- Questions: the question, up to 4 choices with descriptions, and the `(Recommended)` marker when the card label has it.
- Children waiting for approval: the child's approval-required message when an event has one, plus the child card's `y`/`n` unlock line.
- Hidden and bidi characters in displayed command, question, and choice text go through `command_preview`.
- The preview pane shows `attention_detail` for the selected attention row. The subtitle uses a short form of that detail.
- Screen-reader mode keeps word markers and speaks the same detail.
- Dashboard `handle` stays unchanged: `y`, `n`, and `a` type into the dispatch prompt. Enter still opens the session or child.

The quoted older unlock sentence (`a` allows this prefix) does not match the live card. The unlock line follows `approval_rows` / `child_approval_rows`.

## Milestones

### M1 — Characterization tests
- Add dashboard tests for approval detail, question detail with recommended marker, child detail, hidden-character bounds, and unchanged key handling.
- Expected: tests fail on the current tree because detail is missing.

### M2 — Detail and render
- Build `attention_detail` in `build_rows`.
- Render it in the preview pane and as a short subtitle.
- Update snapshots.

### M3 — Validation
- `cargo fmt --all`
- Focused tests
- `python3 scripts/check-change.py` with those selectors

## Acceptance Criteria

- An approval row's detail names the tool, the escaped command or target, network when requested, and the host unlock line for that card.
- A question row's detail includes the question, up to 4 choices with descriptions, and `(Recommended)` when the card shows it.
- A child approval row includes the approval-required message when present.
- Hidden characters in those fields appear as escapes and the detail stays bounded.
- Dashboard keys do not approve, deny, or answer. Enter still opens the normal card path.
- `agent_dashboard_*` snapshots match the rendered dashboard.

## Validation

Focused:
- `cargo test --locked --offline --bin ca dashboard_attention -- --test-threads=1`
- `cargo test --locked --offline --bin ca agent_dashboard_snapshots -- --exact --test-threads=1`
- `cargo fmt --all -- --check`
- `python3 scripts/check-change.py --selector dashboard_attention --selector agent_dashboard_snapshots --selector ctrl_n_cycles_attention --selector attention_rows_lead --selector approval_outranks`

Completion:
- Report pre-existing clippy failures separately.
- `./scripts/verify.sh` is not required for this display-only change.

Manual/visual:
- Snapshot render of the attention dashboard.

Blocked checks:
- Post-task install needs `codesign` and an installed `ca`. This Linux host has neither.

## Progress

- [x] M1 tests written
- [x] M2 implementation
- [x] M3 validation recorded

## Decisions

- Decision: Unlock text follows the live card rows, not the older `a` prefix sentence.
  Evidence: `ApprovalAction::Yolo` uses key `a` and label `yolo, stop asking`. Child cards offer only `y` and `n`.
  Consequence: Parent cards list every real row. Child, privilege, email, and checkpoint cards list `y` and `n`.

- Decision: Keep conversation `preview` on the row and add `attention_detail` for the waiting-for text.
  Evidence: Existing tests assert child and pane preview strings.
  Consequence: The preview pane prefers `attention_detail` when the selected row needs attention.

## Surprises and Discoveries

- `sanitize_terminal_text` drops controls and CSI sequences. It does not escape bidi or zero-width characters. Approval detail therefore uses `command_preview`.

## Recovery and Rollback

Idempotence: tests and render can be rerun. Snapshot updates rewrite only `agent_dashboard_*` files.
Recovery: revert the branch commits. No session or config files are written.

## Completion Record

Changed files: `src/tui/dashboard.rs`, `src/tui/render_tests.rs`, `src/tui/snapshots/ca__tui__render_tests__agent_dashboard_attention.snap`, `docs/USER_GUIDE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. `tui::dashboard::tests` 21 passed. `tui::render_tests::agent_dashboard_snapshots` passed. `python3 scripts/check-pyramid.py` failed on pre-existing `src/agent/subagent.rs` comments (64 vs 61). Clippy failed on pre-existing findings listed in `CONTINUITY.md`.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261218T220131Z-16225/report.json` failed at the pyramid stage on the pre-existing `src/agent/subagent.rs` comment ceiling.
Remaining risks: narrow dashboard width hides the preview pane; the subtitle still carries the short waiting-for line.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/USER_GUIDE.md`.
