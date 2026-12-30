# CTX-rent-or-buy-cache-offload — Warm-cache rent-or-buy cutoff for stale tool bodies

Status: ACTIVE
Owner/session: cloud agent
Last updated: 2026-12-28

## Goal

On a warm prompt cache, `ca` offloads stale tool bodies to disk links only when a conservative rent-or-buy calculation shows that expected future cached-read savings strictly exceed the one-time prefix rewrite cost. Cold-cache offload stays as it is.

## Non-Goals

- Copying Kalita source. The idea is a cache-aware unload cutoff; the implementation uses `ca` rates and types.
- Changing keep-alive warming, compaction, session format, approvals, or canonical history.
- Offloading on an unknown cache temperature or an unpriced route.
- A second executor, self-improvement runtime, or desktop control.

## Evidence and Current Behavior

- `src/context_pruning.rs` `project_request` offloads stale tool bodies only when `prompt_cache_warm::temperature` is `Cold`. Warm and unknown routes skip offload so a warm prefix stays intact.
- `offload_cold_tool_bodies` writes bodies of at least 1024 bytes to `{temp}/ca-cold-tool-bodies/{sha256}.txt`, replaces the request copy with a path marker, keeps the latest tool batch and incomplete batches, and does not edit the stored transcript.
- `src/prompt_cache_warm.rs` already prices cache reads and rewrites from `WarmRates` (`cached_input_per_million_usd` and `cache_write_input_per_million_usd`, falling back to input price).
- Kalita `crates/kalita-core/src/plan.rs` decides whether replacing old command outputs with file links saves more than the cache rewrite. This task borrows that rent-or-buy idea. It does not copy that planner.
- `src/context_pruning.rs` does not log pruning decisions. The cutoff is a pure helper with unit tests.
- Comment ceiling for `src/context_pruning.rs` is 6. New notes in that file must be doc comments.

## Scope

Allowed files:
- `src/prompt_cache_warm.rs`
- `src/context_pruning.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- Session format, approval, permission, TUI
- User runtime config/session state

Runtime state affected: request copies and the existing temp spill directory only.

## Design and Invariants

1. Cold cache: offload eligible stale bodies exactly as today.
2. Unknown temperature: skip offload, as today.
3. Warm cache: estimate saved tokens and rewrite-suffix tokens, look up the route `WarmRates`, and offload only when `rent_or_buy_cutoff` reports that future cached-read savings strictly exceed rewrite extra cost.
4. Remaining-turn horizon is the constant `RENT_OR_BUY_HORIZON_TURNS = 8`. That underestimates a continuing coding session.
5. Rewrite extra cost is `rewrite_tokens * max(rewrite_rate - read_rate, 0)`. Rewrite tokens are the request suffix from the first eligible stale body through the end, counted before replacement.
6. Missing rates, zero saved tokens, or a non-strict comparison skip warm offload.
7. Latest batch, incomplete batches, bodies under 1024 bytes, disk-link identity, and deterministic replay stay unchanged.
8. Canonical history is never edited.
9. `offload_cold_tool_bodies(..., cold: bool)` keeps its current meaning for existing tests: `false` skips, `true` offloads.

## Milestones

### M1 — Pure cutoff
- Add `rent_or_buy_cutoff` and rate lookup in `src/prompt_cache_warm.rs`.
- Unit tests for savings-win, rewrite-win, equality, zero tokens, and zero horizon.

### M2 — Warm offload gate
- `project_request` consults temperature, rates, and the cutoff.
- Warm offload uses the same disk-link path as cold offload.
- Tests for warm pay, warm skip, cold intact, unknown skip, and protected recent turns.

### M3 — Validate
- Focused tests, `cargo fmt --all -- --check`, clippy on the `ca` binary, release build.

## Acceptance Criteria

- Cold requests still replace stale bodies with disk links and keep the latest batch.
- Warm requests offload when 8 future cached reads of the saved tokens cost more than rewriting the suffix.
- Warm requests skip when rewrite extra cost is greater than or equal to those savings.
- Unknown temperature and unpriced warm routes skip offload.
- Existing `cold_request_drops_saved_tool_bodies_and_a_warm_prefix_stays` still passes.
- Canonical messages are not mutated by the request projection.

## Validation

Focused:
- `cargo test --locked --offline --bin ca rent_or_buy`
- `cargo test --locked --offline --bin ca cold_request_drops_saved_tool_bodies`
- `cargo test --locked --offline --bin ca warm_cache_offload`
- `cargo fmt --all -- --check`
- `python3 scripts/check-change.py` with those selectors, plus `--release` when the focused tests pass

Completion:
- `./scripts/verify.sh` is not required for this bounded pruning change unless focused coverage is insufficient.

Manual/visual:
- None. Request-copy behavior is covered by unit tests.

Blocked checks:
- Record pyramid or clippy failures that already exist on untouched files.

## Progress

- [x] Read current offload, cache pricing, and Kalita planner idea
- [x] Pure cutoff and rate lookup
- [x] Warm-cache gate in request projection
- [x] Focused tests and format
- [x] Harness notes and PR

## Decisions

- Decision: Keep cold offload unconditional and apply rent-or-buy only on a warm cache.
  Evidence: Current code already treats cold as free rewrite; the user asked to keep that path.
  Consequence: Unknown and unpriced warm routes stay conservative and skip.
- Decision: Use a fixed 8-turn horizon rather than Kalita's historical `sent` count.
  Evidence: The user asked for expected future savings and a conservative remaining-turn estimate. `project_request` has no session-length forecast.
  Consequence: Warm offload happens only when even a short continuation would repay the rewrite.
- Decision: Require savings strictly greater than rewrite cost.
  Evidence: The user asked to offload only when the condition clearly favors offloading.
  Consequence: A break-even tie keeps the warm prefix.

## Surprises and Discoveries

- Kalita's warm `kept` term is historical carry cost (`gone * sent * cached`). This change uses future cached-read savings, as specified.

## Recovery and Rollback

Idempotence: request projection can run again on a fresh copy of canonical history. Spill files are content-addressed and reused.
Recovery: revert the branch. No session schema change.

## Completion Record

Changed files: `src/prompt_cache_warm.rs`, `src/context_pruning.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, this plan.
Commands and results: focused `rent_or_buy`, `warm_cache_offload`, `cold_request_drops_saved_tool_bodies`, `cold_cache_offload_ignores_rent_or_buy`, 18 `context_pruning`, and 9 `prompt_cache_warm` tests passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-change.py --release` receipt `scratch/check-change/runs/20261228T134153Z-16699/report.json` failed at the pre-existing pyramid comment ceilings. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on pre-existing findings outside this diff. `cargo build --locked --offline --release --bin ca --all-features` finished; `ca --version` printed `ca 0.1.225`.
Artifacts (receipt paths, logs): `scratch/check-change/runs/20261228T134153Z-16699/report.json`
Remaining risks: the eight-turn horizon is a conservative constant, not a live session forecast. Unpriced warm routes skip offload. `./scripts/verify.sh` was not run. Install was blocked: no `codesign` and no installed `ca`.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, and `docs/.INDEX.md`.
