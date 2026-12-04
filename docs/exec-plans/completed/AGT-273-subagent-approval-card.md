# AGT-273 — Subagent approval card (single keypress)

Status: COMPLETE
Owner/session: ses_ffe5de19d00e1ffe503yHVBjSF
Last updated: 2026-11-27 (complete)

## Goal

When a child agent enters `WaitingApproval`, the main TUI raises the Grok-style
approval card — the same selectable-row interaction as the main approval card —
so the user resolves the parked child with a single keypress (`y` / `n` /
`Enter`), instead of a passive dock line that leaves the child parked
indefinitely.

## Non-Goals

- No change to the permission gate itself. `child_permission_decision` and
  `resolve_policy_prompt` keep prompting for Ask-classified and unmatched
  invocations; nothing is auto-approved. Easing approval means surfacing the
  prompt, not weakening it.
- No grant-persistence rows (`GrantExactRun`, `ToolAlways`, `PathAlways`,
  `Yolo`) on this card in this iteration. The child resolve channel is
  `AgentCommand::Approval(bool)`, which can only approve or deny. The card
  uses the restricted two-row shape already used for privilege and outbound
  email cards: `RunOnce` + `Deny`.
- The Ctrl+X J → `y`/`n` path in the agent-activity view stays as-is.
- No changes under `oracles/`, `reference/`, `crates/`, runtime config, or
  session files.

## Evidence and Current Behavior

Source facts (verified 2026-11-27 in this tree):

- The automatic final review spawns the Reviewer child with `run_command`,
  `execute_code` and a wildcard command scope
  (`src/automatic_review.rs:124-136`, `review_child_grants`; spawn at `:726`),
  then blocks in `await_agent` with no timeout and no approval mediation
  (`src/automatic_review.rs:737-747`; `run_barrier` `:822`).
- A child tool call is parked when `child_permission_decision` returns
  `ExplicitPrompt` or `NetworkPrompt` (`src/agent/subagent.rs:1406-1411`,
  gate at `:1529-1544`). `resolve_policy_prompt`
  (`src/agent/subagent.rs:1996-2008`) converts an unmatched `Prompt` to
  `ExplicitPrompt` unless the mode is `RunEverything`, or `AutoReview` and
  `permission::auto_review_safe_invocation` passes. `PermissionOutcome::Ask`
  maps to `ExplicitPrompt` unconditionally
  (`src/agent/subagent.rs:2030-2038`).
- `await_child_approval` emits `RunnerEvent::ApprovalRequired(message)` and
  parks on `AgentCommand::Approval` (`src/agent/subagent.rs:2316-2341`). The
  manager flips the row to `AgentStatus::WaitingApproval`
  (`src/agent/subagent.rs:6181-6183`).
- The only resolvers today are the human: `/agents approve <id>` /
  `deny <id>` (`src/main.rs:19232-19238`) or Ctrl+X J → select row → `y`/`n`
  (`src/tui/input.rs:4210-4224`, which stages `queue_inline_agent_action`).
  `src/main.rs` has no handling for child `ApprovalRequired` events.
- What the user sees while a child waits: the subagent row (`Waiting for
  approval`, `src/tui/render.rs:8139`) and the passive dock line built by
  `live_child_dock_line` (`src/tui/render.rs:8752-8784`) — the screenshot's
  `Reviewer · 2m41s · run_command`. No approval card is raised.
- The main approval card is `ApprovalQueue` + `ApprovalAction` rows
  (`src/app.rs:1261-1357`), rendered by `approval_card_lines` /
  `approval_row_lines` (`src/tui/render.rs:7320`, `:7446-7491`), keyed by
  `approval_card_owns_key` (`src/tui/input.rs:1523-1537`) and resolved in
  `src/main.rs:7242+`. `approval_rows` already returns the restricted
  `[RunOnce, Deny]` shape (`src/app.rs:1344`).

Standing user directive, project memory (2026-11-25): *"Approval and
interactive prompts must be resolvable by a single keypress, Grok-style. … Be
better so I don't have to babysit everything."* A parked subagent approval is
an interactive prompt with no single-keypress surface; that is the defect.

Observed reproduction (user screenshot `BetterShot_2026-11-27-13-51-32.jpg`,
session in `/Volumes/projects/freebsdox/seat`): the reviewer subagent sat at
`Waiting for approval` on `run_command` while the conversation looked finished.
The exact command that tripped `policy_prompt` is not recoverable from the
screenshot; under Normal/Allowlist mode any `run_command` without a matching
allow rule parks, and under Auto-review an Ask rule or a `network: true` flag
parks. `Inferred`: that session was not in Run-everything mode.

Definition of terms used below: "child" is any `AgentManager` subagent;
"restricted card" is the two-row `[RunOnce, Deny]` approval card shape.

## Scope

Allowed files:
- `src/app.rs` (child card state)
- `src/tui/render.rs` (card lines)
- `src/tui/input.rs` (key ownership + resolution helper)
- `src/main.rs` (snapshot sync + key wiring)
- `src/tui/render_tests.rs`, `src/tui/input_tests.rs` (tests)
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas: `oracles/`, `reference/`, `crates/`, `src/permission.rs`,
`src/agent/subagent.rs` (the gate and `resolve_approval` stay untouched),
runtime config and session stores, installed binaries.

Runtime state affected: none persistent. A transient `ChildApprovalCard` on
`AppState`; resolution reuses the existing `agents_request` →
`handle_agents_request` → `AgentManager::resolve_approval(id, bool)` path.

Interfaces and dependencies: `AgentManager::resolve_approval` unchanged;
`RunnerEvent::ApprovalRequired` unchanged (its message becomes the card body);
`ApprovalAction::{RunOnce, Deny}` reused for row labels and keys.

## Design and Invariants

1. **State** — `ChildApprovalCard` on `AppState`: an ordered queue of
   `{agent_id, label, message}`, plus `selection` / `selection_explicit` with
   the same seeding semantics as `ApprovalQueue::selected_index`.
2. **Sync** — `apply_agent_activity_snapshot` (`src/main.rs:31742`) enqueues
   every snapshot whose status is `WaitingApproval` (dedupe by agent id) and
   drops queue entries whose agent is no longer `WaitingApproval`. The message
   is taken from the newest event containing `approval`, falling back to
   `approval required`.
3. **Render** — `pin_card_lines` (`src/tui/render.rs:13180`) draws the child
   card only when there is no interaction card and `approval_queue.current()`
   is `None`. Header `Approve subagent — {label}`, the request message, then
   the two rows in `approval_row_lines` style (`▸ 1  run once  [y]`), then the
   same hint line the restricted card uses.
4. **Keys** — `child_approval_card_owns_key` mirrors `approval_card_owns_key`:
   no modifiers; `Enter` always owns; letters and `Esc` own only when the
   composer is idle (`composer_keeps_keys_during_approval`). Accepted keys:
   `y`/`1`/`Enter`-on-`RunOnce` → `approve <id>`, `n`/`2`/`Enter`-on-`Deny`/
   `Esc` → `deny <id>`, `Up`/`Down` move the cursor. The resulting request is
   staged through `queue_inline_agent_action`, exactly like the existing
   `y`/`n` handlers in the agent-activity view.
5. **Precedence** — main approval queue beats the child card; the interaction
   card beats the child card; a composer draft keeps letter keys. A parked
   child always has a visible card unless another modal owns the screen.
6. **Never auto-resolve.** No timeout, no default answer. Deny is always as
   reachable as approve.

## Milestones

- M1: `ChildApprovalCard` state + snapshot sync, with a unit test for
  enqueue / dedupe / dequeue.
- M2: card rendering via `pin_card_lines`, with render snapshot tests
  (card visible for a waiting child; hidden while the main queue is active).
- M3: key ownership + resolution helper, with input tests (`y`/`n`/`Enter`/
  `Up`/`Down`/`Esc`, composer-draft behavior, main-card precedence).
- M4: wire sync and keys into `src/main.rs`, run focused checks, update
  `CONTINUITY.md` and `NEXT_STEPS.md`.

## Acceptance Criteria

1. A child in `WaitingApproval` shows the two-row card in the normal card slot;
   `y`, `n`, and `Enter` each resolve it with one keypress while the composer
   is idle.
2. The card never appears while the main approval queue has a current card,
   and the main card's keys keep working unchanged (existing approval tests
   pass).
3. Resolution produces the same `approve <id>` / `deny <id>` action the agent
   view already uses; no new resolve path.
4. Nothing in the permission gate changed: the same invocations still prompt.

## Validation

- `scratch/check-change/runs/20261127T195821Z-40637/report.json`: focused
  selector `child_approval_card` (11 tests), format, strict Clippy — passed.
- `scratch/check-change/runs/20261127T201017Z-54309/report.json` (release
  candidate 0.1.215): selectors `child_approval_card`, `tui127`,
  `agent_activity`, `focused_agent`, `approval_card` — 25 passed, 0 failed
  (11 new card tests plus the existing approval-card, approval-queue, and
  agent-activity regressions), pyramid, format, strict Clippy, and the release
  build all passed. Release SHA-256
  `2fb9ef54fd205a4cefc6c764f93c74ac7630e673ec23d683a6c9b7dea010f352`;
  `full_gate: false` — this is focused coverage, not `./scripts/verify.sh`.
- Acceptance criterion evidence: (1) the render test shows the two-row card for
  a parked child and the input tests show `y`/`n`/`Enter` each resolve in one
  keypress; (2) `child_approval_card_yields_to_the_main_approval_card` (both
  suites) plus the passing pre-existing approval-card tests; (3) the input
  tests assert the exact `approve <id>` / `deny <id>` requests; (4) no change
  landed in `src/permission.rs` or `src/agent/subagent.rs`.
- Installed via `bash tools/bug257_install.sh`; readback reports `ca 0.1.215`
  and the same hash at `/Users/aji/.local/bin/ca`; recovery copy of 0.1.214 is
  `ca.recovery-ORC258-20261127T201703Z-7328149611ea6986215f35920cdfa708684e54a4d870a8b979d8f31fb07fca4e`
  under `/Users/aji/.local/bin/.ca-release-stage.UjPVrH/`. Running sessions
  were not changed.
- Manual live-session TUI smoke: **blocked**, not run. The deterministic render
  and input coverage above is what ran; no visual comparison is claimed.

## Recovery and Rollback

The change is transient UI state plus render/input code in the four allowed
source files. Rollback is a plain revert of those files; there is no
persistence, session-format, or protocol migration to unwind. The standing
post-task install rule in `AGENTS.md` applies only after acceptance; no
install happens before the focused checks pass.

## Progress

- 2026-11-27: root cause established (see Evidence); plan written.
- M1 complete: `ChildApprovalCard` state and snapshot sync in `src/app.rs`
  (`sync`, `take_current`, `selected_index`, `move_selection`,
  `child_approval_rows`), with unit tests
  `app::child_approval_card_tests` (4 tests). One real bug caught by the
  tests: `sync` first retained entries whose agent was present but no longer
  waiting; fixed to require `WaitingApproval`.
- M2 complete: `child_approval_card_lines` and the `pin_card_lines` fallback in
  `src/tui/render.rs`; render tests
  `child_approval_card_rises_for_a_parked_subagent` and
  `child_approval_card_yields_to_the_main_approval_card`.
- M3 complete: `child_approval_card_owns_key` / `handle_child_approval_card_key`
  in `src/tui/input.rs`, wired into `handle_event_inner` after the
  agent-activity branch; 5 input tests. One real bug caught by the tests: the
  typed-draft clear left `input_cursor` past the end of the cleared input;
  fixed by resetting the cursor.
- M4 complete: `state.child_approval_card.sync(&snapshots)` in
  `apply_agent_activity_snapshot` (`src/main.rs`); `CONTINUITY.md`,
  `NEXT_STEPS.md` updated; version bumped to 0.1.215 and installed.

## Surprises and Discoveries

- (none yet)

## Decisions

- Two-row restricted card rather than the full eight-row set: the child
  resolve channel is a boolean, and widening it would change the subagent
  control protocol. Grant-persistence rows are a later, separate design.
- Resolution goes through `queue_inline_agent_action` (`approve <id>` /
  `deny <id>`) instead of calling `resolve_approval` directly, so the child
  card cannot diverge from the agent-view path and reuses its status messages.

## Completion Record

- Delivered: `src/app.rs` (ChildApprovalCard state + tests), `src/tui/render.rs`
  (card lines + pin-card fallback), `src/tui/input.rs` (key ownership and
  resolution + tests), `src/main.rs` (snapshot sync), `src/tui/render_tests.rs`
  (2 render tests), `src/tui/input_tests.rs` (5 input tests). Docs:
  `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
- Outcome: a parked subagent approval is a single-keypress card; the policy
  gate still prompts exactly as before.
- Not done (explicit non-goals): grant-persistence rows on the child card; any
  change to what prompts.
- Follow-ups worth queueing someday: live manual smoke of the card; consider a
  structured `ApprovalRequired` payload (tool + args) so the card can show the
  exact command and offer a grant-exact row.
