# Next recommendations for CA

This file is a recommendation. It is not `NEXT_STEPS.md`. verify-drive is
complete at M3. No edit gate and no visible stop were added. The host
command step is in ca 0.1.223. No oracle source was copied into `src/`.

Recorded against installed ca 0.1.225 on 2026-12-04. The earlier three
steps in this file are done in ca 0.1.224 and 0.1.225. The receipt is
`scratch/verify/20261204T171817Z-98084/report.json`. `CONTINUITY.md` names
the remaining failures. Do not restore the provider filter.

## Already in CA

Leave these in place.

- The `ca` binary finishes. `tests::await_job_tool_batch_reports_waiting_for_managed_job` returns. Workers use a 32MB stack. Neither test log contains `stack overflow`.
- Runtime `submitted_prompt`, `tool_roundtrip`, `binary_unchanged`, and `terminal_restoration` passed on that receipt.
- The phrase-stop names called out beside that receipt are not in the 304. `admit_outbound` and `admit_outbound_chunk` still return `Ok(())`.
- The ten snapshot files named in the 0.1.225 paragraph of `CONTINUITY.md` are signed off. Do not edit them again for this gate.
- Hermes newline floor, the Grok path gaps, LoopForge send-back, SoreQen, Terminess, the parallel merge, and the transcript slices. Those comparison slices name a passing test. LoopForge slice 2 is `command_step_stores_the_transcript_digest_and_a_later_check_fails_after_the_file_changes`.

## Steps

Do these in order. Stop when the step's done line is true.

### 1. Teach the evaluator the pyramid stage

Done. `tools/verify_evaluate.py` `STAGES` is `pyramid`, `preflight`, `workflow-tests`, `format`, `lint`, `test-default`, `test-all-features`, `release-build`, `runtime`. `candidate-sign` stays in `report["candidate_sign"]`. `python3 -m unittest discover -s tools -p test_verify_evaluate.py` passed (67 tests). A failed `test-default` still fails the receipt.

### 2. Accept the four-field review report

Done for the smoke. The reviewer tool call is `REVIEW_REPORT` plus `verification_ran: false` when the schema requires that field. The host publication stays the three fields `HostEvidence::review` writes (`approved`, `findings`, `summary`). `python3 -m unittest discover -s tools -p 'test_verify_runtime.py'` passed (20 tests). The evaluator unittest above covers a four-field tool report whose host data stays three fields.

The seven integration tests passed. They expect `run_command` and `execute_code` on the reviewer, `mcp__fake__echo` only after `search_mcp_tools`, and `Steering` in the steered tool result. The served review value includes `verification_ran` set to false.

### 3. Retire the tests that still require the removed filter

Done. Receipt `scratch/verify/20261205T025109Z-12077/report.json`. Both matrices list the same 11 `ca` binary names. Focused runs after that receipt pass eight of them. Three stay, and each reason is in `CONTINUITY.md`: `agent::subagent::manager_tests::narrow_worker_await_wire_exposes_only_host_issued_completion_and_progress` (secret redaction; the parent wire must start with `Native tool metadata` and omit the private diagnosis, exterior, and workspace path), `tui::render_tests::builtin_workflow_tree_snapshots` (`builtin_workflow_tree.snap` stays reverted), and `verify_drive::tests::every_feature_script_drives` (`.ca/` is gitignored; no feature pages were invented). The removed-filter rewrite names from the 84-name receipt are gone. Runtime passed. `admit_outbound` stays `Ok(())`.

228 of the 304 names on that receipt are privacy, rewrite, banner, filename-alias, or filter-stop checks. The filter was removed in ca 0.1.181. The plan is [remove-filter.md](exec-plans/completed/remove-filter.md). A new process sends real paths, file text, and shell commands. Nothing is rewritten to `__CA_PATH_` or `__CA_NAME_`. A phrase does not stop the session. The transcript has no filter status row.

Delete a test that only proves a rewrite, a phrase stop, a filename alias, or a Filter status row, or rewrite it so it asserts that pass-through. Leave a test that checks a real approval rule, a sandbox root, or secret redaction. `provider_filter::tests` and the compact-filter render tests are in this step. The other 76 names are step 4.

Done when a new `./scripts/verify.sh` receipt's `ca` binary failure list no longer contains those 228 names. Name whatever remains in `CONTINUITY.md` beside that receipt.

### 4. Fix the other 76, one cluster at a time

These are in the same 304 and are not the filter. Do not batch them into one snapshot refresh. A `.snap` edit still needs an explicit sign-off in the same change. The ten files already signed off stay.

1. The five `tui::input_tests`: `busy_enter_queues_a_follow_up_instead_of_interrupting`, `busy_enter_queues_an_unmatched_path_completion`, `busy_enter_queues_leading_path_prose`, `interrupt_controls_work_in_vim_normal_mode`, `pasted_images_stay_in_the_composer_when_enter_would_queue`. These are live composer behavior.
2. Render snapshots that are not the filter row: `queue_preview_snapshots`, `streaming_snapshots`, `soft_pause_boundary_snapshots`, `loop_guard_dialog_snapshots`, `plan_card_stays_hidden_for_running_and_restored_work`, `builtin_workflow_tree_snapshots`, `model_picker_native_codex_live_cached_and_configured_snapshots`, the four `provider_copy_pane_*` tests, `dynamic_keymap_help_labels_follow_the_effective_bindings`, `bug292_await_preview_preserves_composer_controls_in_short_terminals`, `busy_interrupt_controls_survive_status_messages`. Several of these still expect the old `queue` label. The product says `steer`. Sign off before editing the `.snap` files.
3. The rest, one module at a time. Start with the three `context::tests` checkpoint cases and `agent::subagent::manager_tests::steering_received_during_approval_reaches_the_next_provider_boundary`. Then the seven `headless::tests`, the three `tests::native_codex_*` cases, `tests::http_fallback_allows_429_but_not_auth_route_or_protocol_failures`, `tests::interactive_network_command_respects_one_explicit_ask_and_deny`, `tests::workflow_step_request_is_transient_exact_route_and_tool_restricted`, `tests::undo_and_redo_commands_use_generation_safe_process_history_only`, and `verify_drive::tests::every_feature_script_drives`.

Done when the receipt names only tests that were checked and still fail for a written reason, or the list is empty.

Done. Receipt `scratch/verify/20261205T025109Z-12077/report.json`. Both matrices list the same 11 `ca` binary names. Focused runs after that receipt pass eight of them. The three that stay have checked reasons in `CONTINUITY.md`: `agent::subagent::manager_tests::narrow_worker_await_wire_exposes_only_host_issued_completion_and_progress` (secret redaction), `tui::render_tests::builtin_workflow_tree_snapshots` (the workflow-tree snapshot stays reverted), and `verify_drive::tests::every_feature_script_drives` (the features directory is not in the tree). No feature pages were invented. No second full gate was run.

## Leave alone

- AGT-272 agent groups. Queued design. Start it only when asked.
- MAIN-SPLIT. Stopped. Moving one function out of `src/main.rs` does not compile.
- AGT-271 live cheaper-quality claim. Separately authorized. No second executor.
- LRN-166 background learning. Deferred by the manual-learning decision.
- LoopForge slice 2. The host command step is already in ca 0.1.223. verify-drive stays complete at M3.
- Copying Hermes, Grok, LoopForge, SoreQen, or Terminess source. The do-not-port lists in those files stay.
- FreeBSD provider config and the jail sandbox. `~/.config/ca` on that host is empty on purpose. The FreeBSD binary is 0.1.225 at `/home/aji/bin/ca`. Do not copy secrets.
- Restoring the provider filter, project privacy, or the filter status row.
