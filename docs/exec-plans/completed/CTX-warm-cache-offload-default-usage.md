# CTX-warm-cache-offload-default-usage — Default-config warm offload from observed cache usage

Status: COMPLETE
Owner/session: cursor/warm-cache-tool-offload-6b57
Last updated: 2026-12-27

## Goal

Under default configuration, `project_request` runs the warm-cache cost cutoff after the provider reports cached tokens. Keep-alive, Cold offload, and keep-alive budgets stay unchanged.

## Non-Goals

- Enabling cache keep-alive requests.
- Changing `temperature()`, Cold offload, keep-alive decisions, or budgets.
- Changing `project` or `reduce_request_noise`.
- Editing canonical history, permission, sandbox, or harness evaluation.

## Evidence and Current Behavior

- `prompt_cache_warm::install` registers a route only when `config.pricing` has `cached_input_per_million_usd`.
- `set_route` stores TTL zero unless `model_prompt_cache.<key>.ttl_seconds` is present.
- `temperature()` returns Unknown when TTL is zero or cached tokens are zero.
- `project_request` runs `offload_warm_tool_bodies` only for `Temperature::Warm`.
- Default `CaConfig.pricing` is empty, so the pricing fallback never runs on a default install.
- `note_usage` already records cached tokens on `provider/model` even when install registered nothing. `decide` still skips keep-alive when TTL is unknown.

## Scope

Allowed files:
- `src/prompt_cache_warm.rs`
- `src/context_pruning.rs`
- `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: request copies only, plus process-local observed-cache and sticky offload state.

## Design and Invariants

- Keep `temperature()`, `install` keep-alive registration, `decide`, and budgets unchanged.
- Record observed cached usage from `note_usage`.
- For the offload decision only, treat a route as warm when cached tokens were observed and the observation is still inside a TTL.
- Use configured `model_prompt_cache.<provider/model>.ttl_seconds` when present. Otherwise use `OFFLOAD_DEFAULT_TTL` of 300 seconds. That default is conservative: warm offload stops before a longer-lived cache would still be assumed live, and expiry does not start Cold offload.
- If no cached usage has been observed, leave the request unchanged.
- Disabled context pruning still skips warm offload.
- Explicit priced+TTL routes keep the existing Warm/Cold `temperature()` path.

## Milestones

### M1 observed warm offload

Work: separate offload observation from keep-alive temperature.
Result: default config plus cached usage can offload; keep-alive still skips.

### M2 tests and harness

Work: regression tests, fmt, focused tests, continuity.
Result: default-config offload, no-usage skip, and unchanged keep-alive are covered.

## Acceptance Criteria

- Default config with observed cached tokens offloads an eligible old tool result through `project_request`.
- Default config without observed cached usage does not offload.
- Keep-alive still skips with unknown TTL after that observation.
- Disabled pruning still skips warm offload.
- Existing Cold and configured Warm tests still pass.

## Validation

```sh
cargo fmt --all -- --check
cargo test --locked --offline --bin ca context_pruning -- --test-threads=1
cargo test --locked --offline --bin ca prompt_cache_warm -- --test-threads=1
cargo test --locked --offline --bin ca context -- --test-threads=1
```

## Recovery and Rollback

Revert the branch. Canonical sessions are untouched.

## Progress

- [x] M1 observed warm offload
- [x] M2 tests and harness

## Completion Record

Changed files: `src/prompt_cache_warm.rs`, `src/context_pruning.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. `cargo test --locked --offline --bin ca context_pruning` 23 passed. `prompt_cache_warm` 6 passed. `context` 180 passed. Pyramid failed on pre-existing `src/agent/subagent.rs` (64/61) and `src/main.rs` (230/228) comments.
Artifacts: none.
Remaining risks: the 300-second offload TTL is a conservative default, not a measured provider TTL. Live provider cache behavior was not run.
Harness updates: continuity, next steps, and architecture.
