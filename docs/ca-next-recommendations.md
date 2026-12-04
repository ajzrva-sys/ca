# Next recommendations for CA

This file is a recommendation. It is not `NEXT_STEPS.md`. verify-drive is
complete at M3. No edit gate and no visible stop were added. The host
command step is in ca 0.1.223. No oracle source was copied into `src/`.

Recorded against installed ca 0.1.223 on 2026-12-04. Done in ca 0.1.224. The receipt is `scratch/verify/20261204T171817Z-98084/report.json`. `CONTINUITY.md` names the remaining failures. The comparison slices
name a passing test. LoopForge slice 2 is
`command_step_stores_the_transcript_digest_and_a_later_check_fails_after_the_file_changes`.

## Already in CA

Leave these in place.

- Hermes newline floor and the Grok path gaps.
- LoopForge send-back, a distinct review participant, the host push card, and a paused-plan workspace note.
- SoreQen host ledger, one-shot high-effort diff review, auto-review snapshot, first goal Complete as a verification turn, and untrusted project skills.
- Terminess single-finding apply, ask/handoff/parallel child modes, and approval-id binding.
- Parallel worktree create, three-way conflict markers, and `/undo` of that merge. The three slices in `docs/parallel-subagents-ca-recommendations.md` have passing tests.
- Transcript tab columns, Yolo workspace `rm`, and the remaining-card reason.
- Activity publish reuses an unchanged row. That hot path is in 0.1.222.
- The host command step is in 0.1.223. verify-drive is complete at M3. The 2026-12-04 full gate is `scratch/verify/20261204T040225Z-45076/report.json`. Pyramid, format, lint, and the release build passed. `CONTINUITY.md` names the 290 `FAILED` tests, the stack-overflow abort, and the tests that never started.

## Steps

Do these in order. Stop when the step's done line is true. Do not restore the provider filter.

### 1. Let the `ca` binary finish

`tests::await_job_tool_batch_reports_waiting_for_managed_job` calls `start_completed_tool_batch` and the process dies with `fatal runtime error: stack overflow, aborting` (SIGABRT). That is `test-default.log:3582` and `test-all-features.log:3129`. The test never prints `FAILED`. The binary stops, so 1425 later tests never start. The first of those is `tests::background_mutations_wait_for_focused_approval`.

Find the overflow in that call and make the test return. Done when that test prints `ok` or `FAILED`, and the next test in the same binary starts.

### 2. Point the runtime smoke at the current screen

`tools/verify_runtime.py` waits for `Filter on · review before send`. The receipt's `submitted_prompt` case hits that deadline. `binary_unchanged` then reports `Project snapshot:\nVERIFY_CHAT_REQUEST`. `tool_roundtrip`, `independent_review`, and `resize` do not run.

The filter banner is still drawn from `src/tui/render.rs`, and a local user message carries a project snapshot. Change the smoke to the text the current screen shows, including that snapshot. Done when `submitted_prompt` and `binary_unchanged` pass on a new runtime receipt.

### 3. Retire the tests that still require a stop the filter no longer makes

`ProviderFilter::admit_outbound` and `admit_outbound_chunk` return `Ok(())`. The 2026-12-04 run still has 65 failures under `provider_filter::tests` and more under `agent::client`, `privacy`, and `filter_review` that expect a phrase stop. One image test was changed so the request is sent. Do the same for the tests that only exist to prove the stop. Leave a test that checks a real privacy or approval rule.

Done when a new `./scripts/verify.sh` receipt no longer fails those stop tests. Name any other failure in `CONTINUITY.md` beside that receipt. Snapshot edits still need an explicit sign-off in the same change.

## Leave alone

- AGT-272 agent groups. Queued design. Start it only when asked.
- MAIN-SPLIT. Stopped. Moving one function out of `src/main.rs` does not compile.
- AGT-271 live cheaper-quality claim. Separately authorized. No second executor.
- LRN-166 background learning. Deferred by the manual-learning decision.
- Copying Hermes, Grok, LoopForge, SoreQen, or Terminess source. The do-not-port lists in those files stay.
- FreeBSD provider config and the jail sandbox. `~/.config/ca` on that host is empty on purpose. The FreeBSD binary is 0.1.221. Catch it up on the next install that already has a macOS artifact. Do not copy secrets.
