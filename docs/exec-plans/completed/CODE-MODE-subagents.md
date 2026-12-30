# CODE-MODE-subagents — Reach spawn tools through code mode

Status: COMPLETE
Owner/session: cursor/code-mode-subagents-09e9
Last updated: 2026-12-28

## Goal

Keep `spawn_agent` and `spawn_agent_batch` registered and executable, but leave their schemas out of the default Main prompt. The parent model reaches those tools through `execute_code` `ca_tool` calls that still use the existing manager, permission, approval, depth, budget, and cancellation path.

## Non-Goals

- A second executor or self-improvement runtime.
- Changing eager catalogs or explicit `--tools` replacement lists.
- Advertising spawn schemas again after `search_tools` on a Main catalog.
- Letting a script raise an approval card or skip a Deny/Ask rule.
- Nested child spawn advertisement: a Subagent catalog that was granted `spawn_agent` and has no `task` tool still advertises that grant.

## Evidence and Current Behavior

- `[agent] tool_discovery` defaults to `"thin"`. `THIN` includes `spawn_agent`. Lazy `CORE` includes `spawn_agent` and `spawn_agent_batch`. `execute_code` is deferred.
- Unadvertised model tool calls are rejected. `execute_code` stubs call `execute_from_script`, which returns `agent manager context is unavailable` for spawn tools.
- Parent spawn admission lives in `execute_manager_tool_with_provenance`. Depth, budget, and grant checks stay there.
- Script stubs currently refuse any call that `tool_needs_approval` classifies as needing a prompt. Default approval is AutoReview.

## Scope

Allowed files:
- `src/tool_discovery.rs`, `src/execute_code.rs`, `src/agent/registry.rs`, `src/agent/subagent.rs`
- `src/main.rs`, `src/headless.rs`, `src/proactive_delegation.rs`
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `docs/INTER_PROVIDER_DELEGATION.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan
- tests that assumed spawn tools were always advertised

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- session format, approval-mode defaults, sandbox policy

Runtime state affected: none. No config or session writes.

## Design and Invariants

- Main catalogs (`task` authorized) omit spawn schemas from thin/lazy advertisement and from `search_tools`.
- `execute_code` is on `THIN` and `CORE` so code mode is reachable without a discovery round trip.
- Eager mode and exact replacement lists still send the authorized catalog as given.
- A script spawn uses the bound `AgentManager` and the same broker Deny/Ask/Allowlist rules. A call that needs a prompt returns an error to the script.
- Host-owned proactive exploration still sees authorized `spawn_agent` even when that schema is not advertised.

## Milestones

### M1 — Characterization
- Tests that default thin/lazy catalogs omit spawn schemas and keep `execute_code`.

### M2 — Code-mode dispatch
- Bind manager and policy into `execute_code`. Script spawn uses manager admission.

### M3 — Compatibility
- Update guidance, docs, and tests that called `spawn_agent` as a default advertised tool.

## Acceptance Criteria

- Default thin and lazy Main advertisements exclude `spawn_agent` and `spawn_agent_batch` and include `execute_code`.
- `search_tools` on a Main catalog does not activate those spawn schemas.
- A code-mode `spawn_agent` call admits a child through the manager.
- Deny and Allowlist Ask rules still block that script spawn and admit no child.
- Eager and explicit replacement lists still advertise spawn tools when authorized.
- `cargo fmt --all -- --check` passes.

## Validation

Focused:
- `python3 scripts/check-change.py --selector spawn_tools_stay_out_of_the_default_core_prompt --selector code_mode_spawn_agent_uses_manager_admission_and_keeps_approval_rules --selector tool_discovery --selector execute_code`

Completion:
- `cargo fmt --all -- --check`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` (record pre-existing failures)

Manual/visual: not required.

Blocked checks: record if `check-pyramid.py` fails on pre-existing comment ceilings.

## Progress

- [x] M1 characterization tests
- [x] M2 code-mode dispatch
- [x] M3 compatibility and docs

## Decisions

- Decision: Hide spawn schemas only on catalogs that also authorize `task`.
  Evidence: Main includes `task`; a granted Subagent catalog does not.
  Consequence: Nested child spawn stays a direct advertised tool when the parent granted it.

- Decision: Put `execute_code` on the always-on thin and lazy sets.
  Evidence: spawn schemas leave those sets; code mode is otherwise deferred.
  Consequence: The default prompt gains the small `execute_code` schema and drops the larger spawn schemas.

## Surprises and Discoveries

- `execute_code` currently cannot spawn: manager tools are not on the generic script handler.
- Headless FakeBackend tests that emit `spawn_agent` on the default thin catalog need eager discovery or a code-mode call.

## Recovery and Rollback

Revert the branch. No runtime config or session files change. Eager mode remains the compatibility catalog.

## Completion Record

Changed files: `src/tool_discovery.rs`, `src/execute_code.rs`, `src/agent/registry.rs`, `src/agent/subagent.rs`, `src/main.rs`, `src/headless.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `docs/INTER_PROVIDER_DELEGATION.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: focused tests listed in `CONTINUITY.md` passed; `cargo fmt --all -- --check` passed; `check-change.py` failed on pre-existing pyramid ceilings; Clippy failed on pre-existing findings; release build finished
Artifacts: `scratch/check-change/runs/20261228T134432Z-18556/report.json`
Remaining risks: a default thin model must call `execute_code` to spawn; Allowlist still returns an approval error to the script; `./scripts/verify.sh` was not run
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`
