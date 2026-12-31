# MCP-idle-stdio-timeout — Park idle stdio MCP servers without changing the advertised tool list

Status: COMPLETE
Owner/session: cursor/mcp-idle-stdio-timeout-19e4
Last updated: 2026-12-31

## Goal

Idle stdio MCP servers stop after a configurable timeout, while the advertised tool list and prompt prefix stay byte-identical until the next call transparently restarts the same trusted server.

## Non-Goals

- No HTTP or OAuth server parking.
- No parking of the mechanistic delegation server.
- No change to `src/permission.rs`, sandbox code, or `evaluate_harness`.
- No automatic approval, trust, or manifest re-pin.
- Default timeout stays `0` (off), preserving current keep-alive behavior.

## Evidence and Current Behavior

- `McpManager` in `src/mcp.rs` starts servers lazily on search, catalog, or call. Started servers stay in `inner.running` until `shutdown()` or `close_server`.
- `close_server` clears `activated_tools`. `build_registry` and `catalog_snapshot` read only `inner.running`. Stopping a server therefore drops its tools from the prompt.
- `start_server` already enforces trust, network approval, and advertised-manifest pin/drift checks.
- `McpServerConfig` uses `deny_unknown_fields`. `McpConfig` currently has no idle timeout.
- Fake stdio fixture: `write_fake_server` / `fake_config` in `src/mcp.rs` tests. `EXIT_MARKER` is written when the child observes stdin close.

## Scope

Allowed files:
- `src/mcp.rs`, `src/config.rs`
- `src/doctor.rs`, `src/plugin.rs`, `src/mcp_oauth.rs` only for `McpServerConfig` literals
- focused tests in those modules
- `docs/CONFIGURATION.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected:
- Process-local parked catalogs only. No session-format change.
- Optional config keys `mcp.idle_timeout_secs` and `mcp.servers.<name>.idle_timeout_secs`.

## Design and Invariants

- Effective timeout: per-server `idle_timeout_secs` if set, otherwise global. `0` never stops a server.
- `RunningServer` tracks `last_used` and `in_flight`. Tool calls, resource reads, and refresh update `last_used`. An RAII guard increments `in_flight` for the request duration.
- Idle reaper runs at the start of `active_catalog`. Eligible servers are enabled trusted stdio servers that are not the mechanistic delegate, have `in_flight == 0`, and whose `last_used` exceeds the effective timeout.
- Parking uses the existing close path (`close_with_timeout`, `kill_process_group`, temp dir cleanup) and moves tools, resources, and the manifest snapshot into `inner.parked`. Activations stay.
- `build_registry` and `catalog_snapshot` include parked catalogs identically to running ones, skipping a parked entry when that server is already running.
- `statuses()` reports parked servers as `idle (stopped)` with tool counts.
- `ensure_started` treats parked like stopped and calls `start_server`, which still applies trust, network, project-trust, and manifest-pin checks. Identical live manifest drops the parked entry. A changed manifest uses existing drift handling and invalidates activations.
- Parked catalogs never make an unapproved tool callable. `has_active_tool` and `call_tool` still require trust, network approval, and a live restart.
- `shutdown()` and explicit `close_server` clear parked catalogs. Explicit close still clears activations.

## Milestones

### M1 — Config and parked catalog plumbing
- Add config fields and parked/running bookkeeping.
- Keep default timeout off.

### M2 — Reaper, restart, and catalog identity
- Park idle stdio servers from `active_catalog`.
- Restart through `ensure_started` / `start_server`.
- Preserve advertised tool definitions.

### M3 — Tests and docs
- Cover park, restart, in-flight, timeout 0, drift, untrusted/network refusal, and search-started parking.
- Update configuration docs and harness notes.

## Acceptance Criteria

- Short timeout: idle fake stdio process exits; `active_catalog` still lists the activated tool with the same definition.
- Next `call_tool` restarts the server and succeeds.
- In-flight call is not stopped.
- Timeout `0` never stops a server.
- Restart with a changed manifest triggers existing drift handling.
- Untrusted or network-unapproved restart is refused.
- Search-started servers park after going idle.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca mcp`
- `cargo test --locked --offline --bin ca config`

Completion:
- `python3 scripts/check-change.py` with mcp/config selectors when the pyramid stage allows it.

Manual/visual:
- None. Process lifecycle only.

Blocked checks:
- Record pyramid, Clippy, install, or `./scripts/verify.sh` if they cannot run.

## Progress

- [x] M1 config and parked catalog
- [x] M2 reaper, restart, catalog identity
- [x] M3 tests, docs, focused validation

## Decisions

- Decision: reap at the start of `active_catalog` rather than a background task.
  Evidence: the user allowed either a periodic check or `active_catalog`. Catalog rebuild already happens on the prompt path.
  Consequence: an idle process stops on the next active catalog read after the timeout.
- Decision: keep default `idle_timeout_secs = 0`.
  Evidence: user required current behavior when unset.
  Consequence: existing tests keep servers alive.

## Surprises and Discoveries

- Fake echo calls emit `notifications/tools/list_changed` and add a `refreshed` tool. Idle tests must activate by search and compare definitions before any echo call.
- `call_tool` previously did not call `ensure_started` for an already running server. Calling it on every tool call refreshed a stale catalog after the first echo and made the existing pagination test fail with manifest drift. Restart now happens only when the server is not running, with one retry if the idle reaper parks it between the check and the lock.
- `python3 scripts/check-change.py` still fails first on the pre-existing `src/agent/subagent.rs` and `src/main.rs` comment ceilings.

## Recovery and Rollback

Idempotence: parking and restart can repeat. Parked catalogs are process-local.
Recovery: revert the branch. Default timeout `0` restores keep-alive behavior even with the new code present.

## Completion Record

Changed files: `src/mcp.rs`, `src/config.rs`, `src/doctor.rs`, `src/plugin.rs`, `src/mcp_oauth.rs`, `docs/CONFIGURATION.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results:
- `cargo fmt --all -- --check` passed.
- `cargo test --locked --offline --bin ca mcp` passed: 97 passed, 3 ignored.
- `cargo test --locked --offline --bin ca config` passed: 201 passed.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261231T003340Z-15388/report.json` failed at the pyramid stage on pre-existing comment ceilings.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files.
- `cargo build --locked --offline --release --bin ca` finished in 11m 58s; `target/release/ca --version` printed `ca 0.1.225`.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` exited 1: this host has no `codesign` and no installed `ca`.
Artifacts: release binary at `target/release/ca`.
Remaining risks: idle parking happens on the next `active_catalog` read, not from a background timer. Default timeout `0` keeps current keep-alive behavior.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `docs/CONFIGURATION.md`.
