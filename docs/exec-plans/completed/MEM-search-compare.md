# MEM-search-compare — Read-only memory search rank inspector

Status: COMPLETE
Owner/session: cursor/memory-search-compare-4fbf
Last updated: 2027-01-01

## Goal

`/memory search <query> --compare` and `ca memory search <query> --compare --json` show the top-k BM25, semantic, and hybrid rankings that `src/memory.rs` already computes, with rank, score, and relevance drop-off. The inspector never writes memories or ranking config.

## Non-Goals

- Changing prompt recall, `memory_search` tool ranking, hybrid fusion, or embedding configuration.
- Writing memory stores, starting a download, or mutating `[memory]`.
- Copying chunkray source. The comparison idea is reimplemented against ca's own selectors.
- Approvals, sandbox, `src/permission.rs`, or `evaluate_harness`.

## Evidence and Current Behavior

- `src/memory.rs` ranks query matches with BM25 in `rank_memory_for_query_with_always`. `memory_search` uses that selector with always-recall off.
- Prompt recall uses `select_hybrid_memory` when local embeddings succeed, and falls back to lexical BM25 otherwise.
- Semantic scores come from `[memory.local_hybrid]` through `MemoryRecall` and a managed local embedding runtime. Default config leaves that unset.
- `/memory recall [query]` is a read-only inclusion manifest. It does not compare BM25, semantic, and hybrid lists.
- `ca memory` currently exposes only `benchmark` over an offline fixture. It does not search live stores.
- `parse_memory_command` routes `recall`, `export`, and everything else to the manager.

## Scope

Allowed files:
- `src/memory.rs`
- `src/memory_benchmark_cli.rs`
- `src/main.rs`
- `src/tui/commands.rs`
- `src/tui/FEATURE_MAP.md`
- `src/tui/render_tests.rs`
- `src/memory_search_compare_command_tests.rs`
- `src/snapshots/ca__memory__tests__memory_search_compare_without_embeddings.snap`
- `src/tui/snapshots/ca__tui__render_tests__memory_search_compare.snap`
- `docs/images/tui-help.txt`
- `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- ranking constants, store write paths, hybrid fallback used by prompt assembly

Runtime state affected: none. Stores and config are opened read-only. A configured local embedding runtime may be started for scoring and then dropped with the inspector process or TUI worker.

Interfaces and dependencies:
- TUI: `/memory search <query> --compare [--k N]`
- CLI: `ca memory search <query> --compare [--json] [--k N] [--profile NAME]`

## Design and Invariants

- BM25 top-k reuses the existing lexical selector with always-recall off, then the same cross-scope sort as `memory_search`.
- Semantic top-k uses cosine scores from the configured local runtime. If embeddings are not configured, or scoring fails, the report says semantic is unavailable and names the reason.
- Hybrid top-k is the ranking ca actually uses: reciprocal-rank fusion when semantic scores exist, otherwise the same BM25 list as the lexical fallback. Fusion uses only scores at or above the configured minimum similarity, matching prompt recall.
- Each result carries rank, score, drop from the previous rank, drop from the top score, and score relative to the top hit.
- Previews use `sanitized_recall_text`. Rejected text is withheld.
- Computing a comparison does not change `render_for_query` output or store bytes.
- CLI config load uses `ConfigStore::for_process_only_load` so a missing config file is not created.

## Milestones

### M1 — Comparison core
- Add `compare_memory_search`, drop-off, text and JSON renderers, and unit tests that fail before the functions exist.

### M2 — TUI and CLI
- Parse `/memory search … --compare`, open the pager, add `ca memory search`, update help and the feature map.
- Snapshot the rendered inspector. Command-route tests live in a small module, not `src/main.rs` `mod tests`.

## Acceptance Criteria

- BM25 ids and scores match the existing lexical selector for the same query.
- Without semantic scores, the report says semantic is unavailable and hybrid equals BM25.
- With semantic scores, hybrid ids match `select_hybrid_memory` query hits.
- Drop-off is zero at rank 1 and equals the score delta after that.
- Store digests and prompt recall text stay unchanged after a comparison.
- `/memory recall`, `/memory export`, and `/memory <filter>` keep their routes.
- CLI `--json` emits the same ranks and reports `read_only: true`.

## Validation

Focused:
- `cargo test --locked --offline --bin ca memory_search_compare`
- `cargo test --locked --offline --bin ca memory_command`
- `cargo test --locked --offline --bin ca every_command_id_is_one_feature_map_row`

Completion:
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo test --locked --offline --bin ca`

Manual/visual:
- Snapshot of the pager text. Live TUI was not opened.

Blocked checks:
- Live TUI was not opened.
- `./scripts/verify.sh` was not run.

## Progress

- [x] M1 comparison core
- [x] M2 TUI, CLI, snapshots

## Decisions

- Decision: hybrid without embeddings is the BM25 list, because that is the ranking ca uses on fallback.
  Evidence: `render_for_query_async` returns lexical recall when local hybrid is missing, cold, or slow.
  Consequence: the inspector labels that list `lexical fallback` rather than inventing a fused ranking.

## Surprises and Discoveries

- `ca memory` currently never opens live stores. Search is a new subcommand beside `benchmark`.

## Recovery and Rollback

Idempotence: the inspector only reads records and config.
Recovery: revert the branch commits. No memory files or ranking config are written.

## Completion Record

Changed files: `src/memory.rs`, `src/memory_benchmark_cli.rs`, `src/main.rs`, `src/memory_search_compare_command_tests.rs`, `src/tui/commands.rs`, `src/tui/FEATURE_MAP.md`, `src/tui/render_tests.rs`, `src/snapshots/ca__memory__tests__memory_search_compare_without_embeddings.snap`, `src/tui/snapshots/ca__tui__render_tests__memory_search_compare.snap`, `docs/images/tui-help.txt`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo build --locked --offline --bin ca` finished. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused `memory_search_compare` passed (9). `memory_command` passed (2). `every_command_id_is_one_feature_map_row` passed. `cargo test --locked --offline --bin ca` finished 5009 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py --selector memory_search_compare` passed pyramid, focused tests, and format, then failed lint on pre-existing `crates/ca-automation` findings.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20270101T234928Z-36223/report.json`.
Remaining risks: configured embeddings start a local runtime for scoring. The TUI path waits on that worker. Live TUI was not opened.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`.
