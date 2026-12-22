# SSH-batch-controlmaster — Batch remote SSH commands and reuse connections

Status: COMPLETE
Owner/session: cursor/ssh-batch-controlmaster-4f98
Last updated: 2026-12-22

## Goal

One `ssh_operation` call can run a sequence of remote commands in a single `/usr/bin/ssh` invocation, every command in that batch is inspected by the same permission and approval rules as a single command, and the SSH client reuses a private ControlMaster connection when the host supports it.

## Non-Goals

- Do not loosen `src/permission.rs`, sandbox policy, or `crates/ca-automation/src/self_improvement/harness.rs`.
- Do not skip, auto-grant, or combine away an approval.
- Do not add a GUI, change user SSH config, or print credentials.
- Do not install a binary on this Linux cloud host.
- Do not treat Grok provider errors as part of this change unless a schema defect in `ssh_operation` is the cause.

## Evidence and Current Behavior

- `src/mediated_ops.rs` `SshOperation` accepts one `command: String`. `run_ssh` always starts `/usr/bin/ssh` with `BatchMode=yes`, `ConnectTimeout=8`, `ForwardAgent=no`, and `ClearAllForwardings=yes`. There is no `ControlMaster`, `ControlPersist`, or `ControlPath`.
- `plan_ssh` pins `-F /dev/null` for child mediation. `run_ssh` uses the process SSH config. Both spawn a fresh client per call.
- `src/agent/registry.rs` describes `ssh_operation` as "Run one admitted SSH command...".
- `src/permission.rs` `evaluate_explained` splits compound `run_command` strings and applies `tighten_shell`. `ssh_operation` currently takes the generic single-invocation path and does not inspect each remote command.
- `auto_review_safe_invocation` rejects `ssh_operation` because the tool has the Network capability. Allowlist still asks. RunEverything still goes through broker Deny/Ask ceilings.
- `prompts/system_prefix.md` tells the model to batch independent read-only searches. It does not mention remote SSH batching. `src/harness_guidance.rs` requires the existing repository-work paragraph to remain unique.
- User screenshot: seven sequential `ssh_operation` calls in one turn, each launching `/usr/bin/ssh`.
- `python3 scripts/check-pyramid.py` currently fails on the pre-existing `src/agent/subagent.rs` comment count (64, ceiling 61). That file is out of scope.

## Scope

Allowed files:
- `src/mediated_ops.rs`
- `src/permission.rs`
- `src/agent/registry.rs`
- `src/child_mediation.rs` only if `plan_ssh` argument shape requires it
- `prompts/system_prefix.md`
- `src/main.rs` only for the exact system-prompt snapshot if the prefix text changes
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md` if the source map needs the SSH owner
- this plan, then `docs/exec-plans/completed/`

Forbidden files/areas:
- `src/sandbox.rs`
- `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- user runtime config, sessions, credentials, installed binaries

Runtime state affected: tests may create a private ControlPath directory under the process temp dir. No saved profile or session is changed.

Interfaces and dependencies: `ssh_operation` JSON schema, `/usr/bin/ssh`, OpenSSH multiplexing options.

## Design and Invariants

- Keep `command: String` working. Add optional `commands: Vec<String>` and optional `stop_on_error` defaulting to true.
- At least one non-empty command is required. Empty entries are rejected.
- A batch becomes one remote script with labeled begin/end markers and per-command status. A single `command` with no `commands` keeps the previous remote argv.
- `plan_ssh` and `run_ssh` share the same remote command text.
- Every command is checked for `ProxyCommand` and for the existing `command_requires_deny` / `command_requires_ask` / yolo-residual floors.
- `evaluate_explained` for `ssh_operation` evaluates the full invocation and each command as its own `ssh_operation`. The strictest outcome wins. Deny stays Deny. Ask stays Ask. An exact invocation grant cannot hide a deny-floor command.
- Batching never turns Ask or Deny into Allow.
- ControlMaster=auto, ControlPersist=60, ControlPath under a per-uid 0700 directory. If the directory is missing, unowned, group/world accessible, or multiplexing fails before the remote command runs, retry without multiplexing.
- Stale control sockets in that private directory are removed. Live sockets stay until ControlPersist expires.
- Tool description and system prompt tell the model to combine related sequential remote commands into one `ssh_operation`.

## Milestones

### M1 — Characterization tests
- Add focused tests for single-command compatibility, batch formatting, per-command permission inspection, and ControlMaster argument generation.
- Expected: new tests fail on the current tree for missing batching and multiplexing.
- Validation: `cargo test --locked --offline --bin ca ssh_operation_ -- --test-threads=1` plus the new permission names.

### M2 — Implementation
- Batch execution, permission inspection, ControlMaster reuse with fallback, tool description, and prompt guidance.
- Expected: the new tests pass. Existing `typed_operations_pin_argv_and_reject_host_credentials` still passes.
- Validation: same focused tests, `cargo fmt --all -- --check`.

## Acceptance Criteria

- A payload with only `command` still plans and runs as today, aside from optional multiplexing flags.
- A payload with `commands` produces one SSH remote argument that contains every command and labeled markers.
- `evaluate("ssh_operation", batch_with_deny_floor_command, ...)` is Deny.
- `evaluate("ssh_operation", batch_with_ask_floor_command, ...)` is Ask unless an exact invocation grant covers that full payload, and a deny-floor command still Deny.
- A tool-level Allow on `ssh_operation` does not Allow a batch whose later command is deny-floor or ask-floor.
- Planned SSH args include ControlMaster/ControlPersist/ControlPath when the private directory is usable, and a fallback argument list omits those options.
- The system prefix still contains the harness BASELINE paragraph once, and now tells the model to batch related remote SSH commands.

## Validation

Focused:
- `cargo fmt --all -- --check`
- `cargo test --locked --offline --bin ca ssh -- --test-threads=1`
- `cargo test --locked --offline --bin ca permission -- --test-threads=1`
- `cargo test --locked --offline --bin ca tools -- --test-threads=1`

Completion:
- `python3 scripts/check-change.py` with the new selectors, if the environment can run it.
- `python3 scripts/check-pyramid.py` (pre-existing subagent comment failure recorded separately).

Manual/visual: none. This is not a TUI layout change.

Blocked checks:
- Live SSH to a user host.
- macOS install / codesign.
- Full `./scripts/verify.sh` unless focused coverage is insufficient.

## Progress

- [x] Inspect current SSH, permission, and prompt paths.
- [x] Land failing characterization tests.
- [x] Implement batching, inspection, multiplexing, and guidance.
- [x] Record focused test results.

## Decisions

- Decision: Keep `command` and add `commands` rather than replacing the field.
  Evidence: registry lock samples and existing callers send `command`.
  Consequence: schema stays backward compatible.
- Decision: Inspect every remote command in `permission::evaluate_explained`.
  Evidence: approval prepare uses that function; execution-time checks would be too late.
  Consequence: `src/permission.rs` is tightened, not loosened.
- Decision: Fall back to a non-multiplexed client when the control directory is unsafe or mux setup fails before remote output.
  Evidence: child sandboxes and hosts without a writable private temp dir still need SSH.
  Consequence: connection reuse is best-effort and never a hard requirement.

## Surprises and Discoveries

- `plan_ssh` disables user SSH config with `-F /dev/null`, while `run_ssh` does not. Multiplexing flags are passed explicitly so both paths can reuse a connection.
- No ControlMaster support exists anywhere in `src/`.

## Recovery and Rollback

Idempotence: tests and the private control directory can be recreated. Do not delete unrelated `/tmp` sockets.
Recovery: revert the feature branch. Control sockets expire with ControlPersist.

## Completion Record

Changed files: `src/mediated_ops.rs`, `src/permission.rs`, `src/agent/registry.rs`, `src/main.rs`, `prompts/system_prefix.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, this plan.
Commands and results: `cargo fmt --all -- --check` passed. `cargo test --locked --offline --bin ca ssh -- --test-threads=1` passed 11. `cargo test --locked --offline --bin ca tools -- --test-threads=1` passed 148 with `RUST_MIN_STACK=33554432`. `cargo test --locked --offline --bin ca permission:: -- --test-threads=1` passed 22; `legacy_closed_read_parser_remains_conservative` failed on this host and also failed on origin/main because `rg` resolves to `/exec-daemon/rg`. `write_access_native_export_and_seatbelt_copy_use_user_permissions` failed on this host and origin/main because the linux confinement wrapper is not built. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` failed on 14 pre-existing findings outside this diff. `python3 scripts/check-pyramid.py` failed on the pre-existing `src/agent/subagent.rs` comment count.
Artifacts (receipt paths, logs): focused cargo test output in this session.
Remaining risks: live SSH multiplexing was not exercised against a remote host. Control sockets expire with ControlPersist. Each batched command runs in a subshell, so `cd` does not persist across commands; file writes do.
Harness updates: CONTINUITY.md, NEXT_STEPS.md, ARCHITECTURE.md.
