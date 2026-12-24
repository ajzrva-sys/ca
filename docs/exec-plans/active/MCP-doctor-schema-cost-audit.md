# MCP-doctor-schema-cost-audit — MCP schema cost and secret audit in mcp_status and doctor

Status: ACTIVE
Owner/session: cursor/mcp-doctor-schema-cost-audit-d521
Last updated: 2026-12-23

## Goal

`/mcp` (`McpManager::status_text`) and `ca --doctor` / `/doctor` report a per-server MCP tool-schema token-cost breakdown, a total, heavy-server highlighting, deferred versus loaded schema tokens, and a redacted MCP config secret audit that never prints secret values or edits config.

## Non-Goals

- Starting MCP servers from `ca --doctor` or `/doctor`.
- Auto-editing MCP config, approvals, trust, or tool exposure.
- A second executor, desktop control, or system-wide MCP client scan.
- Changing `ca audit` finding text except by sharing the same detector.

## Evidence and Current Behavior

- `/mcp` calls `McpManager::catalog()` then `status_text`. Running servers already show `schema_tokens`, `schema_bytes`, and `active_tokens`. Stopped servers show `n/a`. `status_text` itself does not start a server.
- Token estimates use `crate::context::estimate_serialized_tokens`.
- `ca audit` scans workspace `.ca/mcp.toml` for secret-looking literals and withholds values. Profile `config.toml` MCP `env`/`args`/`headers`/`oauth.client_secret` literals are not structurally audited.
- `src/doctor.rs` has no MCP checks. CLI doctor is `ca --doctor`. `/doctor` calls `diagnose_offline`.
- MCP configs live in profile `config.toml` (`[mcp.servers.*]`) and workspace `.ca/mcp.toml` (`[servers.*]`). Load expands `${ENV}` in stdio `env` only; audit must read raw files.

## Scope

Allowed files:
- `src/mcp.rs`, `src/doctor.rs`, `src/security_audit.rs`, `src/main.rs`
- focused tests and snapshots
- `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/CLI_REFERENCE.md`, this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- user runtime config and installed binaries

Runtime state affected: none. Diagnostics are read-only.

## Design and Invariants

- Reuse `estimate_serialized_tokens` and `secret_looking_literal`.
- Secret findings name file, server, field, and key only.
- `${ENV_VAR}` references are allowed.
- Doctor stays offline: schema cost is `n/a` unless a live session manager already has a discovered catalog. `/doctor` may read that catalog and must not call `catalog()`.
- `/mcp` keeps starting catalogs as it does today, then prints totals and the secret audit.
- Heavy server: estimated schema tokens `>= 2000`, or at least half of a total that is itself `>= 1000`.
- Deferred tokens: advertised schema tokens minus active/loaded tokens.
- Secret findings are doctor warnings, not readiness failures.

## Milestones

### M1 — Shared secret audit and schema-cost breakdown
- Export a no-follow MCP config secret scanner for profile and project files.
- Add `schema_cost_breakdown` and extend `status_text` with totals, deferred tokens, heavy markers, and the redacted audit.

### M2 — Doctor surfaces
- Offline doctor reports configured servers, `n/a` costs, and secret findings.
- `/doctor` overlays live catalog costs from the session manager without starting servers.

### M3 — Tests and harness
- Focused tests for token totals and redacted findings.
- Update continuity and CLI reference.

## Acceptance Criteria

- Running `/mcp` status includes per-server schema tokens, a total, deferred versus active tokens, and a heavy marker when the threshold is met.
- Doctor and `/mcp` secret findings never contain the fixture secret value.
- `${ENV_VAR}` MCP values produce no secret finding.
- Doctor does not start MCP servers or rewrite config.
- Existing mcp and doctor tests still pass.

## Validation

Focused:
- `cargo test --locked --offline --bin ca mcp`
- `cargo test --locked --offline --bin ca doctor`
- `cargo test --locked --offline --bin ca security_audit`
- `python3 scripts/check-change.py --selector running_mcp_status --selector doctor_flags_mcp --selector mcp_status_secret`

Completion:
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- release build if time permits

Manual/visual: not required beyond snapshots if status text changes.

Blocked checks: record clippy/pyramid failures that pre-exist on main.

## Progress

- [x] M1 shared audit and status breakdown
- [x] M2 doctor wiring
- [x] M3 tests and harness

## Decisions

- Decision: Doctor does not start MCP servers.
  Evidence: `ca --doctor` is documented as offline readiness; `status_text` already refuses to start servers to measure size.
  Consequence: CLI doctor schema tokens are `n/a` until a session catalog exists. `/mcp` remains the live measurement path.

## Surprises and Discoveries

- PR #43 already added `/mcp` per-server schema tokens and project `mcp.toml` audit findings. This task adds doctor, totals, heavy/deferred labels, and profile-config secret audit.

## Recovery and Rollback

Idempotence: re-running doctor and `/mcp` is read-only.
Recovery: revert the feature branch. No user config is written.

## Completion Record

Changed files: `src/mcp.rs`, `src/doctor.rs`, `src/security_audit.rs`, `src/main.rs`, `src/tui/render_tests.rs`, `src/tui/snapshots/ca__tui__render_tests__doctor_report.snap`, `src/tui/FEATURE_MAP.md`, `docs/CLI_REFERENCE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: focused `mcp`/`doctor`/`security_audit` tests passed; `cargo fmt --all -- --check` passed; pyramid and clippy failed on pre-existing findings
Artifacts: none
Remaining risks: `/doctor` and `ca --doctor` do not start MCP servers, so schema tokens stay `n/a` until `/mcp` discovers a catalog
Harness updates: continuity, next steps, CLI reference, feature map
