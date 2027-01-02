# SEC-execute-code-sandbox — Keep nested `execute_code` tools and compile inside the parent sandbox

Status: COMPLETED
Owner/session: cursor/execute-code-sandbox-gaps-6fe1
Last updated: 2027-01-01

## Goal

A nested `ca_tool("run_command", ...)` from `execute_code` uses the parent call's sandbox mode, so a required parent cannot write outside workspace roots. Model-written Rust cannot read host files through compile-time include or env macros, and `rustc` is a resolved absolute trusted compiler rather than an arbitrary `RUSTC` value.

## Non-Goals

- Editing `src/permission.rs`, loosening sandbox policy, or changing `evaluate_harness`.
- Skipping or auto-granting an approval. Nested calls that need a prompt still return an error.
- Widening nested network beyond the current forced-off policy.
- Changing session format, TUI, or other in-flight PR topics.

## Evidence and Current Behavior

- `src/execute_code.rs` `stub_result` calls `execute_from_script(..., SandboxMode::Off, false, ...)`. Nested `run_command` therefore takes the unsandboxed `/bin/sh -c` path in `src/sandbox.rs` `prepare_shell` / `prepare_process_with_denied_paths` when mode is not `Required`.
- The `execute_code` description in `src/agent/registry.rs` says the program runs under the same sandbox as `run_command`. Default config is `sandbox_mode=required`.
- The compiled script binary already receives the outer `sandbox_mode`. Nested stubs do not.
- Nested `network_allowed` is currently forced `false`. Keep that.
- `compile_program` uses `std::env::var("RUSTC")` and an unsandboxed host `rustc`. `include_str!` / `include_bytes!` / `include!` can read host files at compile time. `env!` / `option_env!` can read host environment at compile time.
- Linux confinement tests spawn the real `ca` helper through `src/test_ca_bin.rs`.

## Scope

Allowed files:
- `src/execute_code.rs`
- `src/agent/registry.rs` (tool description only)
- `docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`
- `src/sandbox.rs`, `src/linux_sandbox.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`

Runtime state affected: none persisted.

## Design and Invariants

- Pass the outer `sandbox_mode` into stub execution. Nested network stays `false`.
- Approvals stay on the existing script path: a call that needs a prompt returns `approval required`.
- Reject `include`, `include_str`, `include_bytes`, `env`, and `option_env` macro invocations in the user script with a token scan that skips comments and strings and accepts paths such as `::core::include_str!` and `std::include_bytes!`.
- Resolve `rustc` once to an absolute compiler path. Ignore `RUSTC`. Prefer `$sysroot/bin/rustc` after `rustc --print sysroot`.
- When the parent sandbox is `Required`, compile with that sandbox: compile directory writable; workspace, rustc sysroot, cargo home, and rustup home read-only; network off.
- `Off` and `policy-only` keep unsandboxed compile, matching `run_command`.

## Milestones

### M1 — Characterization
- Add tests that fail on the current tree: nested required `run_command` write outside workspace; `include_str!` of a host secret.
- Record the failing command output.

### M2 — Implementation
- Pass sandbox mode through stubs.
- Reject forbidden macros.
- Resolve trusted `rustc` and compile under the parent sandbox when required.
- Update the tool description and user docs.

### M3 — Validation
- Focused tests, fmt, pyramid, clippy `--bin ca --no-deps`, build, full `cargo test --locked --offline --bin ca`.

## Acceptance Criteria

- With parent `SandboxMode::Required` on Linux with confinement, nested `run_command` cannot create a file outside workspace roots. A write inside the workspace still succeeds.
- Nested network stays off.
- `include!` / `include_str!` / `include_bytes!` / `env!` / `option_env!` in the user script fail before compile, including whitespace and `std::` / `::core::` paths.
- Compile does not honor an arbitrary `RUSTC` path.
- Existing `execute_code` tests still pass.
- Approvals, `src/permission.rs`, sandbox policy, and `evaluate_harness` stay unchanged.

## Validation

Focused:
- `cargo test --locked --offline --bin ca execute_code`
- named tests in `TESTING.md`

Completion:
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo build --locked --offline --bin ca`
- `cargo test --locked --offline --bin ca`

Manual/visual: none. CLI/TUI only; no visual change.

Blocked checks: `bash tools/bug257_install.sh` if this host has no `codesign` or installed `ca`. `./scripts/verify.sh` is not required for this focused sandbox fix.

## Progress

- [x] M1 failing tests recorded
- [x] M2 implementation
- [x] M3 validation

## Decisions

- Decision: Keep nested network forced off.
  Evidence: current `stub_result` passes `false`; the review asked to keep that.
  Consequence: a nested tool cannot gain network even if the parent `execute_code` had it.

- Decision: Scan only the user script, not the generated host wrapper.
  Evidence: the wrapper is host-written and contains no include macros.
  Consequence: model source cannot hide a macro in the wrapper.

## Surprises and Discoveries

- Literal `>` writes outside the workspace are already rejected by `reject_unapproved_shell_writes`. The nested confinement test uses a Python write so the OS sandbox is the control under test.
- Ordinary inherited jobs grant `/tmp` writable (`src/jobs.rs` `extend_sandbox_roots`). A nested write under `/tmp` is not a confinement proof. The regression writes under `/var/tmp`.
- Before the fix, `cargo test --locked --offline --bin ca execute_code -- --test-threads=1` failed 2: `execute_code_rejects_include_str_of_a_host_file` leaked `HOST_SECRET_VALUE`, and the nested required sandbox test wrote outside the workspace (`OUT exit code: 0`).

## Recovery and Rollback

Idempotence: tests use temp directories and do not touch user config. Re-running the focused tests is safe.
Recovery: revert the branch commits. No install is required for the source change.

## Completion Record

Changed files: `src/execute_code.rs`, `src/agent/registry.rs`, `docs/USER_GUIDE.md`, `docs/CONFIGURATION.md`, `ARCHITECTURE.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results: Characterization `cargo test --locked --offline --bin ca execute_code -- --test-threads=1` failed 2 before the fix. After the fix, focused `execute_code` tests passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. `cargo build --locked --offline --bin ca` finished. `cargo test --locked --offline --bin ca` finished 5006 passed, 0 failed, 44 ignored. `python3 scripts/check-change.py` receipt `scratch/check-change/runs/20270101T211043Z-45053/report.json` passed pyramid, eight focused selectors (8 passed), and format, then failed lint on pre-existing `crates/ca-automation` findings. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: none
Remaining risks: a `macro_rules!` body can still name `include_str` as an ident and add `!` at expansion; the token scan rejects a direct `include_str!` invocation. Nested network stays forced off.
Harness updates: CONTINUITY, NEXT_STEPS, USER_GUIDE, CONFIGURATION, ARCHITECTURE, INDEX, TESTING.
