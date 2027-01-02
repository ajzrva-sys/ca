# SEC-mcp-credential-readonly — Read-only host credentials for MCP and the formatter

Status: COMPLETE
Owner/session: cursor/mcp-credential-readonly-a0fa
Last updated: 2027-01-01

## Goal

A networked stdio MCP server can read host Git/SSH/GitHub credential files and cannot rewrite them unless the user config opts in with `host_credentials = "read-write"`. The formatter receives no host-credential grant. Ordinary `run_command` credential writes stay as they are.

## Non-Goals

- Widening any sandbox grant, including FreeBSD, which currently grants no credential paths.
- Changing `src/permission.rs`, approvals, or `evaluate_harness`.
- Changing ordinary job, hook, LSP, or automation credential writes.
- A writable `known_hosts` exception for MCP. Read-only `.ssh` is enough; a temp `known_hosts` copy is unused here.

## Evidence and Current Behavior

- `src/linux_sandbox.rs` `grant_credential_paths` grants ReadWrite on `~/.ssh`, `~/.config/gh`, `~/.config/git`, `.gitconfig`, and `.git-credentials` when `network_allowed && host_credentials`.
- `src/sandbox.rs` `append_host_vcs_credential_rules` emits the same paths as seatbelt `file-write*`.
- `src/mcp.rs` stdio spawn sets `host_credentials: true`. Mechanistic and automation MCP spawns do the same.
- `src/formatting.rs` sets `host_credentials: true` with `network_allowed: false`, so credentials are not granted today; the flag is still removed.
- FreeBSD `prepare_freebsd` ignores `host_credentials` and grants only policy roots plus system reads.
- Project `.ca/mcp.toml` servers stay untrusted until `mcp.trusted_projects` matches the file hash.

## Scope

Allowed files:
- `src/sandbox.rs`, `src/linux_sandbox.rs`, `src/mcp.rs`, `src/formatting.rs`, `src/config.rs`
- `McpServerConfig` literals in tests and helpers
- SandboxPolicy literals that must name the new field
- `tests/linux_confinement.rs` if the confinement JSON gains a field
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- Widening FreeBSD or any other grant

Runtime state affected: none.

## Design and Invariants

- `SandboxPolicy.host_credentials` still means credential paths may be granted with network.
- `SandboxPolicy.host_credentials_writable` is true for ordinary jobs and false for MCP unless opted in.
- MCP default is read. User config `host_credentials = "read-write"` restores write.
- Project MCP `read-write` applies only after the existing trust gate. Untrusted project servers do not start.
- Formatter sets `host_credentials: false`.
- Grants only become stricter, except the explicit user opt-in that restores the previous MCP write grant.
- `known_hosts` stays inside the `.ssh` directory grant. No extra writable path.

## Milestones

### M1 — Policy split
- Add `host_credentials_writable` and honor it on Linux and seatbelt.
- expected: ordinary network profiles still show credential writes; read-only profiles do not.

### M2 — MCP and formatter
- Default MCP to read-only credentials. Parse the opt-in. Drop the formatter grant.
- expected: project read-write without trust cannot start a server.

### M3 — Tests and docs
- Linux confinement: MCP reads fake `$HOME/.ssh/config` and `.git-credentials` and cannot write them; opt-in restores write; ordinary command write still works.
- expected: named tests pass.

## Acceptance Criteria

- Default stdio MCP cannot write those credential files under Linux confinement.
- Opt-in restores write.
- Untrusted project config cannot obtain write.
- Formatter policy has `host_credentials: false`.
- Ordinary `run_command` with network and host credentials can still write those files.
- Seatbelt read-only profiles omit credential `file-write*`.

## Validation

Focused: named tests below.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`, full `cargo test --locked --offline --bin ca`.
Manual/visual: none.
Blocked checks: record if Linux confinement is unavailable.

## Progress

- [x] M1 policy split
- [x] M2 MCP and formatter
- [x] M3 tests and docs

## Decisions

- Decision: keep ordinary jobs writable by setting `host_credentials_writable` true wherever `host_credentials` is already true, then turn MCP and the formatter down.
  Evidence: `run_command` must stay unchanged.
  Consequence: every `SandboxPolicy` literal names the new field.
- Decision: leave `known_hosts` inside the `.ssh` directory grant and do not add a writable temp copy for MCP.
  Evidence: MCP git/ssh/gh only need to read credentials; a temp copy would be a new writable path.
  Consequence: a default MCP server cannot append `known_hosts`. Ordinary jobs still can.

## Surprises and Discoveries

- Main at `daa47b3` still grants MCP credential writes. No existing fix.
- The formatter already set `network_allowed: false`, so the previous `host_credentials: true` did not grant credential paths. The flag is still cleared.

## Recovery and Rollback

Revert the branch. No config migration is required; omitted `host_credentials` means read-only for MCP.

## Completion Record

Changed files: `src/sandbox.rs`, `src/linux_sandbox.rs`, `src/mcp.rs`, `src/formatting.rs`, `src/config.rs`, SandboxPolicy and `McpServerConfig` literals, `tests/linux_confinement.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, this plan.
Commands and results: `cargo build --locked --offline --bin ca` finished. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused tests: 12 passed. `cargo test --locked --offline --bin ca` finished 5006 passed, 0 failed, 44 ignored. `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.
Artifacts: none.
Remaining risks: if a workspace root already covers `$HOME/.ssh` or `.git-credentials`, that workspace write grant still applies. macOS seatbelt was checked by profile text; this Linux host did not run seatbelt.
Harness updates: CONTINUITY, NEXT_STEPS, INDEX, CONFIGURATION, USER_GUIDE, ARCHITECTURE.
