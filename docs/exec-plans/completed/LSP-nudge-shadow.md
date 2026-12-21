# LSP-nudge-shadow — Record repeated symbol lookups while LSP is running

Status: COMPLETE
Owner/session: cursor/lsp-nudge-shadow-6661
Last updated: 2026-12-21

## Goal

When a model repeatedly looks up a symbol with `search_files` or shell `grep`/`rg`/`git grep` during one user turn, and a language server for that language is `Running`, append one digest-only shadow record for that turn. Nothing is shown to the model or the user.

## Non-Goals

- A visible reminder, model-message injection, transcript line, or tool-result change.
- Changing tool availability, approvals, `src/permission.rs`, sandbox code, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Activating `loop_guard::ExecutionHints` or `harness_hints::ExecutionHint`.
- Headless and service loops, which do not share the interactive `AppState` observation hook named for this change.

## Evidence and Current Behavior

- `src/lsp.rs` `is_lsp_tool` lists the six LSP tools. `src/tool_selection.rs` offers them only when `lsp_enabled`.
- `LspManager::status_snapshot` reports `LspServerPhase::{Lazy, Busy, Running, Failed}`. Language id and extensions live on the private server definition.
- `search_files` takes `pattern` and optional `path` (`SearchArgs` in `src/agent/registry.rs`). The pattern is a regular expression.
- Loop-guard observation already sees completed tool calls in `observe_execution_for_loop_guard_with_call` (`src/main.rs`). Experimental execution hints stay observation-only (`src/session_outcome.rs`, `src/harness_hints.rs`).
- `src/stuck_shadow.rs` is the append-only digest log pattern: opt-in flag, 64 KiB rotation, no raw evidence.
- Inferred: SWELSP-style waste is repeated identifier search while a matching server is already running. This change only records that pattern.

## Scope

Allowed files:
- `src/lsp_nudge_shadow.rs` (create)
- `src/lsp.rs` (read-only language snapshot)
- `src/main.rs` (module, arm, observe hook, identity test)
- `src/app.rs`, `src/panes.rs`, `src/config.rs`
- `docs/CONFIGURATION.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox modules, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- Tool schemas, approval classification, model request assembly

Runtime state affected:
- Optional `{session state}/lsp-nudge-shadow/{session}.jsonl` when `[agent] lsp_nudge_shadow` is true.
- Process-local counters on `AppState`. No session schema change.

Interfaces and dependencies:
- Reads tool name and arguments already passed to the loop-guard observer.
- Reads `LspManager` language and phase. Does not start a server.

## Design and Invariants

- Classify a lookup as symbol-like when the pattern is a bare identifier or `fn|def|class|struct|impl` plus one identifier.
- Count those lookups per identifier per user turn (`turn_lifecycle.generation`).
- At 3, and only when the matching language server phase is `Running`, append one JSONL record: timestamp, session id, turn id, identifier digest, count, server id, phase.
- Do not store the raw pattern, command, path, or file contents.
- One record per turn. Later lookups in that turn do not append again.
- Disabled flag, missing manager, `Lazy`, `Busy`, `Failed`, or no server for the language: write nothing.
- Log rotates at 64 KiB and keeps one previous file.
- Observation returns the same tool result and does not edit `state.messages`.

Language match:
- A path or glob extension selects servers whose extension list is empty or contains that extension.
- `rg --type` / `-t` selects servers whose `language_id` equals that type.
- With no path, glob, or type, a single configured server is the language. Several servers and no language clue: no record.

## Milestones

### M1 — Classifier and bounded log
- Create `src/lsp_nudge_shadow.rs` with classification, counting, and append-only rotation.
- Expected: identifier patterns classify; regex and plain text do not; threshold and per-turn cap hold.

### M2 — Hook and flag
- Add `[agent] lsp_nudge_shadow` default false.
- Arm the log beside `stuck_shadow` and observe from `observe_execution_for_loop_guard_with_call`.
- Expected: detection on leaves messages and tool results unchanged.

### M3 — Validation and harness
- Focused tests, `cargo fmt`, `python3 scripts/check-change.py`.
- Update continuity docs with actual results.

## Acceptance Criteria

- Bare identifiers and `fn|def|class|struct|impl <identifier>` classify; regex and plain text do not.
- Two related lookups write nothing; the third writes one record when the language server is `Running`.
- No record when LSP is disabled, the server is `Failed`, or no server is configured for the language.
- A fourth lookup in the same turn does not append a second record.
- The active log stays within its byte cap.
- With detection on, model request messages and tool results match the detection-off path.
- Existing `loop_guard`, `stuck_shadow`, and `lsp` tests still pass.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `python3 scripts/check-change.py` with the new selectors plus existing loop_guard, stuck_shadow, and lsp names

Completion:
- One `python3 scripts/check-change.py` run covering those selectors

Manual/visual:
- None. The log is not shown.

Blocked checks:
- Record clippy or pyramid failures that predate this diff.

## Progress

- [x] Read observation hook, LSP phase, and stuck-shadow log
- [x] Classifier, log, hook, and tests
- [x] Focused validation and harness notes

## Decisions

- Decision: Follow `stuck_shadow`: opt-in flag, default off, digest JSONL, no status hint.
  Evidence: User asked for shadow log only and named stuck-shadow as the pattern. Stuck-shadow already writes only when its flag is on.
  Consequence: Production stays silent until the flag is set. Tests arm the log directly.

- Decision: Count the same identifier, not every symbol-like search.
  Evidence: The record stores one identifier digest. Unrelated symbol searches in one turn are ordinary exploration.
  Consequence: Three lookups of `parse_config` can record. Three different identifiers do not.

- Decision: Record only `Running`, not `Lazy` or `Busy`.
  Evidence: User required a running server for that language.
  Consequence: A configured but unstarted server does not produce a record.

## Surprises and Discoveries

- `status_snapshot` exposes id and phase only. Language match needs a separate read of `language_id` and `extensions`.
- Headless observes the loop guard on its own path and is outside the named hook.

## Recovery and Rollback

Idempotence: re-running observation in one turn does not append a second record. Re-arming the log keeps the directory and flag.
Recovery: set `[agent] lsp_nudge_shadow` false, or revert the branch. The log directory can be deleted; it is not session state.

## Completion Record

Changed files: `src/lsp_nudge_shadow.rs`, `src/lsp.rs`, `src/main.rs`, `src/app.rs`, `src/panes.rs`, `src/config.rs`, `docs/CONFIGURATION.md`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`
Commands and results: focused `lsp_nudge_shadow_`, `stuck_shadow_`, `loop_guard`, and named `lsp` tests passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-change.py` failed at the pre-existing pyramid ceiling on `src/agent/subagent.rs`. Clippy failed on pre-existing findings outside this diff.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261221T132600Z-12390/report.json`
Remaining risks: headless and service loops do not share the interactive observation hook. A visible reminder stays a later change.
Harness updates: CONTINUITY, NEXT_STEPS, TESTING, ARCHITECTURE, CONFIGURATION, INDEX.
