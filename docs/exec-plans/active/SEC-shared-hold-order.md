# SEC-shared-hold-order — One ordered hold list for every front end

Status: ACTIVE
Owner/session: cursor/shared-hold-order-1b6d
Last updated: 2027-01-02

## Goal

Every tool-call front end evaluates the same approval holds in the same order. A hold that exists on any current site applies everywhere. No hold is removed or auto-granted.

## Non-Goals

- Editing `src/permission.rs`, sandbox code, `execute_code` sandbox policy, or `evaluate_harness`.
- Auto-approving, auto-granting, or skipping an approval.
- Changing deny-rule precedence.
- Touching draft PR #124 / `privacy/outbound-redaction`.

## Evidence and Current Behavior

Sites and the order each uses on `75137fd`:

| Site | Current order |
|---|---|
| TUI `execute_pending_tools_in_privacy_context` | prepare/broker; email; deny; AllowedByRule then provenance or destructive; checkpoint; mode prompt then provenance or destructive. Stale fence is on the live card and `journaled_tool`. MCP drift is inside `McpManager::call_tool` after approval. Outside-workspace writes fail at prepare. |
| TUI `reclassify_pending_approval` | checkpoint; email; deny; destructive keeps the card. Provenance is not named; yolo reclassify keeps a Prompt card only because `tool_needs_approval` is false and that arm returns `None`. |
| Headless `execute_call_with_discovery` | MCP broker then `call_tool` (drift at execution); deny; email; interaction; network; mode; provenance; destructive. No stale fence. `request_write_access` is unavailable. |
| Service `execute_service_call` | MCP broker, client approval, then `call_tool`. Deny; network; generic approval when manual; dedicated destructive approval always; provenance only when `!manual`. `web_fetch` is network-capable, so `manual` is true and the provenance hold is skipped after the generic allow. |
| Subagent child loop | permission/destructive as `policy_prompt`; parent approval; provenance after that approval. `execute_child_tool` rechecks destructive when `policy_approved` is false. No MCP, stale fence, or outside-workspace hold. |
| Subagent `narrow_host_tool` | permission/destructive; parent approval. No provenance recheck. |
| `execute_code` `stub_result` | `tool_needs_approval`, then destructive, then provenance. Nested MCP is unknown. No stale fence or outside-workspace hold. |

Hold detectors already exist: `src/precise_edit.rs` (destructive and unreadable), `src/fetch_provenance.rs`, `src/mcp.rs` `refuse_if_manifest_drifted`, `src/turn_journal.rs` `approval_is_fenced`, `src/workspace.rs` `OutsideRoots`, TUI `request_write_access`.

## Scope

Allowed files:
- `src/hold_order.rs` (create)
- `src/main.rs`, `src/headless.rs`, `src/service.rs`, `src/agent/subagent.rs`, `src/execute_code.rs`, `src/mcp.rs`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `TESTING.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`, `src/linux_sandbox.rs`, `src/isolated_worker.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`
- draft PR #124 / `privacy/outbound-redaction`

Runtime state affected: none persisted.

## Design and Invariants

Canonical order, fail-closed blocks before approval prompts:

1. Stale-approval fence
2. MCP manifest drift
3. Outside-workspace write path
4. Destructive edit, including unreadable existing files
5. Fetch provenance

`src/hold_order.rs` `ordered_holds` returns that list. Front ends apply every returned hold. Blocking holds fail the call. Prompt holds keep the existing card, headless fail-closed error, service approval, child parent approval, or `execute_code` approval-required error.

Service destructive approval stays a dedicated second card with loss and preview. A generic service allow still does not satisfy it. Provenance on service applies even after a generic or network approval.

Outside-workspace writes stay fail-closed. The hold never grants folder access.

Deny still wins. Approvals only get stricter.

## Milestones

### M1 — Inventory and failing table test
- Record the site orders above.
- Add `hold_decisions_match_across_front_ends`.
- Expected: the table fails on current service provenance after a generic approval, and on any other site that omits a hold.

### M2 — Shared helper and wiring
- Add `ordered_holds`.
- Call it from TUI, headless, service, subagent, and `execute_code`.
- Keep existing error strings and service destructive event fields.

### M3 — Validation
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- focused tests, then `cargo test --locked --offline --bin ca`

## Acceptance Criteria

- The same yolo/allow-rule tool calls produce the same hold kinds on TUI, headless, service, subagent, and `execute_code`.
- Service asks for provenance after a generic `web_fetch` approval when the URL was not typed and the session read outside content.
- Destructive, unreadable-file, MCP drift, stale fence, and outside-workspace writes still block.
- Existing focused hold tests keep passing.

## Validation

Focused: `hold_order` (5) passed, including `hold_decisions_match_across_front_ends`. Existing selectors passed: `yolo_destructive_write_requires_approval`, `headless_yolo_destructive_write_fails_instead_of_rewriting`, `service_generic_approval_does_not_satisfy_destructive_write_hold`, `yolo_web_fetch_after_file_read_requires_approval_for_untyped_url`, `headless_yolo_web_fetch_fails_when_url_was_not_typed_after_file_read`, `execute_code_yolo_web_fetch_after_read_requires_approval_for_untyped_url`, `child_web_fetch_after_read_rechecks_provenance_after_network_approval`, `drifted_mcp_manifest_blocks_calls_until_hash_reapproval`, `yolo_small_file_rewrite_stays_auto_allowed`, `yolo_reclassify_keeps_destructive_write_card`.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, and `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. `cargo test --locked --offline --bin ca` finished 5225 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py --selector hold_decisions_match_across_front_ends` receipt `scratch/check-change/runs/20270102T110030Z-37891/report.json` passed.
Manual/visual: none
Blocked checks: `./scripts/verify.sh` was not run.

## Progress

- [x] Inventory current site order
- [x] Failing table test
- [x] Shared helper and wiring
- [x] Validation

## Decisions

- Decision: canonical order is stale fence, MCP drift, outside-workspace write, destructive/unreadable, provenance.
  Evidence: blocking holds must win before a prompt; destructive and provenance rarely apply to the same call.
  Consequence: headless error text for a hypothetical dual hold would name destructive first.

- Decision: service provenance runs even when `manual` is true.
  Evidence: `web_fetch` sets `network_requested`, so `manual` skipped the provenance hold.
  Consequence: a client may see a network approval and then a provenance approval.

## Surprises and Discoveries

- Drifted MCP tools are deactivated, so TUI/headless/service can miss the drift reason and report an unknown tool. The shared helper looks up drift even after deactivation.
- The first table run failed `typed_fetch` on the child probe because a yolo child still asks the parent for network approval. That parent prompt is not a hold. The probe now treats parent approval as a hold only when the destructive detector fired.
- Inserting `probe_service_hold` consumed the `#[cfg(test)]` on `src/service.rs` `mod tests`. Clippy on `--bin ca` then compiled the service harness in the non-test binary. The cfg was restored.

## Recovery and Rollback

Idempotence: the helper is pure aside from journal and MCP reads. Re-running tests is safe.
Recovery: revert the branch. No session or config migration.

## Completion Record

Changed files: `src/hold_order.rs`, `src/main.rs`, `src/headless.rs`, `src/service.rs`, `src/agent/subagent.rs`, `src/execute_code.rs`, `src/mcp.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan.
Commands and results: focused hold-order and existing hold tests passed; completion commands listed above passed; full `--bin ca` tests 5225 passed, 0 failed, 44 ignored.
Artifacts: `scratch/check-change/runs/20270102T110030Z-37891/report.json`
Remaining risks: `execute_code` nested MCP tools still fail as unknown tools; the table treats that as blocked. Nested script calls have no journal id unless a probe supplies one.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, TESTING, docs/.INDEX.md.
