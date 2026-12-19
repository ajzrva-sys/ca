# CTX-noise — Request-only tool and MCP noise reduction

Status: COMPLETE
Owner/session: cloud agent
Last updated: 2026-12-18

## Goal

Reduce noisy tool and MCP output on the request copy sent to the model so input tokens drop, while stored history, Ctrl+O raw expansion, tools, permissions, approvals, and sandbox behavior stay unchanged.

## Non-Goals

- Editing canonical session history, TUI raw expansion, or Ctrl+O output.
- Changing `src/permission.rs`, sandbox code, approval grants, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Skipping or auto-granting any approval.
- Dropping error text, skill content, withheld/secret-scan results, or the most recent tool batch.
- Changing MCP transport caps in `src/mcp.rs`.

## Evidence and Current Behavior

- `src/mcp.rs` `MAX_OUTPUT_BYTES` is 256 KiB. `bounded_tool_text` secret-scans, caps, and sanitizes. It does not strip generated-path, lockfile, minified, or base64 noise.
- `src/context_pruning.rs` documents that canonical history is never edited. `project_request` builds the outbound copy. `qualified_result` lists built-in read/search/command/git/lsp tools and excludes `mcp__*` names.
- `src/command_output.rs` summarizes only git status/diff and cargo test/clippy.
- Built-in walks already skip `node_modules`/`target`/`dist`. Credential paths are refused. Those skips do not clean MCP or command dumps that already contain those trees.
- `PreparedModelRequest::new` clones messages and calls `project_request`. TUI expansion reads `ToolCall.output`.

## Scope

Allowed files:
- `src/tool_noise.rs` (create)
- `src/context_pruning.rs`
- `src/config.rs`
- `src/main.rs` (module declaration only)
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`
- this ExecPlan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- runtime config and sessions

Runtime state affected:
- Process-local request copies only. Installed config is read, not written.

Interfaces and dependencies:
- Optional `[context] tool_noise_reduction` (default true).
- `reduce_noise(tool_name, text) -> (String, NoiseStats)`.

## Design and Invariants

1. `reduce_noise` is pure and deterministic. It replaces generated-path runs, lockfile bodies, long minified lines, and long base64 blobs with markers such as `[noise omitted: N lines under node_modules/]`.
2. `project_request` applies that transform only to the request copy, including older successful `mcp__*` results.
3. Error results, SKILL.md / `skills/` arguments, withheld/secret-scan text, unpaired results, incomplete batches, and the most recent tool batch stay exact.
4. Tool call IDs and pairing stay intact. Canonical `ChatMessage` / `ToolCall.output` bytes stay intact.
5. Knob off leaves the request identical to the pre-noise copy after existing pruning.
6. Checkpoint and other non-coding request kinds keep complete evidence, matching existing pruning.

## Milestones

### M1 — Characterization tests
- Add focused tests for each noise class, mixed signal lines, protections, canonical history, Ctrl+O expansion, determinism, and the knob.
- Expected: tests fail until the reducer and request hook exist.

### M2 — Implementation
- Add `src/tool_noise.rs`, call it from `project_request`, and install the config knob.
- Expected: focused tests pass. Existing `context_pruning` tests still pass.

### M3 — Validation and harness
- `cargo fmt`, focused tests, `python3 scripts/check-change.py`.
- Record pre-existing clippy/test failures separately.

## Acceptance Criteria

- Each noise class is reduced on an older successful tool result in the request copy.
- Mixed content keeps non-noise lines.
- Errors, skills, withheld results, and the latest batch stay unchanged.
- Canonical history and Ctrl+O expanded layout still contain the original noise lines.
- Two reductions of the same input match.
- `tool_noise_reduction = false` leaves the request identical.
- Existing context pruning tests pass.
- Approvals, permissions, and sandbox code are untouched.

## Validation

Focused:
- `cargo test --locked --offline --bin ca -- tool_noise context_pruning --test-threads=1`
- `cargo fmt --all -- --check`
- `python3 scripts/check-change.py` with the new selectors plus existing pruning selectors

Completion:
- One PR against `main`. Do not merge.
- Full `./scripts/verify.sh` is not required for this bounded request-copy change.

Manual/visual:
- Not required. Ctrl+O coverage is the expanded `layout_tool_output` of canonical bytes.

Blocked checks:
- Record host clippy/install limits if they appear.

## Progress

- [x] Inspected request projection, MCP bounding, and pruning protections.
- [x] Characterization tests and reducer.
- [x] Request-copy hook and config knob.
- [x] Focused validation and PR.

## Decisions

- Decision: Apply noise reduction after existing request pruning, still inside `project_request`.
  Evidence: `PreparedModelRequest::new` already clones history and calls `project_request`.
  Consequence: Canonical history is never the slice being edited. Age-pruned markers stay markers.
- Decision: Default the knob on because the change is request-only.
  Evidence: User allowed default on.
  Consequence: Older noisy results shrink unless `[context] tool_noise_reduction = false`.
- Decision: Do not require `qualified_result` for noise reduction.
  Evidence: MCP names are excluded from qualification, and the task asks to include large MCP results.
  Consequence: Older successful MCP bodies can shrink. Latest MCP batches stay exact.

## Surprises and Discoveries

- `withheld_message` currently returns `Tool result was left unchanged.` Secret-scan MCP results use that text.
- Pyramid comment ceilings count `//` comments and do not count `///` / `//!`. New files start at ceiling 0 for `//` comments.

## Recovery and Rollback

Idempotence: reduction is a pure function of tool name and text. Re-running it on an already reduced request does not need to shrink further.
Recovery: revert the PR branch. No session or config migration is written.

## Completion Record

Changed files: `src/tool_noise.rs`, `src/context_pruning.rs`, `src/config.rs`, `src/main.rs`, harness docs.
Commands and results: `cargo fmt --all -- --check` passed. Focused `tool_noise` / `orc290_` / `graph_worker_` / `cold_request` tests passed. `python3 scripts/check-change.py` failed at pyramid on pre-existing `src/agent/subagent.rs` comments. Clippy `-D warnings` still fails on pre-existing findings outside this diff.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261218T215232Z-12749/report.json`
Remaining risks: request-copy reduction is heuristic. A signal line that names `node_modules/` as a path component is treated as generated-path noise.
Harness updates: CONTINUITY, NEXT_STEPS, TESTING, CONFIGURATION, USER_GUIDE, ARCHITECTURE, INDEX.
