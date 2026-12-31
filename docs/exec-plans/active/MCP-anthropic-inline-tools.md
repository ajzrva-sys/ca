# MCP-anthropic-inline-tools — Keep Anthropic prompt cache across MCP tool changes

Status: ACTIVE
Owner/session: cloud agent
Last updated: 2026-12-31

## Goal

When Anthropic inline-tools mode is active, activating, changing, or removing an MCP tool mid-conversation leaves the top-level `tools` array unchanged and records the change as a mid-conversation `role: "system"` message, so the cached prompt prefix stays intact.

## Non-Goals

- Changing tool dispatch, permissions, approvals, sandboxing, or MCP manifest pinning.
- Editing `src/permission.rs`, sandbox code, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Applying inline tool changes on Chat Completions, OpenAI Responses, or Google Generate Content.
- Persisting the tool-change log in session history or saved transcripts.
- Merging the pull request.

## Evidence and Current Behavior

- MCP tools stay out of the prompt until `search_mcp_tools` inserts matches into `McpManagerInner.activated_tools` (`src/mcp.rs`), or a `tools/list_changed` refresh updates a server catalog.
- The next request resolves tools in `src/main.rs` (`prepare_attempt` around the `resolve_tools` call) and `src/tool_selection.rs`. The top-level `tools` array then changes.
- `anthropic_messages_request` (`src/agent/provider.rs`) hoists only leading `system`/`developer` messages, rejects any later `system` message, and `apply_auth` sends `anthropic-version` without an `anthropic-beta` header.
- `derive_prompt_cache_key` (`src/agent/client.rs`) hashes the full `tools` list.
- Headless dispatch admits a call only when the name is in `advertised_tool_names` built from the resolved `turn_tools`. TUI admission uses `active_tool_names` from the prepared request. `PreparedModelRequest.tools` therefore stays the current resolved set; only the Anthropic wire `tools` array stays on the epoch baseline.
- Anthropic documents mid-conversation tool changes behind `anthropic-beta: inline-tools-2026-09-15`, with `tool_addition` / `tool_removal` blocks in a `role: "system"` message. Placement requires a preceding `user` turn, a following `assistant` turn or end of `messages`, and never the first message.

## Scope

Allowed files:
- `src/config.rs`
- `src/request.rs`
- `src/anthropic_inline_tools.rs` (new)
- `src/agent/provider.rs`
- `src/agent/client.rs`
- `src/agent/client_tests.rs`
- `src/main.rs`
- `src/headless.rs`
- `src/service.rs`
- `src/role_run.rs`, `src/repository_automation.rs`, `src/harness_worker.rs` if a config field is threaded
- Harness docs: this plan, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/CONFIGURATION.md`, `docs/.INDEX.md`

Forbidden files/areas:
- `src/permission.rs`
- sandbox modules
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected:
- Process-only per-session, per-route tool epoch. Not written to config, sessions, or transcripts.

Interfaces and dependencies:
- `ModelProfile.anthropic_inline_tools`
- Anthropic Messages protocol and beta header `inline-tools-2026-09-15`
- Existing MCP activation and tool selection

## Design and Invariants

1. Capability is off unless the route is Anthropic Messages and either `ModelProfile.anthropic_inline_tools` is true, or the field is unset and the model is one of: `claude-fable-5-2`, `claude-mythos-5-2`, `claude-fable-5-1`, `claude-mythos-5-1`, `claude-fable-5`, `claude-mythos-5`, `claude-opus-5-6`, `claude-opus-5-5`, `claude-opus-5`, `claude-sonnet-5-6`, `claude-sonnet-5-5`, `claude-haiku-5-5`, `claude-opus-4-8`. Explicit `false` disables the mode. The beta header is sent only when the mode is active.
2. The first request of a session epoch records the ordered top-level `tools` list. Later MCP additions or schema/description changes keep that list and append a `tool_addition` with the full definition from `ca`'s registry. MCP disappearance records `tool_removal` by name. A built-in tool change, or the capability being off, sends the current full `tools` list and resets the epoch.
3. Compaction or pruning that rewrites history before an anchor folds recorded additions into a new top-level `tools` list and resets the epoch.
4. The change log lives on a request-only `PreparedModelRequest` field. Session history is not mutated.
5. `PreparedModelRequest.tools` remains the current resolved catalog so dispatch, repair, and `/context` accounting stay unchanged. The Anthropic serializer substitutes the epoch baseline on the wire.
6. Placement: the inserted system message follows a `user` turn, precedes an `assistant` turn or ends `messages`, never sits between `tool_use` and `tool_result`, is never first, and never follows a paused turn. If placement fails, move to the next valid position or fall back to the full `tools` list.
7. When inline mode is active, `effective_prompt_cache_plan` hashes the epoch top-level `tools`.
8. Tool definitions come only from the resolved registry catalog, never from tool output.

## Milestones

### M1 — Characterization
- Record current Anthropic serialization, cache-key hashing, and MCP activation behavior.
- Expected: existing Anthropic request bytes stay the baseline when the mode is off.

### M2 — Capability and epoch
- Add `ModelProfile.anthropic_inline_tools`.
- Maintain the per-session, per-route epoch and attach the request-only plan.

### M3 — Wire and cache key
- Serialize mid-conversation tool changes on Anthropic Messages.
- Send the beta header only when the mode is active.
- Hash epoch tools in the prompt-cache key.

### M4 — Validation
- Focused tests listed below.
- `cargo fmt --all -- --check`
- Focused `cargo test` for provider, client, prompt_cache, and mcp.

## Acceptance Criteria

- After `search_mcp_tools` activates an MCP tool, top-level `tools` matches the first request's `tools`, and one mid-conversation `role: "system"` message with `tool_addition` (`tool_definition`) follows the tool result.
- The beta header is sent only when enabled; when off, request bytes are identical to before.
- A changed MCP schema emits `tool_addition` with the new definition while keeping top-level `tools` unchanged.
- A removed activated MCP tool emits `tool_removal`.
- The inserted system message never lands between `tool_use` and `tool_result` and never first.
- A built-in tool change falls back to the full `tools` list.
- The cache key stays equal across an MCP activation in inline mode.
- Non-Anthropic protocols stay unchanged; compaction before an anchor resets cleanly.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca provider`
- `cargo test --locked --offline --bin ca client`
- `cargo test --locked --offline --bin ca prompt_cache`
- `cargo test --locked --offline --bin ca mcp`
- `cargo test --locked --offline --bin ca anthropic_inline`

Completion:
- `python3 scripts/check-change.py` with focused selectors when the pyramid stage allows it.

Manual/visual:
- Not applicable; this is protocol serialization.

Blocked checks:
- Live Anthropic cache-hit traffic is not available in this environment.

## Progress

- [x] Read current MCP, Anthropic, and prompt-cache paths.
- [x] Implement capability, epoch, serializer, cache key, and tests.
- [x] Run focused validation. PR against `main` is the remaining publication step.

## Decisions

- Decision: keep `PreparedModelRequest.tools` as the current resolved catalog and carry the epoch baseline on a request-only field.
  Evidence: headless and TUI dispatch admit calls from the advertised/prepared tool names.
  Consequence: wire `tools` can stay stable without changing approval or dispatch.

- Decision: apply the epoch in the provider client after harness and privacy preparation, and set the config override on the prepared request in the TUI request builder.
  Evidence: harness guidance and privacy projection can change the final message list that Anthropic serializes.
  Consequence: anchors match the serialized conversation.

## Surprises and Discoveries

- `canonical_tools` freezes a turn's advertised schemas until `search_tools` commits a discovery batch; MCP activation already re-resolves on the next continuation after `search_mcp_tools`.
- Anthropic is not a first-party `provider_contract` family, so `effective_model_profile` is often `None` and capability must key off protocol plus model id.

## Recovery and Rollback

Idempotence: applying the epoch twice on the same prepared request is a no-op once the request-only plan is present. The process epoch map can be rebuilt from later requests by starting a new epoch.

Recovery: revert the branch. No session or config migration is required. The installed `ca` binary is unchanged unless a later release install runs.

## Completion Record

Changed files: `src/anthropic_inline_tools.rs`, `src/config.rs`, `src/request.rs`, `src/agent/provider.rs`, `src/agent/client.rs`, `src/agent/client_tests.rs`, `src/main.rs`, `src/headless.rs`, `src/service.rs`, `src/role_run.rs`, `src/repository_automation.rs`, `src/harness_worker.rs`, `src/provider_contract.rs`, harness docs.
Commands and results: `cargo fmt --all -- --check` passed. `cargo test --locked --offline --bin ca anthropic_inline` passed (19). `cargo test --locked --offline --bin ca agent::provider` passed (74). `cargo test --locked --offline --bin ca agent::client` passed (108). `cargo test --locked --offline --bin ca prompt_cache` passed (26). `cargo test --locked --offline --bin ca mcp` passed (95, 3 ignored). `python3 scripts/check-pyramid.py` failed on pre-existing `src/agent/subagent.rs` (64/61) and `src/main.rs` (230/228) comment counts. `python3 scripts/check-change.py --selector anthropic_inline` receipt `scratch/check-change/runs/20261231T003149Z-13908/report.json` failed at that pyramid stage. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261231T003149Z-13908/report.json`
Remaining risks: live Anthropic cache-hit traffic was not run. Placement fallback sends the full `tools` list and still hashes the epoch tools for local cache accounting.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/CONFIGURATION.md`, `docs/.INDEX.md`.
