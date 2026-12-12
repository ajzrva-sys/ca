# AGT-274 — Opt-in cheap or local subtask route

Status: ACTIVE
Owner/session: cheap-local subtask route
Last updated: 2026-12-12

## Goal

A focused child can use an opted-in cheap or local model, including the managed GGUF server when it is running, and the TUI shows that provider/model on the child row and the token and cost split by route. The session model stays the default.

## Non-Goals

- A second executor. The existing child path carries the chosen `AgentRoute`.
- A live claim that the cheaper model matches session quality.
- Silent downgrade of a hard task.
- Restarting AGT-271. That plan stays closed.

## Evidence and Current Behavior

- `select_subtask_route` did not exist. Child routes were an explicit `AgentRoute`, an explicit complexity request, or the session or fixed delegation route.
- `AgentSnapshot` already stores `provider` and `model`. Activity rows drew the model only.
- `render_report` listed requests and did not group tokens or cost by route.
- `activate_local_run` starts the managed llama-server and records `local-managed-{port}` on the config. That identity was not offered as a focused-subtask route.
- `admit_typed_task_packet` still admits one mechanical executor, `codex-team`, and is unchanged.

## Scope

Allowed files:
- `src/subtask_route.rs`
- `src/agent/subagent.rs`
- `src/agent/registry.rs`
- `src/config.rs`
- `src/usage.rs`
- `src/tui/render.rs`
- `src/tui/render_tests.rs`
- `src/tui/snapshots/` only where the route label changes an existing child row
- `src/main.rs` for the module and the startup wiring
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- A new runner or mechanical executor

Runtime state affected:
- None until a process is configured with `agent.cheap_subtask_route` and a spawn sets `cheap_route`.

Interfaces and dependencies:
- Config key `agent.cheap_subtask_route`: absent, `local`, or `provider/model`.
- Spawn argument `cheap_route` on `task`, `spawn_agent`, and each batch task.
- Existing per-spawn `route`.

## Design and Invariants

`select_subtask_route` is a pure choice. The existing child runner executes it.

- No explicit route and no `cheap_route` keeps the session or configured delegation route.
- `SubtaskWeight::Hard` ignores a configured cheap profile.
- An explicit `AgentRoute` wins, including on a hard task.
- `cheap_route: true` is the focused opt-in. It cannot be combined with `route` or `complexity`.
- Profile `local` uses the running managed server. If that server is absent, the spawn keeps the session route.
- A missing or malformed profile rejects the opt-in instead of inventing a model.
- The chosen provider and model are drawn on the child activity row, its detail line, and the live dock line.
- The usage report adds a `Routes` section with request, token, and cost totals per provider/model.

## Milestones

### M1 — Selection
- Pure function and config validation.
- Focused tests for hard, explicit, local running, local absent, and named profile.

### M2 — Spawn wiring
- `cheap_route` on the existing spawn tools.
- Manager stores the profile and the running local server identity.

### M3 — Display
- Activity rows show `provider/model`.
- Usage report splits tokens and cost by route.

## Acceptance Criteria

- A hard spawn with a cheap profile configured still resolves to the session route.
- `cheap_route: true` with profile `local` and a running server resolves to that server's provider and model.
- The same opt-in with no running server resolves to the session route.
- An explicit spawn route is unchanged.
- A child row containing provider `local-managed-9` and model `demo` draws `local-managed-9/demo`.
- A usage report with two routes shows separate token lines and a priced incremental cost on the priced route.
- No new executor is added.

## Validation

Focused:
- `env -u NO_COLOR cargo test --locked --offline --bin ca -- subtask_route:: cheap_subtask_route_defaults cheap_local_opt_in usage_report_splits_tokens child_activity_row_shows explicit_agent_route_schema inline_agent_activity charcoal_conversation usage_empty usage_populated`
- Result: 15 passed, 0 failed. `NO_COLOR` was unset because that variable forces the mono palette and turns the charcoal corner check black.
- `python3 scripts/check-pyramid.py` exited 0.
- `cargo fmt --all -- --check` exited 0.

Completion:
- `./scripts/verify.sh` was not green. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on existing Linux `libc` casts in `src/workspace_materialization.rs` and on unused helpers there. `cargo clippy --bin ca -- -D warnings` also failed inside `crates/ca-automation` before it reached this change. Those files are not part of this diff.

Manual/visual:
- Not run. The TUI assertions are deterministic renders.

Blocked checks:
- Full `./scripts/verify.sh` on this Linux host. Lint denies warnings that this toolchain reports for existing `libc` casts. The 2026-12-05 full-gate receipt in `CONTINUITY.md` was already red.

## Progress

- [x] Selector and config field
- [x] Spawn opt-in and local server identity
- [x] Activity route label and usage split
- [x] Focused tests, pyramid, and format
- [ ] Full `./scripts/verify.sh` (blocked on pre-existing Linux clippy)

## Decisions

- Decision: the profile does not move a spawn unless that spawn sets `cheap_route` or an explicit route.
  Evidence: the default must stay the session model, and hard tasks must not be downgraded from task text.
  Consequence: omitting `cheap_route` is the hard-task path. The selector's `Hard` weight records that rule.

- Decision: a stopped local server falls back to the session route.
  Evidence: the request asks for local-server fallback, not a substitute remote model.
  Consequence: `LocalUnavailable` returns the inherited route.

## Surprises and Discoveries

- Activity rows already stored `provider` and drew only `model`.
- The full gate has known failures recorded in `CONTINUITY.md`. This plan does not treat those as new.

## Recovery and Rollback

Idempotence: the selector is pure. Config without the new key still loads.
Recovery: revert this branch. No session file or installed binary is part of the change.

## Completion Record

Pending validation.
