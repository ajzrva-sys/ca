# SEC-web-fetch-provenance-gaps — Close remaining untrusted `web_fetch` holds

Status: COMPLETE
Owner/session: cursor/fetch-provenance-gaps-0012
Last updated: 2027-01-01

## Goal

After outside content is read, `web_fetch` of a URL the user never typed still needs a fresh approval on child dispatch and `execute_code` stubs, and a typed URL matches only as a whole normalized URL token.

## Non-Goals

- Editing `src/permission.rs`, sandbox code, `src/web_fetch.rs`, or `evaluate_harness`.
- Auto-approving, auto-granting, or skipping an approval.
- Changing deny-rule precedence.
- Duplicating in-flight work on edit-preview hold bypass, execute_code sandbox mode, service destructive hold, TUI tool batch, web_fetch SSRF, MCP double-start, session temp cleanup, auto-review docs, main.rs tests split, or automation flake.

## Evidence and Current Behavior

- `src/fetch_provenance.rs` `authored_contains_url` uses substring search. A typed `https://example.com.evil.net/path` currently counts as typing `https://example.com`.
- Interactive, headless, and service parent gates already call `fetch_needs_provenance_prompt` / `chat_needs_provenance_prompt`.
- `src/agent/subagent.rs` child dispatch asks the parent for `web_fetch` network approval, then executes with `policy_approved: true` and never re-checks provenance. The parked-child card text is `permission policy requires approval for web_fetch` and does not name the URL.
- `src/execute_code.rs` `stub_result` checks `tool_needs_approval` and the destructive hold, then runs the stub. Yolo therefore lets a script `read_file` and then `web_fetch` an untyped URL.

## Scope

Allowed files:
- `src/fetch_provenance.rs`
- `src/agent/subagent.rs`
- `src/execute_code.rs`
- `src/main.rs`, `src/headless.rs`, `src/service.rs` only to publish parent session provenance
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, `TESTING.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`
- `src/web_fetch.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`

Runtime state affected: none persisted. Approval cards stay process-local.

## Design and Invariants

- Extract `http`/`https` URL tokens from authored user text. Compare normalized scheme, host, port, path, and query. Ignore fragment. Treat a trailing `/` as the same path. Default ports match the omitted port.
- A URL is user-typed only when a whole extracted token equals the fetch URL after that normalization.
- Child outside-reads arm the hold. Parent-session outside reads also arm it. URLs typed to the parent count. URLs that appear only in the child task do not.
- After the parent approves a child's network prompt, child dispatch re-checks provenance. If the hold still applies, ask again with the provenance reason. Headless children fail closed.
- `execute_code` stubs apply the same hold. A script cannot raise a card, so the stub returns the existing approval-required error. Stub `read_file` and other outside reads arm the hold for later stubs in the same script.
- Deny still wins. Approvals only become stricter.

## Milestones

### M1 — Failing characterization tests
- Add URL-token, child-dispatch, and execute_code stub tests.
- Expected: the new tests fail on the current tree.

### M2 — Provenance matching and gates
- Replace substring matching with token extraction and normalized equality.
- Recheck child `web_fetch` after parent network approval.
- Apply the hold in execute_code stubs.

### M3 — Validation
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo build --locked --offline --bin ca`
- `cargo test --locked --offline --bin ca`

## Acceptance Criteria

- Typed `https://example.com.evil.net/x` does not authorize fetch of `https://example.com`.
- A URL embedded in a longer typed URL does not authorize the shorter fetch.
- Trailing slash and fragment differences still count as the same user-typed URL.
- After a child reads a file, parent approval of the child's network prompt is not enough for an untyped URL; a second approval is required.
- A URL the parent user typed does not need that second provenance approval.
- A URL that appears only in the child task still needs the provenance approval.
- Yolo `execute_code` that reads a file and then fetches an untyped URL returns approval required and does not fetch.
- The same script may fetch a URL the user typed.

## Validation

Focused: `cargo test --locked --offline --bin ca fetch_provenance` plus the new child and execute_code test names.
Completion: fmt, pyramid, clippy `--bin ca --no-deps -D warnings`, debug build, full `--bin ca` tests.
Manual/visual: not required.
Blocked checks: record install if `codesign` or an installed `ca` is absent.

## Progress

- [x] M1 failing tests
- [x] M2 gates
- [x] M3 validation

## Decisions

- Decision: keep the check out of `src/permission.rs`.
  Evidence: the task forbids editing that file; yolo and allow rules already skip the broker prompt.
  Consequence: child dispatch and execute_code stubs apply a second tightening hold.
- Decision: after child network approval, ask again when provenance still holds.
  Evidence: the parked-child card names the tool, not the URL.
  Consequence: parent network approval is not treated as URL provenance.
- Decision: bind service `execute_code` with Allowlist and empty rules.
  Evidence: unbound service stubs already used Allowlist; passing session allow rules could skip a stub prompt.
  Consequence: service stub approvals stay at least as strict, and provenance can refresh onto the bound runtime.

## Validation evidence

- Characterization on the pre-fix tree: the three URL-token tests failed; yolo `execute_code` fetched an untyped URL after `read_file`; the child issued one network approval and finished.
- After the fix, focused tests passed: `fetch_provenance` (10), the three child `web_fetch` names, both `execute_code_yolo_web_fetch_*` names, existing TUI `yolo_web_fetch_*` names, and `headless_yolo_web_fetch_fails_when_url_was_not_typed_after_file_read`.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` passed.
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed.
- `cargo build --locked --offline --bin ca` finished.
- First full `cargo test --locked --offline --bin ca`: 5008 passed, 1 failed, 44 ignored. `tests::http_fallback_allows_429_but_not_auth_route_or_protocol_failures` failed in parallel and passed in isolation.
- Second full `cargo test --locked --offline --bin ca`: 5009 passed, 0 failed, 44 ignored.
- `./scripts/verify.sh` was not run.
- Install blocked: this host has no `codesign` and no installed `ca`.

## Surprises and Discoveries

- Service `execute_code` previously left the script runtime unbound, so stubs used the default Allowlist. Binding Allowlist with empty rules keeps that stub policy and lets the provenance refresh apply.
- The first full `--bin ca` run failed `tests::http_fallback_allows_429_but_not_auth_route_or_protocol_failures`. Isolation and a second full run passed. The failure is unrelated to provenance.

## Recovery and Rollback

Idempotence: re-running tests is safe. Recovery: revert the branch commits. No session or config migration.
