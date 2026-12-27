# CTX-warm-cache-tool-offload — Warm-cache cost cutoff for old tool bodies

Status: COMPLETE
Owner/session: cursor/warm-cache-tool-offload-6b57
Last updated: 2026-12-27

## Goal

On a warm prompt-cache route with context pruning enabled, `project_request` offloads old successful tool bodies when Kalita's cost cutoff says later cached reads save more than rewriting the cached suffix. Cold and unknown routes keep the current behavior.

## Non-Goals

- Changing `project`, `reduce_request_noise`, keep-alive decisions, budgets, or `temperature`.
- Editing canonical history, the stored transcript, or provider replay items.
- Network price lookups, approval, sandbox, or permission changes.
- Changing cold spill naming, overwrite policy, or the 1024-byte floor.

## Evidence and Current Behavior

- `src/context_pruning.rs` `project_request` calls `offload_cold_tool_bodies` only when `prompt_cache_warm::temperature` is `Cold`. Warm and unknown routes skip that offload. Test: `cold_request_drops_saved_tool_bodies_and_a_warm_prefix_stays`.
- Cold offload skips bodies under 1024 bytes, the latest tool batch, and incomplete batches. It spills to `cold_spill_dir()` as `<sha256>.txt` and never overwrites.
- `project` separately omits old prunable results and protects the last two user turns (`keep_from`), a recent budget, frozen evidence, and incomplete batches.
- `src/prompt_cache_warm.rs` keeps `Rates` private. `install` loads prices only from `config.pricing` entries that include `cached_input_per_million_usd`. Default config has an empty pricing map.
- Built-in first-party cards exist in `pricing::OfficialPriceCatalog::seeded()`. Most routes still have no configured `[pricing]` table.
- `PreparedModelRequest::new` clones messages and calls `project_request`. Session id is not an argument.

## Scope

Allowed files:
- `src/prompt_cache_warm.rs`
- `src/context_pruning.rs`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- runtime config and sessions

Runtime state affected: request copies only, plus process-local sticky offload keys and spill files under the existing cold spill directory.

## Design and Invariants

- Add `cache_prices(provider, model)` that resolves `provider/model` first, then `model`.
- Warm offload runs only when temperature is Warm and pruning is enabled.
- A warm candidate must be a paired, complete, successful, prunable, qualified tool result of at least 1024 bytes, outside the latest and incomplete batches, not withheld/secret, not frozen, and older than the last two user turns.
- Kalita cutoff, integer `u128` math:
  - `gone = tokens - marker tokens`; `freed = sum(gone)`; `rest = suffix tokens - freed`
  - `delta = max(cache_write - cached, 0)`
  - `rewrite = rest * delta`
  - `savings = sum(gone * sent * cached)` with `sent` = assistant messages after the result
  - `again = total * cached + 200 * output + (freed / count) * cache_write`
  - `gain = savings - rewrite - again`; pick the cut with the largest positive gain
- Price order: configured `cache_prices`, then seeded official catalog, then a documented relative fallback (`cached=1`, `cache_write=12`, `output=50`). No network.
- Spill exactly as the cold path. Skip replacement if the write fails. Keep success on the marker.
- Sticky bounded keys, scoped by provider/model and the first user text, reapply earlier offloads so the cached prefix does not flip back.

## Milestones

### M1 — Price accessor
- `cache_prices` plus tests for exact route, model fallback, and missing prices.

### M2 — Warm cutoff
- Eligibility, cutoff, spill, sticky reapply, `project_request` wiring.

### M3 — Tests and harness
- Focused tests listed in Acceptance Criteria.
- Continuity and architecture notes.

## Acceptance Criteria

- Warm route, large old result, many sends, short suffix: body offloaded and spill file equals the body.
- Few sends: stays. Small result before a long suffix: stays.
- Unknown temperature and disabled pruning: unchanged.
- Unknown configured prices: seeded or relative fallback, as designed.
- Latest batch, incomplete batch, failed result, skill read, withheld/secret text, and recent results: never offloaded.
- Existing cold behavior still works. Decision is sticky. Canonical input is not mutated.
- `cache_prices` resolves `provider/model` then `model`.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca context_pruning`
- `cargo test --locked --offline --bin ca prompt_cache_warm`
- `cargo test --locked --offline --bin ca context`

Completion:
- Report pre-existing failures separately.
- Full `./scripts/verify.sh` is not required for this bounded request-copy change.

## Progress

- [x] M1 price accessor
- [x] M2 warm cutoff
- [x] M3 tests and harness

## Decisions

- Decision: Unknown configured prices use the in-process seeded catalog, then a conservative relative fallback.
  Evidence: `CaConfig::default().pricing` is empty, and `install` currently records a route only when cached-input pricing exists.
  Consequence: a warm route can still evaluate the cutoff without a `[pricing]` table. No network.

- Decision: Sticky keys use provider/model plus a digest of the first user text, because `project_request` has no session id.
  Evidence: `PreparedModelRequest::new` passes only kind, provider, and model.
  Consequence: later requests in the same conversation reapply earlier offloads without changing the request constructor.

## Surprises and Discoveries

- Temperature becomes Warm only after a priced route with a TTL has reported cached tokens. Unknown temperature stays a no-offload path.

## Recovery and Rollback

Idempotence: spill files are content-addressed and never overwritten. Re-running offload on a request copy is safe.
Recovery: revert the branch. Canonical sessions are untouched.

## Completion Record

Changed files: `src/prompt_cache_warm.rs`, `src/context_pruning.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. `cargo test --locked --offline --bin ca context_pruning` 22 passed. `prompt_cache_warm` 5 passed. `context` 179 passed. Pyramid failed on pre-existing `src/agent/subagent.rs` (64/61) and `src/main.rs` (230/228) comments. Clippy `--bin ca --no-deps -- -D warnings` failed on pre-existing findings in untouched files.
Artifacts: none.
Remaining risks: sticky keys are conversation-scoped because `project_request` has no session id. Relative fallback is used when neither config nor seeded catalog has prices. Live provider cache behavior was not run.
Harness updates: continuity, next steps, and architecture.
