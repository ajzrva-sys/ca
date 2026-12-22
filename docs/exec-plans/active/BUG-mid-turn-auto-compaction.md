# BUG-mid-turn-auto-compaction — Mid-turn compaction and token formatting

Status: ACTIVE
Owner/session: cursor/mid-turn-auto-compaction-f8c7
Last updated: 2026-12-22

## Goal

A long tool loop compacting against the same `ContextBreakdown` total the footer uses, staying at or under the route window before the next continuation request, and displaying session totals of 1,000,000 tokens or more with an `M` suffix.

## Non-Goals

- Approval, sandbox, permission, or `crates/ca-automation/src/self_improvement/harness.rs` changes.
- Oracle or reference edits.
- Changing `route_cache_from_state` request-admission errors for `used > window`.
- Installing `ca` on this host.

## Evidence and Current Behavior

- Footer occupancy uses `current_context_breakdown` (`src/main.rs` `current_context_breakdown`, `src/context.rs` `ContextBreakdown::new_with_estimator`), which counts thinking, `response_items`, tool arguments, tool schemas, and attachments.
- Mid-turn continuation in `start_llm_turn` and fallback `compact_tool_continuation` measure `message.content.len() / 4` only.
- `start_context_checkpoint` calls `route_checkpoint_decision`, which returns `"checkpoint exceeds the effective route"` when `used > window`. Automatic compaction then refuses at the point it is most needed.
- `accept_ready_context_checkpoint` stores a ready checkpoint as pending while a turn is active. `activate_pending_checkpoint_between_turns` waits until the turn ends.
- If `covered` is true because the active checkpoint already covers the last completed assistant boundary, same-turn tool-result growth is not compacted.
- `StatusField::Tokens` prints `{:.1}k` for every total `>= 1_000`, so `98_985_000` becomes `98985.0k tokens`.
- Existing test `checkpoint_prepares_a_typed_request_before_provider_io` expects automatic checkpoint start to return `None` after a stale breakdown of 1,000 on a 100-token window. Refresh recomputes conversation from the short fixture messages, so that assertion is about the refreshed total, not the overflow refuse path. `effective_route_cache_cases_hold` still expects `route_cache_from_state(..., window + 1, ...)` to error.

## Scope

Allowed files:
- `src/main.rs`
- `src/context.rs`
- `src/parity_backend.rs`
- `src/tui/render.rs`
- `src/tui/render_tests.rs`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- `docs/exec-plans/active/BUG-mid-turn-auto-compaction.md`

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- Runtime config and session state

Runtime state affected: none. Tests use disposable `AppState`.

Interfaces and dependencies: `ContextBreakdown.total`, `context_limits`, `start_context_checkpoint`, `compact_tool_continuation`, `continuation_keep_index`, `StatusField::Tokens`.

## Design and Invariants

- Mid-turn over-threshold checks use `current_context_breakdown(...).total` against `context_limits(...).1` and `.0`.
- Automatic checkpoint start does not refuse solely because `used > window`. It summarizes the largest completed prefix whose estimated tokens fit the route budget, keeping the recent tail. If no such prefix exists, the caller runs deterministic local compaction.
- A pending checkpoint applies at the next tool-continuation boundary when context is over threshold. `commit_compacted_prefix` still refuses to split a tool result from its call.
- Right before a continuation request, if occupancy is still at or above the window, local compaction drops older completed exchanges and keeps the active user prompt plus the latest tool-call/result pair.
- `continuation_keep_index` walks back across consecutive tool results so a parallel result batch is not orphaned.
- Approvals stay on the existing path. Tool-call/tool-result pairing stays valid.
- Token totals: `< 1_000` unchanged, `1_000..999_999` keep `{:.1}k`, `>= 1_000_000` use `{:.1}M`, `>= 1_000_000_000` use `{:.1}B`.

## Milestones

### M1 — Characterization tests
- Add focused tests for breakdown-vs-chars measurement, overflow compaction with pairing, same-turn growth past a covered boundary, and token formatting.
- Expected: tests fail on current `main` behavior.

### M2 — Measurement, overflow, mid-turn apply, formatter
- Unify measurement, fit overflow prefixes, apply ready checkpoints at continuation, guard pre-request overflow, format `M`/`B`.
- Expected: new tests pass; existing `context`, `context_pruning`, `compact`, `checkpoint`, and `render` tests pass.

## Acceptance Criteria

- Mid-turn continuation compacting triggers when `ContextBreakdown.total` exceeds the threshold even if raw `content.chars()/4` does not.
- Occupancy of 710K/500K compacting does not deadlock; result stays under the window and tool pairs stay intact.
- Same-turn growth past a covered checkpoint boundary still compacting when over window.
- `98_985_000` renders as `99.0M tokens`; values under 1,000 and in the `k` range stay unchanged.
- No approval auto-grant. No orphan tool results.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca context -- --test-threads=1` plus `compact`, `checkpoint`, `render`, `context_pruning`, and the new test names.

Completion:
- One `python3 scripts/check-change.py` with those selectors if the pyramid stage can run. Record pre-existing failures separately.

Manual/visual: not required beyond the statusline render assertion.

Blocked checks: live `grok-4.7` 710K session; this host has no provider credentials for that replay.

## Progress

- [x] Inspected `main` at `2c22d27` and confirmed the four cited causes.
- [x] Characterization tests
- [x] Implementation
- [x] Focused validation
- [ ] Harness updates and PR

## Decisions

- Decision: Keep `route_checkpoint_decision` refusing `used > window` for the test-only request cache helper. Automatic compaction no longer treats that error as a reason to skip shrinking.
  Evidence: `effective_route_cache_cases_hold` asserts the helper errors at `window + 1`. Sending an oversized continuation is still invalid; compaction is the recovery.
  Consequence: Request admission stays strict. Compaction fits a prefix or falls back locally.

- Decision: Apply a ready checkpoint at continuation by committing the compacted prefix when the boundary is safe, matching the existing held-summary path.
  Evidence: Held `CheckpointReady` already uses `commit_compacted_prefix`.
  Consequence: Canonical history shrinks before the next sample. Pairing checks stay in `commit_compacted_prefix`.

## Surprises and Discoveries

- `continuation_keep_index` can keep a trailing tool result whose matching call was compacted away when several tool results follow one call. The overflow path must keep the active user prompt as well.

## Recovery and Rollback

Idempotence: tests and source edits can be repeated. Do not rebuild or install `ca` on this host.
Recovery: revert the feature branch. `main` stays at `2c22d27` until a later merge the user requests.

## Completion Record

Changed files: `src/main.rs`, `src/context.rs`, `src/parity_backend.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: focused tests named in Continuity passed; `cargo fmt --all -- --check` passed; pyramid and clippy failed on pre-existing findings.
Artifacts (receipt paths, logs): local cargo test output from this session.
Remaining risks: a single latest tool result larger than the window cannot be dropped; live 710K `grok-4.7` replay was not run.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`.
