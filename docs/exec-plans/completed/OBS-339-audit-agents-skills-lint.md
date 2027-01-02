# OBS-339 — `ca audit` lint for AGENTS.md and skill bundles

Status: COMPLETE
Owner/session: cursor/audit-agents-skills-lint-b023
Last updated: 2027-01-01

## Goal

`ca audit` reports read-only lint findings for `AGENTS.md` files and skill bundles, prints text or `--json`, and exits non-zero on errors.

## Non-Goals

- Replacing the existing harness security scan in `src/security_audit.rs`.
- Executing skill scripts or contacting the network.
- Changing skill loading, prompt injection, approvals, sandbox policy, or `evaluate_harness`.
- Adding tests to the giant `src/main.rs` `mod tests` block.

## Evidence and Current Behavior

- Source: `ca audit` and `/audit` share `src/security_audit.rs`. The CLI accepts `--profile` only. Exit is 1 on high or critical security findings. There is no `--json` or `--strict`.
- Source: `load_instruction_files_for_workspace` in `src/main.rs` injects every `AGENTS.md` / `CLAUDE.md` from cwd up to each workspace root, plus global instruction files. `src/repository_automation.rs` already treats 64 KiB as the bounded `AGENTS.md` size. The security scanner reads at most 64 KiB of one file.
- Source: `src/skills.rs` loads `.ca/skills`, ancestor `.agents/skills`, `~/.config/ca/skills`, `~/.agents/skills`, managed, admin, and compatibility roots. Portable and legacy parsers require `name` and `description`. `MAX_DESCRIPTION_CHARS` is 1024. `MAX_SKILL_BYTES` is 128 KiB.
- Source: `NEXT_STEPS.md` OBS-339 still lists this lint as open. Main at `daa47b3` has no AGENTS.md or skill-bundle linter.
- Inferred: extending `ca audit` is the existing command to grow, rather than adding a second audit entry point.

## Scope

Allowed files:
- `src/harness_lint.rs` (create)
- `src/audit_cli_tests.rs` (create)
- `src/security_audit.rs`
- `src/skills.rs` (visibility for existing parsers and the description limit)
- `src/main.rs` (module list and `ca audit` flags only)
- `docs/CLI_REFERENCE.md`, `docs/USER_GUIDE.md`, `docs/.INDEX.md`, `ARCHITECTURE.md`, `TESTING.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, this plan

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- Unrelated open PR surfaces (#92–#103)

Runtime state affected:
- None. The lint is read-only and does not write profile or session state.

Interfaces and dependencies:
- `ca audit [--profile NAME] [--json] [--strict]`
- Existing `/audit` text report, which will also show the new findings

## Design and Invariants

- Keep the existing security scan. Append lint findings to the same report.
- Lint errors map to high severity so the default exit stays non-zero on errors. Lint warnings map to low severity and fail only with `--strict`.
- `--json` prints one object with schema `ca.audit.v1`. Default output stays human-readable text.
- Instruction size uses 64 KiB, the bound ca already uses when it reads `AGENTS.md` as a harness file.
- Skill description length uses `skills::MAX_SKILL_DESCRIPTION_CHARS` (1024). Skill body size uses `MAX_SKILL_BYTES`.
- Reads use `symlink_metadata` and do not follow escaped links. Skill scripts are never executed.
- Tests use fixture directories under a temporary home and workspace.

## Milestones

### M1 — Failing lint tests
- Add fixture tests for AGENTS.md size, broken links, missing references, nested contradictions, and skill frontmatter, duplicates, size, helpers, and executable bits.
- Expected: tests fail because the lint module is absent.

### M2 — Lint and CLI
- Implement the lint, merge it into `ca audit`, add `--json` and `--strict`.
- Expected: focused tests pass; existing security audit tests still pass.

### M3 — Docs and harness
- Document the command. Update continuity and the OBS-339 remaining-work line.

## Acceptance Criteria

- A fixture with a broken `AGENTS.md` link or invalid `SKILL.md` makes `ca audit` report the finding.
- `--json` is parseable. Warnings exit 0 by default and non-zero with `--strict`. Errors exit non-zero.
- Skill scripts are not executed.
- Existing `security_audit` tests still pass.

## Validation

Focused:
- `cargo test --locked --offline --bin ca harness_lint`
- `cargo test --locked --offline --bin ca security_audit`
- `cargo test --locked --offline --bin ca audit_cli`

Completion:
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo test --locked --offline --bin ca`

Manual/visual:
- Not required. CLI text and JSON are covered by tests.

Blocked checks:
- Live install is out of scope for this cloud PR.

## Progress

- [x] Confirmed main has security `ca audit` and no AGENTS.md/skill linter.
- [x] Lint implementation and tests.
- [x] Docs and harness updates.
- [x] Verification commands recorded.

## Decisions

- Decision: Extend `ca audit` instead of adding `ca lint`.
  Evidence: `/audit` and `ca audit` already scan the same instruction and skill surfaces.
  Consequence: Security findings and lint findings share one report and one exit path.

- Decision: Use 64 KiB as the injected `AGENTS.md` budget.
  Evidence: `repository_automation` and the existing audit scanner already bound that file at 64 KiB.
  Consequence: The lint names the same bound those readers use.

## Surprises and Discoveries

- The interactive prompt loader currently injects the full instruction file. The 64 KiB figure is the existing harness-file bound, not a truncation in `load_project_instructions`.

## Recovery and Rollback

Idempotence: the lint is read-only and can be rerun.
Recovery: revert the PR branch. No runtime state is written.

## Completion Record

Changed files: `src/harness_lint.rs`, `src/audit_cli_tests.rs`, `src/security_audit.rs`, `src/skills.rs`, `src/main.rs`, `docs/CLI_REFERENCE.md`, `docs/USER_GUIDE.md`, `docs/.INDEX.md`, `ARCHITECTURE.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`
Commands and results: `cargo build --locked --offline --bin ca` passed. `cargo fmt --all -- --check` passed. `python3 scripts/check-pyramid.py` passed. `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed. Focused `harness_lint` 10 passed, `security_audit` 13 passed, `audit_cli` 2 passed. Full `cargo test --locked --offline --bin ca` finished 5014 passed, 0 failed, 44 ignored. Fixture CLI smoke: clean exit 0, warning exit 0, `--strict` exit 1, broken link exit 1, `--json` schema `ca.audit.v1`.
Artifacts (receipt paths, logs): none
Remaining risks: cheap nested-rule detection can miss paraphrases. Missing-path warnings fire for gitignored trees that are absent from a checkout.
Harness updates: CONTINUITY, NEXT_STEPS, CLI_REFERENCE, USER_GUIDE, INDEX, ARCHITECTURE, TESTING
