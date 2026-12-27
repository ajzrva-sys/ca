# MEM-recall-manifest — Read-only `/memory recall` manifest

Status: COMPLETE
Owner/session: cursor/memory-recall-manifest-59c6
Last updated: 2026-12-27

## Goal

`/memory recall [query]` shows a read-only pager manifest of which scoped memory records prompt recall includes, which it leaves out, why, and the estimated token cost of each record.

## Non-Goals

- Changing prompt recall text, ranking, budgets, or hybrid fallback.
- Adding the manifest to model context.
- Contradiction suppression.
- Memory writes, model calls, or approval changes.
- Changing `/memory`, `/memory <filter>`, or `/memory export`.

## Evidence and Current Behavior

- `select_memory_for_query` (`src/memory.rs`) applies always-recall caps, BM25 query matching, and `MAX_INDEX_LINES` / `MAX_INDEX_BYTES`.
- `render_recall_index_for_query` renders that selection. `MemoryRecall::render_for_query` is the lexical prompt path.
- `MemoryRecallReason::{Always, Query, HybridQuery}` and `MemoryRecallMatch` exist internally and are not shown to the user.
- `memory_search` uses the same selector with always-recall off, then `limit` and `MAX_SEARCH_RESULT_BYTES`.
- `/memory [filter|export <path>]` opened the manager or export. `CommandId::Memory` is in `src/main.rs`.
- `learning::sanitized_recall_text` returns `None` for private or secret-looking text.
- Token estimates use `context::estimate_text_tokens`.

## Scope

Allowed files:
- `src/memory.rs`
- `src/main.rs`
- `src/tui/commands.rs`
- `src/tui/FEATURE_MAP.md`
- `docs/images/tui-help.txt`
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- prompt assembly besides reading existing recall output in tests

Runtime state affected: none. The command is read-only and opens the pager.

## Design and Invariants

- `recall_manifest` reuses the same selection functions as prompt recall. It does not reimplement BM25 ranking.
- Included records are the records `render_recall_index_for_query` actually renders for that scope and query.
- Empty query reports always-recall only, matching `select_memory_for_query` with no query terms.
- Disabled recall scopes stay out of the included set.
- Previews use `sanitized_recall_text`. Rejected records have no preview text.
- Computing a manifest does not change `render_for_query` output.
- `/memory recall` is parsed before the existing filter path.

## Milestones

### M1 — Manifest selection
- Add `recall_manifest` and focused tests for included-set equality, exclusion reasons, tokens, sanitization, and unchanged prompt output.

### M2 — Command and help
- Parse `/memory recall [query]`, show the pager, update FEATURE_MAP and command usage.

## Acceptance Criteria

- Manifest included ids equal the records rendered by `render_recall_index_for_query` for several queries.
- Count cap, byte cap, and no-query-match exclusions report those reasons.
- Token totals equal the sum of per-record `estimate_text_tokens` values.
- Prompt recall output is byte-identical after computing a manifest.
- Sanitization-rejected records are not previewed.
- `/memory recall x`, `/memory export p`, and `/memory filter` keep distinct routes.

## Validation

Focused:
- `cargo fmt --all -- --check` passed.
- `cargo test --locked --offline --bin ca memory` passed: 91 tests, including the new manifest, parsing, and command-route tests.
- `cargo test --locked --offline --bin ca memory_command` passed: 2 tests.
- `cargo test --locked --offline --bin ca every_command_id_is_one_feature_map_row` passed.

Completion:
- Focused coverage only. Full `./scripts/verify.sh` was not run.

Manual/visual:
- Pager text is covered by `render_recall_manifest` assertions. A live TUI session was not run.

Blocked checks:
- `python3 scripts/check-pyramid.py` failed on pre-existing `src/agent/subagent.rs` comments (64, ceiling 61) and `src/main.rs` comments (230, ceiling 228).
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files.
- `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.

## Progress

- [x] M1 manifest and tests
- [x] M2 command, help, and feature map

## Decisions

- Decision: lexical prompt recall is the manifest included set.
  Evidence: tests require equality with `render_recall_index_for_query`. Hybrid needs a local embedding call, and this command makes no model calls.
  Consequence: hybrid reasons are reported only when caller-supplied semantic scores are passed into the pure function.

## Surprises and Discoveries

- Always-capped records can still enter recall through query matching, because they are not inserted into `selected_ids`.
- `AppState::new` has no workspace roots, so the command-route test must discover a temporary workspace before `/memory export p` can queue.

## Recovery and Rollback

Idempotence: the command only reads in-memory records and opens the pager.
Recovery: revert the branch commits. No memory files or config are written.

## Completion Record

Changed files: `src/memory.rs`, `src/main.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `docs/images/tui-help.txt`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. Focused `memory` tests passed (91). Command parsing, pager routing, and feature-map tests passed. Pyramid and Clippy failed on pre-existing findings. Full verify and install were not run.
Artifacts (receipt paths, logs): local focused Cargo test output.
Remaining risks: hybrid recall is not invoked by `/memory recall` because that path would need a local embedding call. Live TUI pager layout was not opened.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`.
