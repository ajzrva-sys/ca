# XAI-oauth-invalid-provider-stream — Keep Grok turns alive across benign stream and auth edges

Status: ACTIVE
Owner/session: cursor/xai-oauth-invalid-provider-stream-9903
Last updated: 2026-12-22

## Goal

An `xai-oauth` turn that has already streamed output must not stop with `Output interrupted (xai-oauth · invalid provider stream)` when the Responses stream uses documented xAI shapes, keepalive frames, unknown advisory events, or a recoverable OAuth/HTTP error.

## Non-Goals

- No permission, sandbox, approval, or `crates/ca-automation/src/self_improvement/harness.rs` changes.
- No live SuperGrok call in this environment.
- No oracle source copy.
- SSH multicommand batching is a separate user note and is not this plan.

## Evidence and Current Behavior

- Source: `src/turn_recovery.rs` `Category::Protocol` labels every unmatched `ProviderError` as `invalid provider stream`. The TUI prefixes `Output interrupted` once output has started (`src/main.rs`).
- Source: `OpenAiResponsesDecoder::translate` returns `Protocol("unsupported response stream event")` for any unknown `type` (`src/agent/provider.rs`). The same decoder JSON-parses every `data:` payload, so a trailing `data: [DONE]` is `MalformedData`.
- Source: xAI streaming docs (2026-12-16) show `response.completed` with `id`, `status`, and `usage`, and no `model`. `ResponsesMetadataState::terminal` requires `id`, `model`, and a request-id together, otherwise `Protocol("terminal provider response metadata is incomplete")`.
- Source: `open_provider_response` treats any 2xx as an SSE body. A 200 JSON/HTML error is decoded as a stream and becomes a protocol failure. `xai-oauth` has no 401 refresh; only the ChatGPT shim refreshes (`src/agent/client.rs`).
- Source: `/errors` stores a provider detail only for HTTP excerpts (`src/turn_recovery.rs` `record_error`).
- Inference: a 13-request Grok turn that already printed tokens matches a late protocol abort, not a pre-output 401 (that path says `Authentication rejected`).

## Scope

Allowed files:
- `src/agent/provider.rs`
- `src/agent/client.rs`
- `src/agent/client_tests.rs`
- `src/xai_oauth.rs`
- `src/turn_recovery.rs`
- `CONTINUITY.md`
- `NEXT_STEPS.md`
- this plan

Forbidden:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- user runtime config/session/token files

## Design and Invariants

- Keepalive comments, empty `data:` frames, `[DONE]`, `ping`, and unknown advisory Responses events are ignored.
- Documented xAI completed events may omit `model`; reuse lifecycle metadata. Incomplete optional metadata must not abort a finished turn.
- Unknown output-item types that are not function calls are skipped rather than aborting.
- A 2xx non-SSE body is classified from status/content-type/redacted excerpt, not as an invalid stream.
- `xai-oauth` refreshes the stored token on HTTP 401 once, then retries. Tokens never appear in errors or `/errors`.
- Truncated streams stay `PrematureEof` (`stream ended early`) and remain retryable when no output was committed.
- `/errors` records a bounded redacted protocol/HTTP diagnostic.

## Milestones

### M1 — Characterization
- Add focused tests for the xAI completed shape, `[DONE]`, unknown events, keepalives, split UTF-8, truncated streams, non-SSE 200 bodies, 401 refresh, and `/errors` redaction.
- Expected: new tests fail on the current decoder/client.

### M2 — Parser, classification, refresh, diagnostics
- Implement the decoder, HTTP, OAuth, and `/errors` changes.
- Expected: the new tests pass.

## Acceptance Criteria

- Named tests in Validation pass.
- Existing Responses/Chat Completions decoder tests still pass, except assertions that required unknown advisory events to abort.
- No token, refresh token, or API key appears in error strings under test.

## Validation

Focused:
- `cargo test --locked --offline --bin ca responses_decoder_ -- --test-threads=1` plus the new client/`turn_recovery` names
- `cargo fmt --all -- --check`
- `python3 scripts/check-change.py --selector <new tests>`

Completion:
- Report clippy separately if pre-existing failures remain.

Manual/visual:
- Live `xai-oauth` turn is blocked here (no user SuperGrok session).

## Progress

- [x] M1 characterization tests
- [x] M2 implementation
- [x] Validation recorded

## Decisions

- Decision: Ignore unknown Responses event types instead of aborting.
  Evidence: Anthropic decoder already ignores unknown events; xAI can add advisory types.
  Consequence: A future required event that carries unique tool identity could be missed until `response.completed` output is reconciled.

- Decision: Do not fail a completed turn solely because terminal metadata is incomplete.
  Evidence: xAI docs omit `model` on `response.completed`.
  Consequence: Usage may lack `response_metadata` when neither lifecycle nor terminal events named a model.

## Surprises and Discoveries

- Official xAI Responses streams have no `[DONE]` sentinel, but a gateway or SDK may still append one. The current decoder treats that as malformed JSON.

## Recovery and Rollback

Revert the branch commit. No session or credential files are written by this change except the existing owner-only xAI token file on a real 401 refresh.

## Completion Record

Changed files: `src/agent/provider.rs`, `src/agent/client.rs`, `src/agent/client_tests.rs`, `src/xai_oauth.rs`, `src/turn_recovery.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: focused `cargo test --bin ca` names passed; `cargo fmt --all -- --check` passed; `check-change.py` receipt `scratch/check-change/runs/20261222T033703Z-17016/report.json` failed at pre-existing pyramid `src/agent/subagent.rs` comments; clippy failed on pre-existing files listed in `CONTINUITY.md`
Artifacts: characterization failures recorded before the parser/client fix
Remaining risks: live SuperGrok stream not replayed in this environment
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`
