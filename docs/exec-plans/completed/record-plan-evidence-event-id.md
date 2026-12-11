# RPE-001 — Surface `recorded_event_id` so `record_plan_evidence` works

Status: COMPLETE
Owner/session: Hermes Agent (mimo-v2.6-pro-ultraspeed), 2026-12-09
Last updated: 2026-12-09

## Goal

Every model-initiated `run_command` tool result records a work event and appends
`recorded_event_id: <uuid>`, and `record_plan_evidence` rejection errors name the
offending field and list recoverable event ids, so plan tasks can be completed.

## Non-Goals

Model-side tool hallucination (`grep`), MiMo incomplete provider streams,
`stale plan revision` CAS churn, headless job-completion formatting
(`src/headless.rs`), and the pre-existing test-default failures recorded in
`NEXT_STEPS.md`.

## Evidence and Current Behavior

- `src/agent/registry.rs` `RecordPlanEvidenceArgs` promised `recorded_event_id`
  "in the output of the shell command that produced the event", but the
  model-initiated `run_command` path (`src/agent/tools.rs` `classify_job_result`)
  appended only `Stored log: {"artifact_id": …}` and never called
  `WorkState::record_event`. Surfacing existed only for direct shell
  (`src/main.rs` `shell-<job_id>`) and plan-workflow Implement stages.
- Session logs under `~/.local/share/ca/sessions/` (2026-12-09 sessions
  faebdbe2 / da6b61bc / 59696d51): 301 `run_command` calls, 0 outputs contained
  `recorded_event_id`, 286 contained `Stored log:`. All 32 `record_plan_evidence`
  calls across all session logs errored (12× invalid work tool arguments from the
  compound `artifact_id`, 2× unknown validation event from the artifact UUID head,
  rest stale-revision/invalid). `record_plan_evidence` had a 100% failure rate.
- `src/work.rs:296` `CompletionWithoutEvidence` made plan completion impossible
  without a recorded event id.
- Inferred: the model improvised ids from `Stored log` `artifact_id`
  (`<uuid>-<sha64>`) because no valid id was ever surfaced outside the gated paths.

## Scope

Allowed files: `src/main.rs`, `src/work.rs`, `src/agent/registry.rs`,
`src/agent/client_tests.rs`, `src/model_meter.rs`,
`docs/exec-plans/`, `CONTINUITY.md`, `NEXT_STEPS.md`.
Forbidden files/areas: `ca-hrs-252/`, `oracles/`, `reference/`; no `git init`;
no install; no `Cargo.toml` bump.
Runtime state affected: model-visible `run_command` tool text gains one trailing
`recorded_event_id: <uuid>` line; `WorkState.events` gains one entry per
`run_command`; `WorkError::UnknownEvent` gains a second field.
Interfaces and dependencies: `execute_tool_dispatch_with_email` (the single call
site of the renamed hook); `WorkEventId`/`TaskId` Display round-trip
`Uuid::parse_str`; `tools/plan_workflow_pty.py:216` regex expects the appended id.

## Design and Invariants

`record_plan_workflow_command` became `record_run_command_event` and dropped its
plan-workflow gate: for `name == "run_command"` it records a `Test`/`Command`
event (by `command.contains("test")`) and appends `recorded_event_id: {id}` to
`ToolExecutionResult::Command` (fresh runs; `success` recorded as given) and
`ToolExecutionResult::Success` (loop_refine cache replays; recorded as
successful). Non-`run_command` names (including `shell-<job_id>`) are untouched,
so the direct-shell path cannot double-append. The id is attachable evidence;
the existing `event_success` rule still requires a successful event to complete
a task. `UnknownEvent(WorkEventId, String)` now lists the 5 most recent recorded
ids; `InvalidArguments` strings now read
`"<tool>: <field> <expected>"`, with `event_id` explicitly warning against the
`Stored log` artifact_id.

## Milestones

### M1 — RED: surfacing tests
- `src/main.rs` `flt300_submission_tests`: `run_command_result_carries_recorded_event_id_for_plan_evidence`,
  `run_command_cache_replay_carries_recorded_event_id_for_plan_evidence`.
- Expected: compile error `cannot find function record_run_command_event` (observed).

### M2 — GREEN: record + append on every run_command result
- `src/main.rs`: renamed hook, unconditional recording.
- Expected: both tests `... ok` (observed).

### M3 — RED/GREEN: field-level `InvalidArguments`
- `src/work.rs` test `record_plan_evidence_invalid_arguments_name_field_and_format`;
  per-field messages in `execute_model_tool`.
- Expected: red shows bare `invalid work tool arguments: record_plan_evidence`
  (observed); green shows `event_id` + `recorded_event_id` in the message (observed).

### M4 — RED/GREEN: `UnknownEvent` lists recent ids
- `src/work.rs` test `record_plan_evidence_unknown_event_lists_recent_ids`;
  variant `UnknownEvent(WorkEventId, String)`.
- Expected: red message lacks ids (observed); green lists them (observed).

### M5 — schema text + gates
- `src/agent/registry.rs` doc comment and tool description hardening.
- Aggregate `check-change.py` with all three selectors; `scripts/verify.sh`.

## Acceptance Criteria

- `record_plan_evidence` can be satisfied end-to-end from a surfaced id
  (locked by `run_command_result_carries_recorded_event_id_for_plan_evidence`).
- Cache replays also carry an id
  (`run_command_cache_replay_carries_recorded_event_id_for_plan_evidence`).
- Argument errors name the field and expected format
  (`record_plan_evidence_invalid_arguments_name_field_and_format`).
- Unknown-event errors list recoverable ids
  (`record_plan_evidence_unknown_event_lists_recent_ids`).
- Existing evidence rule unchanged
  (`work::tests::evidence_must_reference_a_recorded_event_before_completion`).

## Validation

Focused: `python3 scripts/check-change.py --selector carries_recorded_event_id --selector record_plan_evidence_invalid_arguments_name_field --selector record_plan_evidence_unknown_event_lists_recent_ids` →
`scratch/check-change/runs/20261210T041900Z-7659/report.json` passed
(pyramid, focused, format, lint; all four tests `... ok`).

Completion: `bash scripts/verify.sh` →
`scratch/verify/20261210T043058Z-25673/report.json` status failed, but every
failure predates this change and sits in untouched code paths (see
`NEXT_STEPS.md` "Recorded pre-existing test-default failures"): builtin tool
lock 128 vs 131 (`src/agent/registry.rs:3081`, registrations exist for the
subagent tool family; this change edited description strings only),
`builtin_workflow_tree` snapshot digest drift (`deep_research_definition`
serde bytes; workflow code untouched), `every_feature_script_drives` needs
`.ca/skills/verify-ca/references/features` which is absent from this checkout,
and `cross_provider_subagents_cli` asserts a literal `[Completed]` marker in
privacy-masked `await_agent` output (subagent/privacy code untouched).
test-default: 5385 passed / 4 failed; the four tests of this plan passed in the
same run. Also repaired two pre-existing lint failures that blocked the lint
stage on untouched files: `src/agent/client_tests.rs` unused `mut`,
`src/model_meter.rs` `field_reassign_with_default`.

Manual/visual: none (no install performed; no signed install requested).

Blocked checks: none remaining. The full `verify.sh` gate is green at
`scratch/verify/20261211T135606Z-24322` (test-default 5390 passed, test-all-features
5546 passed, 0 failed) after the four pre-existing failures were repaired. Live TUI
acceptance still needs a signed install, not requested.

## Progress

- [x] M1 RED surfacing tests
- [x] M2 GREEN record + append
- [x] M3 RED/GREEN field-level InvalidArguments
- [x] M4 RED/GREEN UnknownEvent recent ids
- [x] M5 schema text, aggregate focused gate, full gate evaluated
- [x] Full `verify.sh` green after the four recorded pre-existing failures were repaired (follow-up scope: builtin lock 131 + group-tool samples, snapshot digest, `.ca/skills/verify-ca` reconstruction, `await_agent` projection gate)

## Decisions

- Unconditional surfacing (not gated on plan or workflow state): makes the
  documented contract true everywhere; matches the existing direct-shell path.
  Evidence: tool description text in `src/agent/registry.rs`.
  Consequence: every `run_command` output gains one line; event list grows per
  call within a session.
- `Success` (cache replay) arm records the event as successful: the cached run
  did succeed; `store_indexed` stores pre-append text so replays get a fresh id.
- Did not touch the builtin-tool lock count (128→131), the workflow snapshot
  digest, the subagent fixture, or the missing `.ca/skills` content: they belong
  to other in-flight work and the locks are there to catch it.

## Surprises and Discoveries

- The failing sessions were plain-plan sessions (no plan-workflow Implement
  stage), which is why the gate in `record_plan_workflow_command` starved them.
- `execute_model_tool`'s `invalid` closure discarded field context; the model
  retried the identical bad call 4× in one session because the error named
  nothing.
- Full gate was not green at baseline: its lint stage already failed on two
  untouched files before this change (fixed here because they blocked the gate).

## Recovery and Rollback

Idempotence: all steps are source edits; check-change runs are disposable and
safe to repeat. The appended `recorded_event_id` line is additive; removing the
`record_run_command_event` body restores prior output shape.
Recovery: revert the diffs in `src/main.rs`, `src/work.rs`,
`src/agent/registry.rs` (behavior) and `src/agent/client_tests.rs`,
`src/model_meter.rs` (lint-only); no state files, installs, or migrations were
touched. No Git history exists in this checkout by design; provenance is the
check-change receipts cited above.

## Completion Record

2026-12-09: four TDD cycles complete; focused aggregate green
(`scratch/check-change/runs/20261210T041900Z-7659/report.json`); full gate run
and evaluated (`scratch/verify/20261210T043058Z-25673/report.json`) with four
pre-existing failures recorded in `NEXT_STEPS.md`; no install performed.

2026-12-11: the four recorded failures repaired in follow-up scope and the full
`verify.sh` gate green (`scratch/verify/20261211T135606Z-24322`). Tree published
to `github.com/ajzrva-sys/ca` as one commit bundling AGT-272, RSI-274, the
DEF-stack work, and this plan after explicit scope disclosure.
