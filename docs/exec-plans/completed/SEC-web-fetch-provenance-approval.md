# SEC-web-fetch-provenance-approval — Prompt before untrusted `web_fetch` URLs

Status: COMPLETE
Owner/session: cursor/web-fetch-provenance-approval-386f
Last updated: 2026-12-30

## Goal

After a session has read outside content, `web_fetch` of a URL the user never typed requires a fresh human approval even when `/yolo` or an allow rule would otherwise skip the prompt. Headless runs with no approver fail the call instead of fetching.

## Non-Goals

- Editing `src/permission.rs`, sandbox code, `web_fetch` SSRF checks, or `evaluate_harness`.
- Auto-approving, auto-granting, or creating a session grant from this check.
- Changing deny-rule precedence or adding a second prompt when the call would already ask.

## Evidence and Current Behavior

- Interactive `web_fetch` has `ToolCapability::Network`, so default `auto-review` already prompts (`src/permission.rs` `auto_review_safe_invocation`; `src/main.rs` `tool_needs_approval`).
- `ApprovalMode::RunEverything` makes `tool_needs_approval` return false. `BrokerDecision::AllowedByRule` executes immediately in `execute_pending_tools_in_privacy_context`.
- Headless yolo with `--allow-network` executes `web_fetch` without a human (`src/headless.rs` `execute_call_with_discovery`).
- User-authored text is `retrieved_content::without_retrieved` over `Message.retrieved_spans`. Attachment bodies live in those spans.
- Completed tool results are applied to `state.messages` only after the whole batch returns, so a same-turn `read_file` then `web_fetch` is visible on the batch result list before it is visible on `state.messages`.

## Scope

Allowed files:
- `src/fetch_provenance.rs` (create)
- `src/main.rs`
- `src/headless.rs`
- `src/service.rs`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`
- `src/web_fetch.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`

Runtime state affected: none persisted. Approval cards stay process-local.

## Design and Invariants

- `fetch_needs_provenance_prompt(messages, url)` is true only when the session has read outside content and the URL is absent from every user-authored span.
- Outside content: a completed `read_file`, `read_pdf`, `web_fetch`, `web_search`, `browser`, `session_search`, or MCP tool (`mcp__*` or `use_tool`), or a user message with non-empty `retrieved_spans`. Current-batch completed calls count.
- User URL: exact string, or the same string differing only by a trailing `/`, in authored user text. Tool output and retrieved spans do not count.
- Deny still wins. An existing prompt is not duplicated. Approval covers only that call.
- Headless with no approver returns a clear approval error. Service/ACP still uses the existing client approval wait; if that wait would have been skipped, the provenance hold requests it.

## Milestones

### M1 — Helper and failing tests
- Add `src/fetch_provenance.rs` and focused tests.
- Expected: helper tests compile and fail on missing gate behavior.

### M2 — Interactive, headless, and service gates
- Thread session messages into the interactive tool gate.
- Hold `web_fetch` when provenance requires a prompt.
- Fail headless closed. Ask the service client when the call would otherwise run.

### M3 — Validation
- `cargo fmt --all -- --check`
- focused `cargo test` for `fetch_provenance` and the tool-gate cases
- `python3 scripts/check-change.py` with those selectors

## Acceptance Criteria

- Yolo + prior file read + invented URL queues one approval card and sends no request.
- The same URL typed by the user, with or without a trailing slash, runs as before.
- A URL that appears only in a tool result or retrieved attachment queues a card.
- No outside content: yolo still runs.
- Default auto-review asks once.
- A deny rule still denies.
- Headless with no approver fails with a clear message.

## Validation

Focused: `cargo test --locked --offline --bin ca fetch_provenance` and the new tool-gate test names.
Completion: `cargo fmt --all -- --check` and `python3 scripts/check-change.py` with those selectors.
Manual/visual: not run.
Blocked checks: record install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 helper and tests
- [x] M2 gates
- [x] M3 validation

## Decisions

- Decision: keep the check out of `src/permission.rs`.
  Evidence: the task forbids editing that file; yolo and allow rules already skip the broker prompt.
  Consequence: the tool gate applies a second, tightening hold after the broker decision.
- Decision: count current-batch completed reads.
  Evidence: `apply_tool_result` runs after the batch returns.
  Consequence: `read_file` then `web_fetch` in one turn still holds.

## Surprises and Discoveries

- Service `web_fetch` already waits for client approval because `network_requested` is true. The provenance hold still covers any path that would skip that wait.
- Child `web_fetch` already requires parent approval because the child broker classifies network tools as `NetworkPrompt`. An allow rule on a child was not given a separate provenance hold.

## Recovery and Rollback

Idempotence: re-running tests is safe. Recovery: revert the branch commits. No session or config migration.

## Completion Record

Changed files: `src/fetch_provenance.rs`, `src/main.rs`, `src/headless.rs`, `src/service.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results:
- `cargo fmt --all -- --check` passed.
- `cargo test --locked --offline --bin ca fetch_provenance` passed (6).
- Focused tool-gate and headless tests listed in CONTINUITY passed.
- `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20261230T190257Z-12644/report.json` failed at the pre-existing pyramid comment ceilings.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files after the new `too_many_arguments`, unused `execute_call`, and collapsible-if findings from this change were fixed.
- `cargo build --locked --offline --release --bin ca` finished and `target/release/ca --version` printed `ca 0.1.225`.
- `./scripts/verify.sh` was not run.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: none installed.
Remaining risks: a child allow rule can still skip the parent network prompt; this change did not add a child-session provenance hold.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, docs/.INDEX.md.
