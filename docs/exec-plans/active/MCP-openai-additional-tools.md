# MCP-openai-additional-tools — Keep OpenAI prompt cache across MCP tool additions

Status: ACTIVE
Owner/session: cloud agent
Last updated: 2026-12-31

## Goal

When GPT-5.4 or later uses the OpenAI Responses protocol, activating an MCP tool mid-conversation leaves the top-level `tools` array unchanged and appends an `additional_tools` input item, so the cached prompt prefix stays intact. Providers that cannot add tools this way keep the current full `tools` rewrite.

## Non-Goals

- Changing tool dispatch, permissions, approvals, sandboxing, or MCP manifest pinning.
- Editing `src/permission.rs`, sandbox code, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Applying `additional_tools` on Chat Completions, Google Generate Content, xAI, or Anthropic Messages.
- Redefining or removing a tool that was already in the epoch top-level `tools` list without a full rewrite.
- Persisting the tool-change log in session history or saved transcripts.
- Merging the pull request.

## Evidence and Current Behavior

- Anthropic Messages already keeps the epoch `tools` prefix and records mid-conversation `tool_addition` / `tool_removal` (`src/anthropic_inline_tools.rs`).
- OpenAI Responses currently serializes `request.tools` on every request (`openai_responses_request` in `src/agent/provider.rs`). An MCP activation therefore rewrites the cached prefix.
- OpenAI documents `additional_tools` input items for GPT-5.4 and later: `{"type":"additional_tools","role":"developer","tools":[...]}`. Tools become available only after that item. Replay the item at the same position on later requests.
- oh-my-pi v19.9.1 records the same split: Claude can take a mid-conversation schema change; GPT-5.4 and later can take a newly added tool without invalidating the cached prefix.
- `PreparedModelRequest.tools` stays the current resolved catalog, so dispatch, repair, `/context` accounting, and MCP pinning stay on the live set.
- Drifted MCP manifests stay out of the resolved catalog until `/mcp trust-manifest`.

## Scope

Allowed files:
- `src/config.rs`
- `src/request.rs`
- `src/anthropic_inline_tools.rs`
- `src/agent/provider.rs`
- `src/agent/client.rs`
- `src/agent/client_tests.rs`
- `src/main.rs`
- `src/headless.rs`
- `src/service.rs`
- `src/role_run.rs`, `src/repository_automation.rs`, `src/harness_worker.rs` if a config field is threaded
- `src/provider_contract.rs`
- Harness docs: this plan, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/CONFIGURATION.md`, `docs/.INDEX.md`

Forbidden files/areas:
- `src/permission.rs`
- sandbox modules
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected:
- Process-only per-session, per-route tool epoch. Not written to config, sessions, or transcripts.

Interfaces and dependencies:
- `ModelProfile.openai_additional_tools`
- OpenAI Responses `additional_tools` input items
- Existing MCP activation, tool selection, and manifest pinning

## Design and Invariants

1. Capability is off unless the route is OpenAI Responses and either `ModelProfile.openai_additional_tools` is true, or the field is unset and the model id is GPT-5.4 or later (`gpt-5.4`, `gpt-5.6-sol`, `gpt-6.3-astra`, and the same family with suffixes). Explicit `false` disables the mode. xAI Responses stays off.
2. The first request of a session epoch records the ordered top-level `tools` list. Later MCP additions keep that list and append an `additional_tools` item with the full definition from `ca`'s registry.
3. An MCP removal, a schema or description change of a tool that was in the epoch top-level list, or a built-in tool change sends the current full `tools` list and resets the epoch.
4. A schema or description change of a tool that was added earlier in the same epoch appends another `additional_tools` item with the new definition.
5. Compaction or pruning that rewrites history before an anchor folds recorded additions into a new top-level `tools` list and resets the epoch.
6. The change log lives on a request-only `PreparedModelRequest` field. Session history is not mutated.
7. `PreparedModelRequest.tools` remains the current resolved catalog so dispatch, repair, and `/context` accounting stay unchanged. The Responses serializer substitutes the epoch baseline on the wire.
8. Placement: the `additional_tools` item is inserted at the mapped Responses `input` index for the recorded chat-message anchor. Replay keeps that position. If placement fails, fall back to the full `tools` list.
9. When the mode is active, `effective_prompt_cache_plan` hashes the epoch top-level `tools`.
10. Tool definitions come only from the resolved registry catalog, never from tool output. Drifted or unpinned MCP tools never enter that catalog.

## Milestones

### M1 — Characterization
- Record current Responses serialization, cache-key hashing, and MCP activation behavior.
- Expected: existing Responses request bytes stay the baseline when the mode is off.

### M2 — Capability and epoch
- Add `ModelProfile.openai_additional_tools`.
- Maintain the per-session, per-route epoch and attach the request-only plan.

### M3 — Wire and cache key
- Serialize `additional_tools` on OpenAI Responses.
- Hash epoch tools in the prompt-cache key.

### M4 — Validation
- Focused tests listed below.
- `cargo fmt --all -- --check`
- Focused `cargo test` for provider, client, prompt_cache, and mcp.

## Acceptance Criteria

- After `search_mcp_tools` activates an MCP tool, top-level `tools` matches the first request's `tools`, and one `additional_tools` item with the new definition follows the tool result.
- When the mode is off, request bytes are identical to before.
- A newly added tool remains in `PreparedModelRequest.tools` so dispatch can admit the call.
- A changed MCP schema that was already in the epoch top-level list falls back to the full `tools` list.
- A removed activated MCP tool falls back to the full `tools` list.
- A built-in tool change falls back to the full `tools` list.
- The cache key stays equal across an MCP activation in this mode.
- Chat Completions, Google, Anthropic, xAI, and GPT models before 5.4 stay on the current full-rewrite path.
- Compaction before an anchor resets cleanly.
- Drifted MCP manifests still block calls until `/mcp trust-manifest`.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca openai_additional`
- `cargo test --locked --offline --bin ca anthropic_inline`
- `cargo test --locked --offline --bin ca agent::provider`
- `cargo test --locked --offline --bin ca agent::client`
- `cargo test --locked --offline --bin ca prompt_cache`
- `cargo test --locked --offline --bin ca mcp`

Completion:
- `python3 scripts/check-change.py` with focused selectors when the pyramid stage allows it.
- `cargo build --locked --offline --bin ca`
- `./scripts/verify.sh` if feasible.

Manual/visual:
- Not applicable; this is protocol serialization.

Blocked checks:
- Live OpenAI cache-hit traffic is not available in this environment.

## Progress

- [x] Read current MCP, Responses, Anthropic inline-tools, and prompt-cache paths.
- [x] Implement capability, epoch, serializer, cache key, and tests.
- [x] Run focused validation. PR against `main` is the remaining publication step.

## Decisions

- Decision: keep `PreparedModelRequest.tools` as the current resolved catalog and carry the epoch baseline on the existing request-only plan.
  Evidence: headless and TUI dispatch admit calls from the advertised/prepared tool names.
  Consequence: wire `tools` can stay stable without changing approval or dispatch.

- Decision: GPT-5.4+ keeps the prefix only for newly added tools. Removals and baseline schema changes rewrite `tools`.
  Evidence: OpenAI documents `additional_tools` as an addition mechanism. oh-my-pi v19.9.1 likewise limits GPT cache preservation to tools added mid-conversation.
  Consequence: those unsupported deltas use the current full-rewrite fallback.

## Surprises and Discoveries

- Anthropic inline tools already landed. This plan extends the same epoch to OpenAI Responses additions.

## Recovery and Rollback

Idempotence: applying the epoch twice on the same prepared request is a no-op once the request-only plan is present. The process epoch map can be rebuilt from later requests by starting a new epoch.

Recovery: revert the branch. No session or config migration is required. The installed `ca` binary is unchanged unless a later release install runs.

## Completion Record

Changed files: `src/anthropic_inline_tools.rs`, `src/agent/provider.rs`, `src/agent/client_tests.rs`, `src/config.rs`, `src/request.rs`, `src/main.rs`, `src/headless.rs`, `src/service.rs`, `src/role_run.rs`, `src/repository_automation.rs`, `src/harness_worker.rs`, `src/provider_contract.rs`, harness docs.
Commands and results: `cargo fmt --all -- --check` passed. `cargo test --locked --offline --bin ca openai_additional` passed (13). `anthropic_inline` passed (25). `agent::provider` passed (79). `agent::client` passed (109). `prompt_cache` passed (26). `mcp` passed (108, 3 ignored). `cargo build --locked --offline --bin ca` finished. `python3 scripts/check-pyramid.py` failed on pre-existing `src/agent/subagent.rs` (64/61) and `src/main.rs` (230/228) comment counts. `python3 scripts/check-change.py --selector openai_additional` receipt `scratch/check-change/runs/20261231T134248Z-17768/report.json` failed at that pyramid stage. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files. `./scripts/verify.sh` receipt `scratch/verify/20261231T134316Z-17785/report.json` failed on those pre-existing pyramid and lint findings, SIGKILL during the full test-matrix compile, and a runtime prompt timeout.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261231T134248Z-17768/report.json`, `scratch/verify/20261231T134316Z-17785/report.json`
Remaining risks: live OpenAI cache-hit traffic was not run. GPT-5.4+ still rewrites `tools` on MCP removal or a baseline schema change.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/CONFIGURATION.md`, `docs/.INDEX.md`.
