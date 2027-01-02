# Testing

Applicable checks for the current tree. The previous validation log is archived
at [docs/archive/TESTING-before-iso337-summary.md](docs/archive/TESTING-before-iso337-summary.md).

## Commands

`mechanical_task_packet_admits_without_a_provider_request` passed in `scratch/check-change/runs/20261113T211937Z-53015/report.json`. Run it as `cargo test --bin ca mechanistic_delegation::tests::mechanical_task_packet_admits_without_a_provider_request -- --exact`.

`scratch/check-change/runs/20261113T205846Z-8083/report.json` is history. That run failed because `admit_task_packet` was missing.

Current install identity is in `CONTINUITY.md`. The qualification sections below are historical evidence. The "Historical install record" is ca 0.1.98, not the binary named in continuity.

| Command | Status | What it validates |
|---|---|---|
| `python3 scripts/check-change.py --selector <name>` | Script in `scripts/check-change.py`. Repeat `--selector`. The admission selector passed in `scratch/check-change/runs/20261113T211937Z-53015/report.json`. `every_command_id_is_one_feature_map_row` passed in `scratch/check-change/runs/20270101T225854Z-81335/report.json`. | `python3 scripts/check-pyramid.py` on the stable checkout, then `cargo test --locked --offline --bin ca` with those filters, then `cargo fmt --all -- --check`, then `cargo clippy --locked --offline --bin ca -- -D warnings`. Lint includes workspace dependency crates. A selector does not skip the pyramid stage. Receipt under `scratch/check-change/runs/`. |
| `python3 scripts/check-change.py --selector <name> --all-features --release` | Same script. `--all-features` and `--release` are argparse flags. | The pyramid stage, then the same test and clippy stages with `--all-features`, then `cargo build --release --bin ca --all-features`. |
| `python3 scripts/check-change.py --prepare-only` | Same script. | Stable checkout and cache preparation. Not a test pass. |
| `cargo fmt --all -- --check` | Listed in `docs/DEVELOPMENT.md` and `docs/QUALITY.md`. | Formatting. |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Listed in `docs/DEVELOPMENT.md`. | Strict workspace lint. |
| `cargo test --workspace --locked` | Listed in `docs/DEVELOPMENT.md`. | Default workspace tests. |
| `./scripts/verify.sh` | `scratch/verify/20261114T231943Z-8634/` exited 0. Evaluation passed. `test-default` 5191 passed, `test-all-features` 5347 passed, runtime passed. The earlier run `scratch/verify/20261114T041527Z-7761/` exited 1. | Full unattended gate. Details in `docs/VERIFICATION.md`. |
| `./scripts/verify.sh --self-test` | Documented in `AGENTS.md`. Not run in the docs pass. | Intentional-defect detection in a disposable copy. Run when that verifier changes. |
| `bash tools/bug257_install.sh` | Installer documented in `docs/VERIFICATION.md`. Docs-only work must skip it. | Signed replacement of an already-built candidate. |
| `python3 scripts/check-exec-plan.py <plan.md>` | GRD-010. Reads one plan. Does not rewrite it. | Exits 0 when Goal, Acceptance Criteria or Validation, and Recovery and Rollback are present. Otherwise prints `active ExecPlan missing required section: <name>`. |
| `python3 scripts/check-pyramid.py` | Runs before Cargo in `scripts/check-change.py` and `scripts/verify.py`. `--prepare-only` skips it. A selector does not. | Exits 0 when comment ceilings, the `src/main.rs` blocking ceiling, `src/tui/` blocking calls, and oracle `include!` / `include_str!` / `include_bytes!` / `#[path]` stay inside the baseline. `--update` rewrites ceilings only downward. |

Toolchain pin: Rust 1.97.1 in `rust-toolchain.toml`. Package version is the root `ca` entry in `Cargo.toml`.

Minimum for a small Rust behavior change: one focused `check-change.py` selector that names the changed behavior. Treat a formatter or Clippy failure as a failure. Cite `./scripts/verify.sh` only with that run's report. Docs-only harness edits do not require Cargo.

On failure: keep the failing output, change the smallest cause, rerun the same selector. `AGENTS.md` caps automatic repair at three attempts. Leave the assertion in place.

Run one Cargo stage at a time against the shared `target/`. Two stages waiting on that lock are a failed setup.

`cargo test --locked --offline --bin ca` does not emit `target/debug/ca`. Linux confinement and isolated-worker unit tests build that helper once through `src/test_ca_bin.rs` (`cargo build --locked --offline --profile test --bin ca`, or `--release` for a release test binary). `CA_LINUX_CONFINE_BIN` and `CA_WORKER_TEST_BIN` still override the path when those files exist. Workspace `cargo test` already builds the binary for integration tests; the unit-test helper covers `--bin ca`.

## Focused change

Stale approval after interrupt or workflow pause: `workflow_pause_invalidates_pending_approval_and_fences_the_call`, `cancelled_turn_does_not_present_a_queued_approval`, `late_approval_answer_after_workflow_pause_is_rejected`, `live_approval_stays_bound_to_the_current_turn_generation`, `steer_interrupt_clears_approval_and_pairs_cancelled`, `interrupt_pairs_unfinished_calls_and_rejects_late_approval`, `late_before_tool_after_cancel_is_rejected`.


Incomplete streamed tool-call selectors: `incomplete_tool_call`, `shared_scripted_incomplete_tool_call`, `headless_incomplete_tool_call`, `repeated_unavailable_tool_call_fails_closed`, `provider_failure_preserves_partial_text_without_unresolved_tools`.
Turn-journal lock and persist selectors: `cancel_persist_failure_is_reported`, `close_persist_failure_is_reported_and_keeps_the_journal`, `portable_exclusive_file_lock_fails_closed_when_held`, `interrupt_reports_turn_journal_cancel_persist_failure`, `close_persist_warning_is_appended_to_status`, `resume_waits_out_a_brief_foreign_lock_holder`, `turn_journal`.
Isolated-worker handshake selectors: `release_worker_runs_one_command_only_after_confinement_and_acceptance`, `empty_ready_file_is_not_a_complete_handshake`, `published_handshake_file_is_complete_when_visible`, `mismatched_ready_identity_runs_no_command`.
Hermetic `ca-automation` lib selectors: `local_sync`, `isolated_cargo_keeps_proxy_argv0_and_host_rustup_home`, `isolated_grants_omit_cargo_credentials_and_sibling_toolchains`, `trusted_proxy_rejects_symlink_to_non_executable_outside_trusted_dirs`, `automation_workflow`, `changed_file_selection_is_focused_except_for_cross_cutting_inputs`, `private_body_keeps_rmeta_while_public_signature_changes_it`, `private_batch_actual_cross_filesystem_metadata_and_faults`. Run `cargo test --locked --offline -p ca-automation --lib` with `< /dev/null`.

Hermetic TUI color selectors: `tui::render`, `palette`, `theme`, `no_color`, `catppuccin`, `inline_agent_activity`, `production_no_color_env_disables_palette_color`. Run them with `NO_COLOR=1` and with `NO_COLOR` unset.

Transcript paint-cost selectors: `transcript_theme_fallback_colors_empty_and_plain_cells`, `transcript_theme_fallback_holds_for_light_mono_and_no_color`, `empty_session_guidance_keeps_theme_fallback_colors`, `transcript_paint_timing_at_three_terminal_sizes`.

Auto-compact countdown and prompt-cache statusline selectors: `automatic_threshold_defaults_to_eighty_percent_only_for_known_windows`, `cache_life_counts_remaining_ttl_and_omits_unknown_routes`, `auto_compact_countdown_uses_the_published_threshold`, `prompt_cache_indicator_shows_warm_expiry_and_cold`.

Job timing-history selectors: `timing_history_flag_defaults_off_and_parses_on`, `timing_history_kind_covers_test_and_build_jobs`, `timing_history_comparison_uses_median_and_percent`, `jobs_history_cli_parses_clear_and_profile`, `jobs_history_clear_parses_as_jobs_launch`, `timing_history_disabled_writes_nothing`, `timing_history_stores_hash_duration_exit_and_counts_without_command_text`, `timing_history_records_comparison_on_repeated_runs`, `timing_history_prunes_to_the_cap`, `timing_history_clear_removes_the_store`, `timing_history_ignores_non_test_jobs`, `recognized_test_counts_reads_cargo_and_pytest_summaries`, `semantic_policy_keeps_timing_comparison_line`, `jobs_list_and_detail_show_timing_comparison`.

Command-output selectors: `command_output_classification_is_closed_and_rejects_shell_ambiguity`, `command_output_classifies_pytest_jest_vitest_tsc_go_and_gh`, `command_output_summaries_are_typed_bounded_and_truthful`, `command_output_summaries_cover_pytest_jest_vitest_tsc_go_and_gh`, `command_output_unrecognized_new_tool_output_falls_back_and_failures_stay_visible`, `command_output_bounded_policy_and_stored_log_stay_exact_for_new_tools`, `model_result_is_condensed_only_by_explicit_semantic_policy`, `bounded_policy_shortens_only_passing_recognized_verification`, `hrs317_semantic_command_keeps_log_diagnosis_and_host_observation`.

Tool-noise selectors: `tool_noise_omits_generated_path_runs`, `tool_noise_omits_lockfile_bodies`, `tool_noise_omits_minified_lines_and_base64_blobs`, `tool_noise_keeps_mixed_signal_lines`, `tool_noise_is_deterministic_and_leaves_plain_text`, `tool_noise_leaves_withheld_text_unchanged`, `tool_noise_request_copy_reduces_old_results_and_keeps_latest_batch`, `tool_noise_protects_errors_skills_withheld_and_canonical_expansion`, `tool_noise_knob_off_keeps_the_request_identical`. Existing pruning selectors remain `orc290_` and `graph_worker_`.

Stuck-shadow selectors: `stuck_shadow_flag_defaults_off_and_parses_on`, `stuck_shadow_disabled_writes_nothing`, `stuck_shadow_appends_incident_and_outcome_without_raw_evidence`, `stuck_shadow_rotates_when_the_active_log_reaches_its_cap`, `stuck_shadow_on_and_off_keep_the_same_pause_and_approval`, `stuck_shadow_decision_keeps_the_loop_guard_modal_path`.

LSP-nudge-shadow selectors: `lsp_nudge_shadow_classifies_identifiers_and_rejects_regex_or_plain_text`, `lsp_nudge_shadow_flag_defaults_off_and_parses_on`, `lsp_nudge_shadow_writes_nothing_below_the_threshold`, `lsp_nudge_shadow_records_once_at_the_threshold_without_raw_query`, `lsp_nudge_shadow_skips_disabled_failed_and_unconfigured_language`, `lsp_nudge_shadow_rotates_when_the_active_log_reaches_its_cap`, `lsp_nudge_shadow_on_and_off_keep_the_same_messages_and_tool_result`.

Mutation-sensitivity selectors: `mutation_sensitivity_caught_revert_passes`, `mutation_sensitivity_missed_revert_is_unproven_and_holds`, `mutation_sensitivity_skips_without_changed_tests`, `mutation_sensitivity_skips_without_changed_source`, `mutation_sensitivity_skips_when_disabled`, `mutation_sensitivity_skips_without_runnable_command`, `mutation_sensitivity_timeout_is_skipped_and_tree_restored`, `mutation_sensitivity_failed_command_restores_the_working_tree`, `mutation_sensitivity_unproven_holds_done_even_if_review_approved`.

Literal tool-call repair selectors: `literal_json_read_file_repairs_when_schema_matches`, `xml_and_wrong_wrapper_tags_repair_when_unambiguous`, `literal_repair_rejects_missing_required_argument_and_unknown_tool`, `literal_repair_rejects_two_conflicting_tools`, `truncated_object_brace_repairs_and_open_string_does_not`, `fenced_tool_examples_are_not_repaired`, `literal_json_read_file_repairs_when_schema_matches_loopback`, `repaired_write_file_still_requires_headless_approval`, `literal_repair_falls_back_when_required_argument_is_missing`, `repaired_literal_write_file_still_requires_approval`, `invalid_literal_tool_call_does_not_execute`.

Partial search timeout selectors: `search_timeout_returns_partial_matches_skipped_directories_and_path_filter`, `glob_timeout_returns_partial_matches_skipped_directories_and_path_filter`, `bounded_queries_handle_cancellation_and_deadline_without_false_complete`, `search_card_counts_hits_caps_lines_and_names_a_deadline`, `bounded_queries_report_result_and_file_limits_with_stable_order`.

Paired eval-matrix comparison selectors: `eval_matrix_paired_sample_is_identical_across_variants_for_a_fixed_seed`, `eval_matrix_paired_difficulty_uses_metadata_then_historical_buckets`, `eval_matrix_paired_report_includes_stratum_rates_deltas_and_ci`, `eval_matrix_paired_nonsignificant_difference_is_reported`, `eval_matrix_paired_clear_gain_is_significant`, `eval_matrix_paired_rejects_unmatched_task_ids`, `eval_matrix_paired_cli_compare_writes_report_without_touching_config`.

Cold-start selectors: `startup_timing_records_required_phases_in_order`, `startup_timing_marks_deferred_work`, `doctor_startup_flag_parses_and_ca_doctor_stays_a_prompt`. Integration: `cargo test --locked --offline --test cli doctor_startup_reports_phase_breakdown_without_rewriting_config -- --exact` and `cargo test --locked --offline --test cli headless_ping_records_deferred_repo_probe_before_first_request -- --exact`.

Steer-running-command selectors: `steer_running_command_defaults_to_cancel_and_parses_modes`, `steer_background_moves_a_running_command_and_keeps_output`, `steer_wait_leaves_the_running_command_in_the_foreground`, `steer_cancel_still_kills_the_foreground_command`, `steer_background_run_command_returns_await_job_usage_and_keeps_output`, `unmarked_model_jobs_are_not_steer_run_commands`.

Destructive-edit selectors: `destructive_edit_threshold_edges_use_strictly_more_than_half`, `destructive_edit_small_files_are_exempt`, `destructive_edit_byte_loss_trips_when_lines_stay`, `destructive_edit_write_of_existing_file_reports_line_loss`, `destructive_edit_loss_percent_defaults_and_parses`, `destructive_edit_unreadable_existing_file_requires_approval`, `destructive_edit_approval_card_names_removed_lines`, `yolo_destructive_write_requires_approval`, `auto_review_destructive_write_requires_approval`, `yolo_small_file_rewrite_stays_auto_allowed`, `deny_rule_still_blocks_destructive_write`, `allow_rule_destructive_write_still_requires_approval`, `yolo_reclassify_keeps_destructive_write_card`, `headless_yolo_destructive_write_fails_instead_of_rewriting`, `service_generic_approval_does_not_satisfy_destructive_write_hold`, `service_allow_rule_destructive_write_approval_includes_loss_and_preview`.
`execute_code` sandbox selectors: `execute_code_rejects_include_str_of_a_host_file`, `nested_run_command_cannot_write_outside_workspace_when_parent_sandbox_is_required`, `forbidden_compile_macros_are_rejected_across_paths_and_whitespace`, `plain_identifiers_strings_and_comments_are_not_compile_macros`, `trusted_rustc_is_an_absolute_compiler_and_ignores_rustc_env_name`, `required_sandbox_compiles_and_runs_a_trivial_script`, `a_script_reads_an_allowed_file_and_a_rejected_call_returns`, `code_mode_spawn_agent_uses_manager_admission_and_keeps_approval_rules`.

Harness audit lint selectors: `harness_lint_clean_fixture_has_no_findings`, `harness_lint_flags_oversize_agents_md`, `harness_lint_flags_broken_relative_links`, `harness_lint_flags_missing_file_and_command_references`, `harness_lint_flags_nested_contradictory_rules`, `harness_lint_flags_missing_and_invalid_skill_frontmatter`, `harness_lint_flags_duplicate_skill_names_across_loaded_roots`, `harness_lint_flags_oversize_skill_body_and_long_description`, `harness_lint_flags_missing_helpers_and_nonexecutable_scripts`, `harness_lint_never_executes_skill_scripts`, `security_audit_includes_agents_and_skill_lint_findings`, `security_audit_lint_warnings_are_not_errors_unless_strict`, `audit_cli_parses_json_and_strict_flags`.

Reviewed-session regression selectors: `eval_matrix_reviewed_session_capture_requires_reviewed_flag`, `eval_matrix_reviewed_session_capture_redacts_secrets_in_fixture_and_expectations`, `eval_matrix_reviewed_session_replay_checks_editable_expectations`, `eval_matrix_reviewed_session_mutate_fails_each_tool_call_mutant`, `eval_matrix_reviewed_session_mutate_reports_surviving_weak_fixture`, `eval_matrix_reviewed_session_cli_capture_and_mutate`, `eval_matrix_reviewed_session_cli_loads_session_id_from_sessions_dir`.
`web_fetch` SSRF selectors: `ssrf_classifier_rejects_private_and_metadata_targets`, `production_policy_refuses_loopback_first_hop`, `rebinding_resolver_connects_only_to_checked_addresses`, `mixed_public_and_private_resolution_is_refused`, `test_policy_fetches_loopback_server`, `web_fetch_streams_chunked_text_through_cap_with_truthful_marker`, `web_fetch_rejects_status_binary_invalid_utf8_and_timeout_without_bodies`, `web_fetch_writes_an_oversized_page_and_does_not_cache_it`.
Cold identity inventory delivery selectors: `recorded_delivery_prepares_cold_identity_inventory_without_repeating_execution`, `warmed_large_legacy_history_survives_short_identity_scan`, `warmed_identity_scan_waits_for_probe_cache_instead_of_missing`, `identity_probe_cache_rejects_same_length_rewrite_even_with_restored_mtime`.

Destructive-edit selectors: `destructive_edit_threshold_edges_use_strictly_more_than_half`, `destructive_edit_small_files_are_exempt`, `destructive_edit_byte_loss_trips_when_lines_stay`, `destructive_edit_write_of_existing_file_reports_line_loss`, `destructive_edit_loss_percent_defaults_and_parses`, `destructive_edit_approval_card_names_removed_lines`, `yolo_destructive_write_requires_approval`, `auto_review_destructive_write_requires_approval`, `yolo_small_file_rewrite_stays_auto_allowed`, `deny_rule_still_blocks_destructive_write`, `allow_rule_destructive_write_still_requires_approval`, `yolo_reclassify_keeps_destructive_write_card`, `headless_yolo_destructive_write_fails_instead_of_rewriting`.

Prefix-grant selectors: `deny_rule_still_denies_a_prefix_granted_command`, `residual_command_under_a_prefix_grant_still_asks`, `live_card_a_does_not_grant_a_prefix`.
Host-key approval-hold selectors: `model_preview_cannot_hide_a_destructive_write_or_delete`, `yolo_model_preview_cannot_hide_a_destructive_write`, `yolo_model_preview_cannot_hide_a_delete`, `headless_yolo_model_preview_cannot_hide_a_destructive_write`, `headless_yolo_model_preview_cannot_hide_a_delete`, `service_allow_rule_model_preview_cannot_hide_a_destructive_write`, `service_allow_rule_model_preview_cannot_hide_a_delete`, `child_yolo_model_preview_cannot_hide_a_destructive_write_or_delete`, `execute_code_model_preview_cannot_hide_a_destructive_write_or_delete`, `model_preview_approval_card_shows_the_real_proposed_change`, `live_formatter_ticket_preview_is_the_bytes_the_hold_measures`, `model_host_keys_are_stripped_unless_a_live_ticket_matches`, `formatter_enabled_prepare_attaches_host_preview_after_model_keys_are_stripped`, `model_supplied_non_object_private_batch_does_not_panic`.
Untrusted `web_fetch` provenance selectors: `fetch_provenance_rejects_url_that_is_only_a_prefix_of_a_typed_url`, `fetch_provenance_rejects_url_embedded_in_a_longer_typed_url`, `fetch_provenance_matches_normalized_typed_url_tokens`, `child_web_fetch_after_read_rechecks_provenance_after_network_approval`, `child_web_fetch_allows_url_the_parent_user_typed`, `child_web_fetch_ignores_url_only_in_the_child_task`, `execute_code_yolo_web_fetch_after_read_requires_approval_for_untyped_url`, `execute_code_yolo_web_fetch_runs_when_user_typed_the_url`, `yolo_web_fetch_after_file_read_requires_approval_for_untyped_url`, `yolo_web_fetch_runs_when_user_typed_the_url`, `headless_yolo_web_fetch_fails_when_url_was_not_typed_after_file_read`.

```sh
python3 scripts/check-change.py --selector <test-name>
```

Do not run two Cargo stages against the same target directory.

Historical gates, including the BUG-340 ca 0.1.98 install record, are in [docs/archive/TESTING-qualifications-2026-11.md](docs/archive/TESTING-qualifications-2026-11.md).
