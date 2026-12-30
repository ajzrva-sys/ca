# EVAL-failed-session-offline-replay — Failed-session offline regression replay

Status: COMPLETE
Owner/session: cursor/failed-session-offline-replay-54e0
Last updated: 2026-12-30

## Goal

Export a failed session's recorded model replies and expected outbound request sequence into an offline fixture that `src/eval_matrix.rs` can replay without network or live model calls, and fail with the first diverged request field and turn/step.

## Non-Goals

- A second executor, self-improvement runtime, or live provider call during replay.
- Changing the default session model, approval path, or harness promotion.
- Desktop control or system-wide capture.
- Copying PromptParity source.

## Evidence and Current Behavior

- `src/eval_matrix.rs` loads frozen harness cases for the offline eval matrix. `crates/ca-automation/src/self_improvement/eval_matrix.rs` already replays trial measurements from `ca.eval-matrix-replay.v1`. That replay does not reconstruct model requests.
- `SessionV4` stores conversation `messages`, provider, model, and `transcript_annotations` with `TranscriptTurnOutcome::{Completed,Failed,Cancelled}`. It does not store outbound provider bodies.
- `append_provider_messages` (`src/agent/client.rs`) turns session messages into `ChatMessage`s, including tool results stored on assistant `tool_calls`.
- `PreparedModelRequest::new` (`src/request.rs`) is the typed outbound request. `ChatMessage` serializes role, content, tool calls, and tool-call ids. `ModelContent` serializes text or image metadata, not timestamps.
- Provider traces (`src/provider_trace.rs`) are default-off and already redact authorization, API keys, and secret-shaped JSON. Request snapshots in `src/request.rs` are process-only.
- Session files on disk are bundles. Portable export is `ca.session-export.v1`. Capture accepts a `SessionV4` JSON object or a bundle object with a `session` field.

## Scope

Allowed files:
- `src/eval_matrix.rs`
- `src/main.rs` (CLI dispatch only)
- `docs/exec-plans/active/EVAL-failed-session-offline-replay.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `crates/ca-automation/src/self_improvement/harness.rs`
- permission, approval, sandbox, and session-format writers
- user runtime config and saved sessions

Runtime state affected: none during replay. Export writes only the caller-chosen fixture path.

Interfaces and dependencies:
- Schema `ca.failed-session-regression.v1`
- CLI `ca eval-matrix export --session-file <path> --out <path>`
- CLI `ca eval-matrix replay --fixture <path>`

## Design and Invariants

- Capture walks a failed session, rebuilds each outbound request from the conversation prefix with `messages_for_request`, `append_provider_messages`, and `PreparedModelRequest::new`, and records the assistant reply plus later tool results.
- Replay feeds recorded replies and tool results back in order, rebuilds each request, and compares the canonical JSON.
- Canonicalization drops volatile keys (`timestamp`, `created_at`, `updated_at`, `recorded_at`, `request_id`, `x-request-id`, `prompt_cache_key`) and redacts secret-shaped headers and fields before write or compare.
- The first mismatch names turn, step, field path, and a short expected/actual diff.
- Replay never opens a network connection or calls a live model.
- Existing frozen-suite eval-matrix behavior stays unchanged.

## Milestones

### M1 — Capture and export
- Failed-session fixture capture, redaction, and volatile-field stripping.
- Focused tests for export and redaction.

### M2 — Offline replay
- Deterministic reply feed and request comparison.
- Focused tests for a clean pass and a changed-field failure that names the first field and step.

### M3 — CLI and harness
- `ca eval-matrix export|replay` dispatch.
- Existing `eval_matrix` tests still pass.

## Acceptance Criteria

- Capture writes a redacted fixture with recorded requests and replies.
- Clean offline replay passes with no network.
- A changed request field fails and reports the first turn, step, and field.
- Volatile fields and secrets do not cause a false mismatch or leak into the fixture.
- Existing `eval_matrix` tests pass.
- `cargo fmt --all -- --check` passes.

## Validation

Focused:
- `cargo test --locked --offline --bin ca eval_matrix`
- `cargo fmt --all -- --check`

Completion:
- `cargo build --locked --offline --bin ca`

Manual/visual:
- None. This is offline CLI and library behavior.

Blocked checks:
- Record any host limitation after the commands run.

## Progress

- [x] M1 capture and export
- [x] M2 offline replay
- [x] M3 CLI and harness

## Decisions

- Decision: Rebuild requests from session conversation rather than requiring a provider trace.
  Evidence: traces are default-off; sessions already store replies and tool results.
  Consequence: replay checks request construction from recorded conversation, not the original wire bytes.

- Decision: Keep capture and replay in `src/eval_matrix.rs`.
  Evidence: the task names that module as the offline suite runner.
  Consequence: frozen-suite loading stays in the same file.

## Surprises and Discoveries

- Sessions do not persist outbound request bodies. Capture reconstructs them from the same projection used to build provider messages.

## Recovery and Rollback

Idempotence: export overwrites only the caller-chosen fixture path. Replay is read-only.
Recovery: revert the branch commits. No session or config migration.

## Completion Record

Changed files: `src/eval_matrix.rs`, `src/main.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, this plan.
Commands and results: `cargo test --locked --offline --bin ca eval_matrix` 11 passed. `cargo test --locked --offline -p ca-automation eval_matrix` 7 passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` failed on pre-existing comment ceilings. `cargo build --locked --offline --release --bin ca` finished. `./scripts/verify.sh` was not run.
Artifacts (receipt paths, logs): none.
Remaining risks: capture reconstructs requests from session conversation; it does not recover original provider wire bytes or default-off traces. Tool schemas are empty unless the caller supplies them.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, INDEX.
