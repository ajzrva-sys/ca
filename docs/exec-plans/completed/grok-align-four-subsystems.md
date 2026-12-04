# grok-align-four-subsystems — Compaction, reviewer capability, turn budget, fd lifecycle

Status: COMPLETE
Owner/session: ses_ffe5df06df85fffe6ulBdEtmab
Last updated: 2026-11-24

## Goal

Four live production failures stop working because of the way their subsystems
are written. Align those four subsystems with the architecture the grok-build
oracle exhibits, without removing any feature.

## Non-Goals

- No broader agent-loop rewrite. Only the four failing subsystems.
- No oracle source is copied. Behavior is reproduced from observation; see
  `docs/grok-ca-recommendations.md`.
- No weakening of approval checks. Destructive and Ask-classified commands stay
  refused in children (`AGENTS.md` guardrail).

## Evidence and Current Behavior

The four failures, each with a root cause in the tree before this change:

1. **Compaction dead-end.** `Compaction failed: checkpoint quality validation
   failed after one repair: summary exceeds 4096 estimated tokens`.
   `validate_generated_checkpoint` (`src/context.rs`) returned `ByteLimit` and
   `TokenLimit` as hard failures, and the one "repair" regenerated the summary
   from scratch so it structurally could not shorten. The grok compaction
   validator (`oracles/grok-build`, read-only) checks only non-empty text and
   balanced tags, and manages size on the input side.
2. **Reviewer has no shell.** The independent reviewer reported "this
   environment has no shell/command tool". Its spawn grants were hard-coded to
   `["read_file","search_files","glob","list_dir"]`.
3. **30-turn dead-end.** `Failed: subagent exceeded maximum 30 turns`, then
   `Completion held: independent reviewer finished without approval`. The
   shared `DEFAULT_MAX_TURNS = 30` applied to the reviewer, turn exhaustion
   returned `Err`, and the review gate mapped that straight to `Blocked` with no
   retry.
4. **FD exhaustion.** `run_command` / `execute_code` / `monitor` failed with
   `Too many open files (os error 24)`. Every job leaked two descriptors:
   `CaptureState.stdout/stderr` stayed open after `finish_with_outcome`, and
   `JobRecord`s were inserted into `Inner.jobs` and never removed.

`Inferred` where the plan drew a conclusion rather than a direct observation is
marked in the milestone text below.

## Scope

Allowed files: `src/context.rs`, `src/inference_artifacts.rs`, `src/jobs.rs`,
`src/automatic_review.rs`, `src/agent/subagent.rs`, `src/execution_grant.rs`,
`src/host_evidence.rs`, `src/publish_receipt.rs`, `src/main.rs`,
`src/agent/lifecycle.rs`, `src/plan_workflow_runtime.rs`,
`src/proactive_delegation.rs`, `Cargo.toml`, `Cargo.lock`, docs.

Forbidden files/areas: `oracles/`, `reference/`, `ca-hrs-252/`. Approval
classification and destructive-command refusal must not be weakened.

Runtime state affected: none. This is a source change; a new process is
required after install.

## Design and Invariants

- The eight-section checkpoint format, structural validation with exactly one
  repair, the independent-review completion gate, the job/status UI, and all
  tools stay. Length is never a compaction failure.
- `AdmittedExecutionGrant::authorize_command` accepts the `"*"` sentinel
  (`execution_grant::COMMAND_SCOPE_WILDCARD`). Exact scopes stay exact-match.
- A child refuses any invocation that resolves to `Prompt`/`ExplicitPrompt`.
  Ask-classified destructive commands stay refused.
- `AgentSpawnRequest.max_turns: Option<usize>` overrides the configured run
  limit per spawn. The global default of 30 is unchanged.

## Milestones

### M1 — job fd lifecycle (FIX 4)

- `src/inference_artifacts.rs`: `CaptureState.stdout/stderr` became
  `Option<tokio::fs::File>`; `finish_with_outcome` drops both after sync.
  `append` early-returns once a handle is gone.
- `src/jobs.rs`: `JobState.retired` caches the terminal `JobInfo`; the bounded
  live buffers are released at retirement. `Inner.retire_finished` runs at
  terminal status once both pipe readers have drained and evicts the oldest
  retired records past `FINISHED_RETAINED = 64`. `drain_readers` is bounded by
  `READER_DRAIN_TIMEOUT = 5s`.
- Tests: `finished_jobs_release_their_capture_descriptors` (50 sequential jobs
  return the open-fd count to baseline), `capture_handles_close_when_a_job_finishes`,
  `finished_job_records_are_bounded`.
- Result: focused green. The fd test fails on the pre-change tree.

### M2 — compaction never fails on length (FIX 1)

- `validate_generated_checkpoint` keeps every structural check and drops
  `ByteLimit`/`TokenLimit` from its failure set. `checkpoint_length_violations`
  reports them separately.
- One repair is used for either a structural failure or a length-only excess.
  After it, `truncate_checkpoint_to_limits` clips section bodies largest-first
  (Open Issues earliest on a tie) and always keeps the eight headings with
  `(none)` placeholders. Length never returns `Err`.
- `budgeted_checkpoint_source` caps the serialized transcript at
  `CHECKPOINT_OUTPUT_TOKENS * 4` bytes: tool results keep their head, long text
  keeps both ends, and provenance spans are rebased onto the clipped copy.
  `merge_bounded_prior_summary` clips a carried-forward summary at a section
  boundary.
- Provider `OutputTokenLimit` after its one retry falls back to the previous
  summary, else an eight-section skeleton, so compaction always commits.
  Degenerate-too-short after three attempts stays a failure.
- Tests: `checkpoint_quality_enforces_separate_byte_and_token_limits` rewritten
  to truncation/acceptance; `length_excess_gets_one_shorten_repair_and_commits`,
  `incremental_prior_summary_is_bounded_at_a_section_boundary`,
  `provider_output_limit_falls_back_to_the_previous_checkpoint`,
  `oversized_transcript_projection_is_capped` added.
  `checkpoint_quality_rejects_nonempty_invalid_output_after_one_repair` and the
  incremental `hrs293_incremental_*` tests stay green.

### M3 — reviewer execution capability (FIX 2)

- `REVIEW_CHILD_TOOLS` adds `run_command` and `execute_code`; the spawn grant
  and the pinned `spawn_agent` authorization both use it, with
  `command_scopes: ["*"]`. `authorize_tool` fails closed with
  `automatic candidate review requires an authorized run_command tool` when the
  tool policy strips execution.
- The reviewer prompt allows the verification commands the task names and
  requires `verification_ran: bool` in the structured report. Per-check ran
  flags live in `summary`.
- The frozen child policy already carries the session grants, so a reviewer
  command resolves `AllowedByRule` only where the parent session would run it
  non-interactively. Ask-classified commands stay refused.
- `explore` and `plan` presets gain `run_command` and drop it from
  `disallowed_tools`; `write_file`/`edit_file` stay disallowed. The legacy
  headless `explore` narrowing to local reads is unchanged.
- Tests: `review_child_grants_carry_execution_with_a_wildcard_command_scope`,
  `authorize_fails_closed_when_the_tool_policy_strips_execution`,
  `review_report_schema_requires_verification_ran`,
  `reviewer_child_runs_non_destructive_commands_and_refuses_destructive_ones`,
  `wildcard_command_scope_admits_any_command_but_exact_stays_strict`,
  extended `builtin_read_only_agents_do_not_silently_receive_process_capable_lints`.
  `named_agent_presets_narrow_to_run_policy_but_explicit_grants_remain_strict`
  re-audited and kept strict.

### M4 — turn budget and review-gate retry (FIX 3)

- `AgentSpawnRequest.max_turns: Option<usize>` applied in `run_record`. All
  construction sites pass `None` except the review spawn, which passes
  `Some(REVIEW_CHILD_MAX_TURNS = 256)`. The configured default of 30 is
  unchanged.
- Turn exhaustion is reported with the shared
  `subagent::TURN_EXHAUSTED_PREFIX` marker. `automatic_review::run` respawns a
  fresh reviewer once on that failure, inside the spawn section so it does not
  spend a `run_barrier` candidate attempt. A second exhaustion returns
  `reviewer ran out of turns — raise agent.subagent_max_turns or /continue to
  retry`, which the gate surfaces as `Completion held: …`.
- Tests: `reviewer_turn_exhaustion_respawns_once_without_spending_a_candidate_attempt`,
  `hrs293_turn_exhaustion_holds_completion_with_an_actionable_message`.
  `hrs293_review_findings_integrate_but_exhaustion_and_stale_results_cannot_finish`
  stays green — findings exhaustion is not turn exhaustion.

## Acceptance Criteria

- `/compact` on a session whose summary would exceed the limits commits a
  truncated eight-section summary instead of failing.
- The independent reviewer reports `verification_ran` and can run a
  non-destructive verification command; a destructive one is refused.
- A reviewer that runs out of turns is retried once and then held with an
  actionable message, without consuming a candidate attempt.
- After many jobs, the process open-fd count returns to its baseline.

## Validation

- `python3 scripts/check-pyramid.py` — passed (comment ceiling, TUI
  blocking-call ban, oracle-include ban).
- `python3 scripts/check-change.py --release --selector …` across all four
  milestone test sets — passed. Receipts:
  `scratch/check-change/runs/20261124T222740Z-56601/report.json` (FIX 4),
  `20261124T225809Z-60733` (FIX 1), `20261124T232121Z-63608` (FIX 2), and the
  consolidated run recorded in `CONTINUITY.md`.
- Manual smoke checks listed in the source plan are recorded as blocked if they
  did not run; see `CONTINUITY.md`.

## Recovery and Rollback

Each fix is independent and revertible by step. `tools/bug257_install.sh`
preserves a hashed recovery copy of the prior binary; the path is recorded in
`CONTINUITY.md`. If a step's focused tests could not pass within three bounded
repair attempts the step would stop and be reported — no validation or approval
check is weakened to force a pass.

## Completion Record

All four milestones landed in one release. Three pre-existing
`context::tests` failures
(`checkpoint_source_quotes_preserve_identifier_associations_after_reopen`,
`checkpoint_source_quotes_are_bounded_without_reclassifying_evidence`,
`legacy_checkpoint_reattachment_uses_original_messages_and_keeps_unmatched_holds`)
fail identically on the pristine tree before this change and are not caused by
it. They are recorded in `CONTINUITY.md` as known gaps.
