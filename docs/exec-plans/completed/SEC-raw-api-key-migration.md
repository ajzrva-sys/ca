# SEC-raw-api-key-migration — Warn about raw config API keys and migrate them

Status: COMPLETED
Owner/session: cursor/raw-api-key-secret-migration-008b
Last updated: 2027-01-01

## Goal

When a provider `api_key` is stored as a raw string in the profile config, `ca --doctor` and a one-time TUI/headless startup warning name the provider and config file without printing the key. `ca config migrate-secrets` moves those raw keys into the provider secret store and rewrites config to credential references.

## Non-Goals

- Changing approvals, `src/permission.rs`, sandbox code, or `evaluate_harness`.
- Printing, logging, or returning raw key values.
- Migrating `${ENV}` references, saved credential references, empty keys, or composite values that still contain `${`.
- Auto-migrating on startup.

## Evidence and Current Behavior

- `src/config.rs` `ProviderConfig.api_key` is a plain string. Load expands `${ENV}` and resolves `credential://` / `keychain://` references through `src/provider_secrets.rs`.
- Literal keys remain valid and load as `ProviderApiKeySource::Hidden`. Before this change, doctor reported `credential configured` and did not warn that the value lived in the config file.
- `ca --doctor` is the doctor entry. Positional `ca doctor` is a prompt.
- `ca config explain` is the existing config subcommand.
- Preferred storage is an environment variable or the provider secret store (0600 files, `O_NOFOLLOW`).

## Scope

Allowed files:
- `src/config.rs`, `src/config_secrets.rs`, `src/doctor.rs`, `src/support_bundle.rs`, `src/main.rs`
- `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `docs/CLI_REFERENCE.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `evaluate_harness`
- `oracles/`, `reference/`, `ca-hrs-252/`

Runtime state affected: profile config, provider secret store, a warning stamp under the profile data directory, and a 0600 config backup created by migrate-secrets.

## Design and Invariants

- A raw key is a non-empty on-disk `api_key` that is not an exact `${ENV}` reference and not a saved credential/keychain reference.
- Doctor and startup warnings name provider IDs and the config path only.
- Startup warning is non-blocking and rate-limited by a stamp keyed to the config path and provider IDs.
- Migration requires `--yes` or an interactive confirm. `--dry-run` writes nothing.
- Migration stores secrets first, rewrites config atomically, keeps a 0600 backup, and rolls back on failure.
- Existing env and credential references stay unchanged.

## Milestones

### M1 — Characterization tests
- Add tests for doctor redaction, migration loadability, and dry-run.
- Expected: tests fail on current main behavior.

### M2 — Implementation
- Doctor warning, startup warning, migrate-secrets, docs.
- Expected: focused tests pass.

### M3 — Verification
- User-listed Cargo and script checks.

## Acceptance Criteria

- Doctor warning appears for a raw key and the report text/JSON do not contain the key.
- Migration moves the key into the secret store, rewrites config to a credential reference, and `ConfigStore::load` still returns the key.
- Dry run leaves config bytes and the secret store unchanged.
- Env references do not warn.

## Validation

Focused: `cargo test --locked --offline --bin ca` with the doctor/migrate/startup selectors.
Completion: `cargo build --locked --offline --bin ca`, `cargo fmt --all -- --check`, `python3 scripts/check-pyramid.py`, `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`, `cargo test --locked --offline --bin ca`.
Manual/visual: disposable HOME smoke of `--doctor`, migrate dry-run/yes, and startup warning.
Blocked checks: install skipped because `codesign` and an installed `ca` are absent.

## Progress

- [x] M1 tests
- [x] M2 implementation
- [x] M3 verification

## Decisions

- Decision: keep doctor as `ca --doctor`; add `ca config migrate-secrets`.
  Evidence: positional `doctor` is currently a prompt; `ca config explain` is the config subcommand style.
  Consequence: docs name both `--doctor` and the migrate command.
- Decision: warn on composite `${` values, but migrate only pure raw strings.
  Evidence: migrating `Bearer ${KEY}` into the secret store would stop env expansion on load.
  Consequence: migrate-secrets leaves composite values in config and reports them as skipped.

## Surprises and Discoveries

- Default generated config stores the local ollama placeholder as the raw string `ollama`. That value is treated as a raw key.
- The first offline `cargo build --locked --offline --bin ca` failed because the Cargo cache was empty and `libssl-dev` was missing. After `cargo fetch --locked` and installing `libssl-dev`, the offline build succeeded.

## Recovery and Rollback

Idempotence: a second migrate-secrets run finds no raw keys. Dry-run is always read-only.
Recovery: copy the printed 0600 backup over `config.toml`. Migrated secrets remain in the provider store until removed through provider management.

## Completion Record

Changed files: `src/config.rs`, `src/config_secrets.rs`, `src/doctor.rs`, `src/support_bundle.rs`, `src/main.rs`, `docs/CONFIGURATION.md`, `docs/USER_GUIDE.md`, `docs/CLI_REFERENCE.md`, `ARCHITECTURE.md`, `TESTING.md`, `CONTINUITY.md`, `NEXT_STEPS.md`, `docs/.INDEX.md`, this plan.
Commands and results: focused selectors passed; `cargo build --locked --offline --bin ca` finished; `cargo fmt --all -- --check` passed; `python3 scripts/check-pyramid.py` passed; `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` passed; `cargo test --locked --offline --bin ca` finished 5008 passed, 0 failed, 44 ignored. Disposable HOME smoke: doctor warned and redacted the key, dry-run left config unchanged, migrate without `--yes` refused on non-tty, `--yes` rewrote config to `credential://ca/provider/openai`, backup and credential files were mode 0600, startup warning printed once and was rate-limited on the next launch.
Artifacts: none retained.
Remaining risks: composite `${` values still warn and are not migrated. Default ollama placeholder `ollama` is treated as a raw key.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, TESTING, INDEX.
