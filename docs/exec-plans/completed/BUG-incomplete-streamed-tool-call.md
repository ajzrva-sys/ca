# BUG-incomplete-streamed-tool-call — Fail closed on incomplete streamed tool calls

Status: COMPLETE
Owner/session: cloud agent
Last updated: 2027-01-01

## Goal

A provider stream that ends with a tool call missing id, name, or arguments, or with a streamed-tool finalize mismatch, ends the turn with `provider sent an incomplete tool call`, records that message in the transcript, runs no tool, and does not panic.

## Non-Goals

- Do not change approval, permission, sandbox, or `evaluate_harness`.
- Do not widen advertised tools or execute a partial call.
- Do not change session schema.

## Evidence and Current Behavior

- `src/main.rs` `finalize_streamed_tool_calls` fills a missing id or name with `unwrap_or_default`.
- Interactive `StreamMsg::Finish` then `expect`s the finalized result (`streaming tool calls were finalized above` / `repeated unavailable calls returned before completion`).
- `AssistantTurnAssembler::finish` already returns `ProviderError::UnresolvedToolCall` for missing id, name, or invalid arguments. Headless, service, and subagent copies fail the turn from that error and do not `expect`/`unwrap` the assembled calls. Their user-facing text is still the assembler detail, not the required sentence.
- Chat Completions can emit `ToolCallStart` with an empty name, or `ToolCallArg` with no id.

## Scope

Allowed files:

- `src/main.rs`, `src/agent/stream.rs`, `src/headless.rs`, `src/service.rs`, `src/agent/subagent.rs`
- `src/incomplete_tool_call_tests.rs`, `src/test.rs`, `src/test_tests.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `ARCHITECTURE.md`, this plan

Forbidden: `oracles/`, `reference/`, `src/permission.rs`, sandbox, `evaluate_harness`, approval loosening.

## Design and Invariants

- Incomplete streamed calls are a typed finalize error. Repeated unavailable tools stay a separate typed error.
- Interactive Finish never panics on finalize. Incomplete or mismatched finalize fails the turn before tool dispatch.
- `UnresolvedToolCall` on the interactive Error path uses the same sentence and transcript record.
- Headless, service, and subagent report the same sentence and do not execute the call.

## Milestones

### M1 — Failing tests
- Shared/TUI and headless streams with missing id, name, or arguments, plus a finalize mismatch.
- Validation: focused `cargo test --bin ca` selectors fail on current main.

### M2 — Typed fail-closed finalize
- Replace production `expect`/`unwrap` on the finalize path.
- Validation: those selectors pass; no tool runs.

## Acceptance Criteria

- No production panic on streamed tool finalize.
- Turn ends with `provider sent an incomplete tool call` in status/output and the transcript.
- No tool execution.

## Validation

Focused: `incomplete_tool_call`, `headless_incomplete_tool_call`.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`, `cargo test --locked --offline --bin ca`.
Manual/visual: not required.
Blocked checks: install/`codesign` if absent.

## Progress

- [x] Tests written for TUI/shared and headless incomplete streams
- [x] Typed fail-closed finalize
- [x] Completion checks

## Decisions

- Decision: Keep `ProviderError::UnresolvedToolCall` Display for assembler diagnostics; map it to the required sentence at turn-failure sites.
  Evidence: assembler tests match the variant, not the Display text.
  Consequence: `/errors` still stores the assembler detail.

## Surprises and Discoveries

- Interactive `forward_turn_attempt` uses `consume_stream`, so a scripted incomplete call usually arrives as `StreamMsg::Error` rather than `StreamMsg::Finish`. Finish still had to fail closed because `handle_stream_delta` can accumulate a partial call independently of the assembler.
- A dedicated pre-fix test run on `daa47b3` was not captured; the production panic and `unwrap_or_default` fill were confirmed by reading `main` before the change.

## Recovery and Rollback

Revert the branch commit. No session or config mutation.

## Completion Record

Changed files: `src/main.rs`, `src/agent/stream.rs`, `src/headless.rs`, `src/service.rs`, `src/agent/subagent.rs`, `src/incomplete_tool_call_tests.rs`, `src/test.rs`, `src/test_tests.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `ARCHITECTURE.md`, this plan.
Commands and results:
- `cargo build --locked --offline --bin ca` finished.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- Focused `cargo test --locked --offline --bin ca incomplete_tool_call` finished 6 passed.
- `repeated_unavailable_tool_call_fails_closed` and `provider_failure_preserves_partial_text_without_unresolved_tools` passed.
- `cargo test --locked --offline --bin ca` finished 5006 passed, 0 failed, 44 ignored.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
