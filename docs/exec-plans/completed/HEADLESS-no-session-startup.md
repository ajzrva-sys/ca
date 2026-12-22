# HEADLESS-no-session-startup — Skip unused headless `--no-session` work

Status: COMPLETE
Owner/session: cloud agent
Last updated: 2026-12-22

## Goal

Headless `-p --no-session` reaches the first provider request and exits after the last response without session, learning, or runtime-log disk work that the run does not use, while skill tools still discover on first use and safety checks stay intact.

## Non-Goals

- Changing interactive TUI startup, sessionful headless `-p`, permission evaluation, sandbox initialization, or approval outcomes.
- Skipping MCP, hooks, plugin composition, workspace-activity leases, privacy setup, or sandbox mode resolution.
- Auto-granting or skipping any approval.
- Editing `src/permission.rs`, sandbox code, or `crates/ca-automation/src/self_improvement/harness.rs`.

## Evidence and Current Behavior

- `run_standard` starts runtime diagnostics for every agent launch, including headless `--no-session` (`src/main.rs` `initialize_runtime_diagnostics`). `RuntimeLogHub::start` creates `{profile}/runtime-logs` and `finish` waits for the writer.
- Headless always constructs `LearningLedger` for non-bare profiles (`src/main.rs` around the `headless_learning_ledger` binding), even though `RunCapabilities::for_run(..., true)` sets `learning: false`.
- Headless always calls `discover_skill_registry_for_context`, which scans portable skill roots, recovers skill journals, and evaluates availability before the first request. The system prompt uses the static `discovery_prompt()`, not a full catalog dump. `--skill` and `$skill` still need the registry before provider I/O.
- `skill_search` already rediscovers through `SkillRegistry::refresh_for_search`. `activate_skill` / `skill_view` currently assume the startup scan already ran. Empty `skill_activation_ids` removes those tools from the advertised set (`src/tool_selection.rs`).
- Process teardown always calls `BrowserManager::process()`, `ProcessWatchManager::process()`, and `JobManager::process()`. `ProcessWatchManager::new` spawns a forwarder task even when no watch ran.
- Headless does not open `SessionStore`. Existing CLI tests already assert `--no-session` does not create `.local/share/ca/sessions`.
- Safety path that stays: config load, sandbox mode, privacy context, workspace-activity lease, MCP/LSP/email manager construction, permission/approval evaluation, tool execution.

## Scope

Allowed files:
- `src/main.rs`, `src/headless.rs`, `src/skills.rs`, `src/agent/tools.rs`, `src/browser.rs`, `src/jobs.rs`, `src/process_watch.rs`, `src/runtime.rs`
- `tests/cli.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, `src/sandbox.rs`, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- User runtime config/session state

Runtime state affected: disposable test homes only.

## Design and Invariants

1. Headless `--no-session` skips runtime-log directory creation and the diagnostics writer. Sessionful headless and interactive launches keep current diagnostics.
2. Headless `--no-session` does not construct or write the learning ledger. Sessionful headless keeps the current ledger.
3. Headless `--no-session` defers the skill disk scan unless `--skill`, a `$skill` selector, or a leading `/` command needs the registry before the first request. Deferred registries keep `portable_roots` and availability inputs so the first skill tool call runs the same discovery, state, and availability path as startup.
4. While discovery is deferred, headless advertises skill tools with unconstrained IDs (`None`) so `activate_skill` / `skill_view` stay available. After discovery, later turns refresh IDs from the live registry.
5. `--skill` activation still happens before provider I/O.
6. Teardown shuts down browser, watch, and job managers only if they were already started.
7. Approval, permission, sandbox, privacy, and workspace-activity initialization stay on the current path.

## Milestones

### M1 — Characterization tests
- Add CLI tests for `--no-session` file footprint, sessionful runtime logs, `--skill`, lazy `skill_search`, and a yolo write with `--no-session`.
- Expected: new footprint test fails on current runtime-log creation.

### M2 — Skip unused persistence and teardown
- Gate diagnostics and the headless learning ledger.
- Defer unused skill scans and discover on first skill use.
- Skip unused process-manager initialization at teardown.

### M3 — Validate
- `cargo fmt --all -- --check`
- Focused tests named in Validation
- Record pre-existing clippy/pyramid failures separately

## Acceptance Criteria

- `ca -p --no-session` does not create `sessions`, `runtime-logs`, or `learning/journey.json`.
- `ca -p` without `--no-session` still writes runtime logs.
- `--no-session --skill <id>` still injects the skill body before the first request.
- `--no-session` `skill_search` still finds a skill that was not scanned at startup.
- A `--no-session --yolo` write still executes; approval-required headless still refuses without `--yolo`.
- Interactive/sessionful code paths keep current diagnostics and skill discovery.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --bin ca --test cli headless session cli` selectors listed after implementation
- `python3 scripts/check-change.py` with those selectors if the environment can run it

Completion:
- Report pre-existing clippy/test failures separately
- `./scripts/verify.sh` is not required for this bounded change

Manual/visual: not applicable (headless)

Blocked checks: record if the host cannot compile or run CLI tests

## Progress

- [x] Traced headless `-p --no-session` startup and teardown
- [x] Characterization tests
- [x] Implementation
- [x] Focused validation

## Decisions

- Decision: Defer skill discovery only for headless `--no-session` without an explicit skill invocation.
  Evidence: The first request prompt does not embed the catalog; `skill_search` already rediscovers.
  Consequence: First-turn `activate_skill` still works because deferred runs advertise the tools and discover on use.
- Decision: Keep plugin composition, MCP load, privacy, sandbox, and workspace-activity leases.
  Evidence: Those paths enforce current safety or can contribute MCP/hooks without a later invocation.
  Consequence: Startup still pays those costs.

## Surprises and Discoveries

- Headless never constructs `SessionStore`; session files are already absent under `--no-session`.
- Runtime diagnostics and teardown manager initialization still run for stateless headless.
- `RunCapabilities.learning` is already false for `--no-session`, but headless still builds `LearningLedger`.

## Recovery and Rollback

Revert the feature branch. No session format or on-disk schema changes. Tests use disposable homes.

## Completion Record

Changed files: `src/main.rs`, `src/headless.rs`, `src/skills.rs`, `src/agent/tools.rs`, `src/browser.rs`, `src/jobs.rs`, `src/process_watch.rs`, `src/runtime.rs`, `tests/cli.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. `deferred_portable_discovers_on_first_skill_use` passed. 81 `headless` tests passed. 14 `cli_parser` tests passed. 43 `ca` CLI tests passed. Session filter: 351 passed, 1 failed (`identity_probe_cache_rejects_same_length_rewrite_even_with_restored_mtime` in untouched `src/session.rs`). `python3 scripts/check-change.py` failed at pyramid on pre-existing `src/agent/subagent.rs` comments. Clippy failed on pre-existing findings. `./scripts/verify.sh` was not run.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261222T033528Z-20830/report.json`
Remaining risks: first-turn deferred runs advertise skill tools with unconstrained IDs until discovery; execution still validates exact skills. Live timing against the original mock-server benchmark was not rerun on this host.
Harness updates: `CONTINUITY.md` and `NEXT_STEPS.md`.
