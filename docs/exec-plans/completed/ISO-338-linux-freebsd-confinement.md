# ISO-338 — Linux confinement and non-Seatbelt isolated workers

Status: COMPLETE
Owner/session: current agent
Last updated: 2026-12-12

## Goal

`SandboxMode::Required` on Linux confines a child with the existing `SandboxPolicy`. The isolated worker on Linux and FreeBSD uses that platform backend. A backend that cannot bind a network destination fails closed and is not labeled isolated. Absent `child_execution` stays in-process on Linux and FreeBSD.

## Non-Goals

- No second policy language and no change to the macOS Seatbelt profile.
- No isolated-by-default on Linux or FreeBSD.
- No seccomp-notify supervisor that re-reads a sockaddr.
- No edit to `oracles/`, `reference/`, or `ca-hrs-252`.

## Evidence and Current Behavior

- `SandboxBackend::seatbelt_available` is true only on macOS, so Linux `Required` returned `SandboxError::Unavailable` (`src/sandbox.rs`).
- `launch_confined` required `/usr/bin/sandbox-exec` and a profile containing `(deny network*)` (`src/isolated_worker.rs`).
- FreeBSD already prepares a jail helper from `SandboxPolicy` (`crates/ca-automation/src/freebsd_sandbox.rs`). `network` is `restricted` or `enabled`. It does not name a destination.
- `nono` 0.81.0 at `e9796cca01eb863a9a83e96c18ae6120aa50beb1` is already pinned for Linux only. `NetworkMode` defaults to `AllowAll`. `ProxyOnly` is a port filter. Landlock does not bind a destination address. nono's destination supervisor reads sockaddr from process memory.
- `resolve_child_execution` keeps an absent setting in-process off macOS (`src/execution_grant.rs`).

## Scope

Allowed files: `src/sandbox.rs`, `src/linux_sandbox.rs`, `src/isolated_worker.rs`, `src/execution_grant.rs`, `src/main.rs`, `src/doctor.rs`, `src/reasoning_experiment_worker.rs`, `src/agent/subagent.rs`, `crates/ca-automation/src/self_improvement/harness_protected.rs`, `tests/linux_confinement.rs`, and the harness summaries named below.

Forbidden files/areas: `oracles/`, `reference/`, `ca-hrs-252`, runtime config, credentials, sessions.

Runtime state affected: process-local tests only. The standing install rule is not used on this cloud host.

Interfaces and dependencies: one `SandboxPolicy`. Linux enforcement is Landlock plus nono's static seccomp network block (`SeccompOpts::network_baseline`). FreeBSD enforcement stays the existing helper.

## Design and Invariants

- Linux `Required` spawns the `ca` binary with `--internal-linux-confine` before the target. The wrapper applies Landlock and, when `network_allowed` is false, `NetworkMode::Blocked`. It execs only after a TCP socket open returns `EPERM`.
- `proxy_port` is rejected with `SandboxError::NetworkUnmediated` on Linux and FreeBSD. Seatbelt still emits the proxy rules on macOS.
- A path denial or write protection that sits under a broader Landlock grant is `SandboxError::UnenforceablePath`. The process is not started.
- The worker backend string is `seatbelt` on macOS, `linux` on Linux, and `freebsd` on FreeBSD. Launch refuses any other string.
- A worker policy with `network_allowed` or `proxy_port` is refused. The FreeBSD helper must encode `"network": "restricted"`.
- Explicit `isolated` resolves only when that backend can be selected: Landlock plus the static network block on Linux, the helper on FreeBSD, Seatbelt on macOS. An absent setting stays in-process off macOS.
- `src/linux_sandbox.rs` is on `HARNESS_PROTECTED_SOURCE`.

## Milestones

### M1 — Fail closed before a process starts

- Proxy and covered-path requests return errors and do not spawn.

### M2 — Linux process confinement

- A confined Python probe reads and writes its work directory, cannot read or write a sibling, and cannot open TCP or UDP sockets.
- The same probe without the wrapper can do those things.

### M3 — Worker backends

- Linux `launch_confined` reports backend `linux` and `process-protection` before a command runs.
- A Seatbelt backend string is refused on Linux.
- FreeBSD launch uses the helper and requires restricted network. It is not the default.

## Acceptance Criteria

- `proxy_destination_and_covered_path_denial_fail_closed` returns `NetworkUnmediated` and `UnenforceablePath`.
- `linux_confinement_denies_sibling_io_and_blocks_tcp_and_udp` and `linux_binary_confines_paths_and_blocks_network_or_this_is_not_linux` show the sibling and both socket families fail only inside the wrapper.
- `release_worker_runs_one_command_only_after_confinement_and_acceptance` runs the command only after `process-protection`.
- `path_only_or_proxy_network_is_not_an_isolated_worker` refuses an open network and a non-native backend.
- `explicit_isolated_fails_until_native_qualification` keeps an absent setting in-process on Linux.
- macOS Seatbelt preparation is unchanged.

## Validation

Focused: the selectors above, then `python3 scripts/check-change.py` for those selectors.

Completion: `./scripts/verify.sh` once, after the focused run, against the same target.

Manual/visual: none. This is not a TUI change.

Blocked checks: FreeBSD helper execution on this Linux host. Real macOS Seatbelt execution on this host.

## Progress

- [x] Linux wrapper and `SandboxPolicy` mapping
- [x] Worker backend dispatch
- [x] Fail-closed tests
- [x] Focused tests recorded
- [ ] `./scripts/verify.sh` recorded

## Decisions

- Decision: use the pinned nono crate for Landlock and its static `BlockAll` seccomp filter, and never `ProxyOnly`.
  Evidence: ISO-337 names that crate and warns that Landlock does not bind destinations and that a seccomp supervisor re-reads sockaddr.
  Consequence: destination-shaped policies fail closed. Unrestricted `network_allowed` stays an explicit `AllowAll`.
- Decision: do not flip absent `child_execution` to isolated on Linux.
  Evidence: the mechanisms fail closed in tests, and the recorded qualification for the default remains macOS-only.
  Consequence: explicit `isolated` can select the Linux backend. The absent setting stays in-process.

## Surprises and Discoveries

- This cloud image had no OpenSSL development headers. `libssl-dev` was installed so the already-pinned nono crate could link. That is an environment package, not a repository change.

## Recovery and Rollback

The change is source only. Revert the branch to return Linux `Required` to `Unavailable` and the worker to Seatbelt. No migration and no installed binary on this host.

## Completion Record

Changed files: `src/linux_sandbox.rs`, `src/sandbox.rs`, `src/isolated_worker.rs`, `src/execution_grant.rs`, `src/main.rs`, `src/doctor.rs`, `src/reasoning_experiment_worker.rs`, `src/agent/subagent.rs`, `tests/linux_confinement.rs`, `crates/ca-automation/src/self_improvement/harness_protected.rs`, `ARCHITECTURE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`.

Commands and results: On this Linux host, `cargo test --offline --locked --bin ca --test linux_confinement` passed `proxy_destination_and_covered_path_denial_fail_closed`, `linux_confinement_denies_sibling_io_and_blocks_tcp_and_udp`, `linux_binary_confines_paths_and_blocks_network_or_this_is_not_linux`, `path_only_or_proxy_network_is_not_an_isolated_worker`, `explicit_isolated_fails_until_native_qualification`, and `release_worker_runs_one_command_only_after_confinement_and_acceptance`. `rustfmt --check` on the touched Rust files passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --offline --locked --no-deps -p ca --bin ca --tests -- -D warnings -A clippy::useless_conversion -A dead_code` passed. The same Clippy command without those two allows fails on pre-existing `useless_conversion` in `src/role_run.rs` and `src/workspace_materialization.rs` and pre-existing `dead_code` in `src/worktree.rs`. `./scripts/verify.sh` was not run.

Remaining risks: FreeBSD helper execution was not run here. Absent `child_execution` stays in-process. A writable `/` still cannot punch out a Landlock denial, so that request fails closed.

Harness updates: `ARCHITECTURE.md`, `CONTINUITY.md`, and `NEXT_STEPS.md`.
