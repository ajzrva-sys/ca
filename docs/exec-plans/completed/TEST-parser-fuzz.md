# TEST-parser-fuzz — Property tests for untrusted-input parsers

Status: COMPLETE
Owner/session: cursor/parser-fuzz-tests-82c2
Last updated: 2027-01-02

## Goal

Add deterministic property and fuzz-style tests for ca's untrusted-input parsers, and fix every panic or split divergence those tests find.

## Non-Goals

- Adding `proptest` when it is absent from `Cargo.lock` and the offline crate cache.
- Diagnostic location jump, incomplete streamed tool-call finalize, or other open PR work.
- Approvals, `src/permission.rs`, sandbox policy, and `evaluate_harness`.
- Merging the pull request.

## Evidence and Current Behavior

- `Cargo.toml` dev-dependencies are `insta` and `tokio-util`. `proptest` is not in `Cargo.lock`.
- Provider stream decoders: `ChatCompletionsDecoder`, `OpenAiResponsesDecoder`, `AnthropicMessagesDecoder` in `src/agent/provider.rs`; Google `Decoder` in `src/google_provider.rs`.
- Tool-argument JSON: `normalized_tool_arguments` in `src/agent/stream.rs`; `try_repair_tool_arguments` in `src/prose_recovery.rs`.
- Edits: `precise_edit::apply`, `apply_unified_patch`, `apply_hashline_edit`.
- Config: `toml::from_str::<CaConfig>`.
- TUI diagnostics and links: `render_markdown_document_with_palette`, `safe_link_destination`, `command_output::summarize`, `lsp::utf16_position`.
- Reproduction before the fix: `summarize` of `git status --short` with stdout `“quoted.txt` panicked at `src/command_output.rs` with `end byte index 2 is not a char boundary`.

## Scope

Allowed files:
- `src/parser_fuzz_tests.rs`
- `src/main.rs` (test module declaration only)
- `src/command_output.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox sources, `evaluate_harness`
- `oracles/`, `reference/`, `ca-hrs-252/`
- approval grant/skip behavior

Runtime state affected: none.

## Design and Invariants

A deterministic xorshift generator drives the cases. Valid SSE streams for all four wire protocols must decode and assemble the same way when split at arbitrary byte boundaries, including one-byte chunks and CRLF line endings. Garbage must error or fail to assemble, and must never panic. Valid tool-argument JSON stays stable. Generated unique-line patches and hashline edits apply and invert. Arbitrary parser input must not panic.

`summarize_git_status` treats a line as short status only when `line.get(..2)` succeeds and byte 2 is a space.

## Milestones

### M1 — Characterization
- Add parser fuzz tests and the UTF-8 git-status regression.
- expected: the regression fails on the unfixed tree.

### M2 — Fix
- Parse short git status with `str::get`.
- expected: the regression and fuzz tests pass.

### M3 — Verification
- Run the commands in Validation.
- expected: focused tests, fmt, pyramid, clippy, build, and the `--bin ca` suite pass.

## Acceptance Criteria

- Valid streams assemble, and arbitrary chunk splits match the unsplit decode for each protocol.
- Garbage streams never panic.
- Tool-argument repair, patch apply/invert, TOML parse, and TUI diagnostic/link parsing never panic.
- A `git status --short` line that starts with a 3-byte UTF-8 character does not panic.
- Default new-test runtime stays under about 10 seconds.

## Validation

Focused: `cargo test --locked --offline --bin ca parser_fuzz_tests -- --test-threads=1` (7 passed, 0.12s). `CA_PARSER_FUZZ_CASES=800` of the same selector passed in 0.81s. `git_status_summary_does_not_panic_on_utf8_lines` passed.
Completion: `cargo build --locked --offline --bin ca`; `cargo fmt --all -- --check`; `python3 scripts/check-pyramid.py`; `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`; `cargo test --locked --offline --bin ca -- --test-threads=1` finished 5008 passed, 0 failed, 44 ignored.
Manual/visual: none.
Blocked checks: `./scripts/verify.sh` was not run. `bash tools/bug257_install.sh` was not run: this host has no `codesign` and no installed `ca`.

## Progress

- [x] M1 characterization tests
- [x] M2 git-status UTF-8 fix
- [x] M3 verification

## Decisions

- Decision: deterministic generator instead of `proptest`.
  Evidence: `proptest` is absent from `Cargo.lock`.
  Consequence: cases stay seeded and offline.
- Decision: crate-root `parser_fuzz_tests` module, not the giant `mod tests`.
  Evidence: open PR #101 moves that module.
  Consequence: later crate-root test modules stay declared from `src/main.rs`.

## Surprises and Discoveries

- The git-status short parser used `line.len() >= 3` as a byte-length check, then sliced `line[..2]`. A leading `“` or `€` made index 2 fall inside the character.
- Unicode `precise_edit` folds curly quotes to ASCII, so invert restores the ASCII form rather than the original curly quotes.

## Recovery and Rollback

Idempotence: rerunning the tests is safe.
Recovery: restore `src/command_output.rs` and remove `src/parser_fuzz_tests.rs` plus the module declaration. No session or config files change.

## Completion Record

Changed files: `src/parser_fuzz_tests.rs`, `src/main.rs`, `src/command_output.rs`, `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `ARCHITECTURE.md`, `docs/.INDEX.md`, this plan.
Commands and results: focused parser tests 7 passed; full `--bin ca` 5008 passed, 0 failed, 44 ignored; fmt, pyramid, clippy, and build passed.
Artifacts: none.
Remaining risks: larger `CA_PARSER_FUZZ_CASES` runs are optional and were sampled at 800.
Harness updates: CONTINUITY, NEXT_STEPS, TESTING, ARCHITECTURE, INDEX.
