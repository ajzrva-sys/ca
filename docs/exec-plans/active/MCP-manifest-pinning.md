# MCP-manifest-pinning — SHA-256 pin of advertised MCP tool manifests

Status: ACTIVE
Owner/session: cursor/mcp-manifest-pinning-d134
Last updated: 2026-12-23

## Goal

ca stores a deterministic SHA-256 pin of each trusted MCP server's advertised tool manifest and refuses calls after that manifest drifts until a human re-approves the new hash.

## Non-Goals

- No second executor or self-improvement runtime.
- No change to the session model.
- No automatic re-trust of a drifted manifest.
- No desktop, system-wide, or oracle changes.
- Resource metadata is not part of this pin. The synthetic `read_resource` helper stays derived from the live resource list.

## Evidence and Current Behavior

- `src/mcp.rs` `McpManager::load_with_oauth_dependencies` hashes the bytes of `<workspace>/.ca/mcp.toml` and matches `ProjectMcpTrust { workspace, sha256, network }`.
- User-configured servers start `trusted: true`. Project servers stay `Untrusted` until `/mcp trust-project`.
- After start, `start_server` and `refresh` map `tools/list` into `RemoteTool` values and publish them. `notifications/tools/list_changed` currently refreshes the live catalog with no pin check.
- `serde_json` in this tree uses `preserve_order`, so object key order follows the server unless a boundary sorts keys. `crate::json_compat::sorted_value` already does that sort.
- `/mcp` is a human slash command. The model cannot run it.

## Scope

Allowed files:
- `src/mcp.rs`, `src/mcp_manifest.rs`, `src/config.rs`, `src/main.rs`
- `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`
- `src/service.rs` if the service MCP manager needs the profile config path
- focused tests in those modules
- `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`
- this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- session schema, approval-mode weakening, new executors

Runtime state affected:
- Profile `config.toml` gains `mcp.pinned_manifests` after the first successful discovery of a trusted server, and after an explicit `/mcp trust-manifest`.
- Bare profile keeps the pin in process memory only.

Interfaces and dependencies:
- Existing `ProjectMcpTrust` remains the project-config trust record.
- New human command: `/mcp trust-manifest <server> <sha256>`.

## Design and Invariants

Canonical manifest:
- Include advertised tool name, description, and input schema.
- Sort tools by name.
- Recursively sort object keys.
- Serialize compact JSON and hash those bytes with SHA-256.

Lifecycle:
1. Project-config trust and network grants stay unchanged.
2. First successful `tools/list` of a trusted server stores the pin. That first pin is not a re-approval of drift.
3. A later list whose hash differs marks the server drifted, keeps the old pin, surfaces added, removed, and modified tools, and refuses model and host tool calls.
4. `/mcp trust-manifest <server> <sha256>` replaces the pin only when the live hash equals the supplied hash.
5. The model cannot approve drift. AutoReview and RunEverything do not apply.

## Milestones

### M1 — Canonical hash and pin store
- Add `src/mcp_manifest.rs` and `mcp.pinned_manifests`.
- Tests: key order and whitespace do not change the hash; a description or schema change does.

### M2 — First pin, drift, re-approval
- Pin on first discovery. Detect drift on later connect and on `tools/list` refresh.
- Block calls until `/mcp trust-manifest`.
- Tests: first-pin storage, added/removed/modified drift, re-approval.

### M3 — Docs and focused checks
- Update command help, user docs, and harness notes.
- Run focused tests, format, and the repo change checker.

## Acceptance Criteria

- Equivalent manifests with different key order hash identically.
- First connection of a trusted server stores one pin and allows calls.
- A later added, removed, or modified tool description or schema is reported and calls fail.
- Re-approval with the live hash restores calls. A wrong hash does not.
- Existing project-config hash trust still fails closed.

## Validation

Focused:
- `python3 scripts/check-change.py` with the new test selectors
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca mcp`

Completion:
- Existing MCP tests, including the two list-changed cases updated for drift
- `./scripts/verify.sh` only if the focused path is insufficient

Manual/visual:
- `/mcp` drift text is covered by `status_text` assertions. A live TUI session is not required for this pin.

Blocked checks:
- Record host Clippy or pyramid failures that already exist on `main`.

## Progress

- [x] Current trust path inspected
- [x] Canonical hash and pin store
- [x] Drift detection and human re-approval
- [x] Focused tests and docs

## Decisions

- Decision: Pin advertised tools, not the project config file and not the synthetic resource helper.
  Evidence: The user asked for live tool names, descriptions, and input schemas. Config hashing already exists.
  Consequence: A config-file change still uses `ProjectMcpTrust`. A live tool-list change uses the new pin.

- Decision: First pin is stored after the server is already trusted. Drift never auto-updates the pin.
  Evidence: User-configured servers are trusted by profile config. Project servers already need `/mcp trust-project`. The user required explicit re-approval after drift.
  Consequence: Existing first-call tests keep working. A later list change stops calls.

- Decision: Re-approval requires the live SHA-256.
  Evidence: `/direnv confirm <sha256>` already binds a human confirmation to an exact digest.
  Consequence: `/mcp trust-manifest <server>` without the hash only reprints the drift.

## Surprises and Discoveries

- The fake stdio fixture adds a `refreshed` tool after `echo` and currently expects the next catalog to expose it. Those tests must re-approve or assert drift.

## Recovery and Rollback

Idempotence: hashing and pin comparison are pure. Writing the same pin twice leaves one record per server identity.
Recovery: revert this branch. Old configs without `pinned_manifests` still load. Removing the new table returns to config-file trust only.

## Completion Record

Changed files: `src/mcp.rs`, `src/mcp_manifest.rs`, `src/config.rs`, `src/main.rs`, `src/service.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, docs, this plan
Commands and results: focused `mcp` tests 78 passed, 3 ignored; `cargo fmt --all -- --check` passed. Pyramid and strict Clippy still fail on pre-existing findings outside this diff.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261223T133722Z-16900/report.json` failed at pyramid on pre-existing comment ceilings
Remaining risks: first pin is trust-on-first-use after the server is already trusted. Resource lists are not pinned. Headless re-approval still needs a later `/mcp` equivalent if a headless command path is added.
Harness updates: CONTINUITY, NEXT_STEPS, INDEX, USER_GUIDE, CONFIGURATION
