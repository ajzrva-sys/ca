# RSI-274 — Verified runbooks and guarded tool reuse

Status: COMPLETE
Owner/session: current implementation
Last updated: 2026-12-08

## Goal

After a focused host verification pass, store a compact runbook and offer it on a later similar turn. Between tool results, run the next already-authored tool call when a closed guard matches and permission allows it, and skip that model wake. Model weights, tool schemas, and approval stay as they are.

## Non-Goals

- No weight update, SFT, PPO, or critic model.
- No change to tool schemas, permission classification, sandbox policy, or approval cards.
- No background supervisor and no edit to the LRN-166 hold.
- No replacement of workflow runs, agent graphs, or `src/harness_controller.rs`.
- No OpenTelemetry exporter, drift dashboard, or token-to-money product.
- No live provider call from the verification handler. The host planner writes the candidate JSON in the extraction schema. `EXTRACTION_PROMPT` and `parse_model_runbook` are the model boundary for a later call.
- No injection of a runbook whose `fresh_passes` is still 0.
- No execution of a model-authored guard expression.

## Evidence and Current Behavior

- `OutcomeTracker::record_host_verification` in `src/session_outcome.rs` marks `Passed` with `VerificationScope::FocusedChecks` only when the receipt digest is 64 hex characters, a repository revision is present, and `selected_recipes` is non-empty. A model self-report does not set that status.
- `src/provider_trace.rs` is default-off, size-capped, and redacted. `ProviderTraceHub::directory` is the trace folder.
- `src/learning.rs` and `src/harness_guidance.rs` already distill sessions and swap one evaluated prompt paragraph. LRN-166 background activation stays held.
- `src/workflow.rs` and `src/agent_graph.rs` are task DAGs with evidence gates. They do not store literal tool arguments for replay.
- `agent.loop_refine` in `src/config.rs` defaults false. `start_llm_turn` in `src/main.rs` keeps the cached system prefix and puts turn-local text on `transient_user_prompts`.
- `continue_after_tool_resolutions` in `src/main.rs` is the point that wakes the model after tools. `execute_tool_dispatch_with_email` and `start_completed_tool_batch` remain the native tool path.
- `permission::evaluate` returns `Allow`, `Ask`, `Deny`, or `NoMatch`. Ask and Deny already raise or block in the existing batch. This plan does not call that batch unless `evaluate` returns `Allow`.
- Inferred: a second provider request inside `AutomaticVerificationFinished` would change verification completion and needs a request budget this handler does not have. The host planner is the rewriter for this slice.

Definitions:

- Runbook: a bounded procedure derived from a verified trajectory.
- Fresh pass: a later focused verification success on a turn that was shown that runbook.
- Decision graph: at most eight literal tool calls with closed guards.
- Certificate: hashes that record a skipped model wake. It does not store raw arguments or raw output.

## Scope

Allowed files:

- `src/runbook.rs`
- `src/decision_graph.rs`
- `src/main.rs`
- `src/config.rs`
- `src/app.rs`
- `src/session_outcome.rs`
- `docs/exec-plans/active/RSI-274-verified-runbooks-and-guarded-reuse.md`
- `NEXT_STEPS.md`
- `CONTINUITY.md` after the install receipt

Forbidden files/areas:

- `oracles/`, `reference/`, `ca-hrs-252/`
- `src/learning.rs`, `src/workflow.rs`, `src/agent_graph.rs`, `src/harness_controller.rs`, `src/permission.rs`
- Runtime config, sessions, and secrets
- Tool schema text and approval copy

Runtime state affected:

- Profile data directory `runbooks/library.json`, created only when `[agent] runbooks` is true and a capture is stored.
- `decision-certificates.jsonl` under the provider trace directory, created only when tracing is on and a certified step runs.
- In-process outcome events for runbook decisions and certificate hashes.

Interfaces and dependencies:

- Config keys `agent.runbooks` and `agent.decision_graph`, both default false.
- `ToolRegistry::builtins().validate` for graph arguments.
- `permission::evaluate` before any reused tool batch.
- `start_completed_tool_batch` for the native call.

## Design and Invariants

Runbooks live in `src/runbook.rs`. A capture runs only when the flag is on, verification is a focused pass, the user has not rejected or undone the turn, and the status is not stale. The host planner emits the extraction JSON. The leakage screen rejects private paths, key-shaped tokens, harness control lines, denylisted session or tool-call ids, actions over 512 bytes, and fenced blocks over 40 lines. Failures are not written. Stored runbooks start at `fresh_passes: 0` and are invisible to retrieval until a later focused pass on a turn that was shown them. Retrieval is keyword overlap, at most two runbooks, under 4 KiB. The preface is untrusted turn-local text, not part of the cached system prefix. The library is capped at 64 entries. Disk IO is `spawn_blocking`.

Decision graphs live in `src/decision_graph.rs`. The model may include `{"edg":[...]}` in an assistant message. A malformed graph, a cycle, a placeholder, an unknown tool, or a schema failure leaves no graph. Guards are `previous_success`, `file_exists:<relative path>`, and `receipt_exit_zero:<node>`. After tool results, one eligible node whose permission is `Allow` is appended as a normal tool call and run through `start_completed_tool_batch`. Ask, Deny, NoMatch, several eligible nodes, an empty set, a native error, or eight native steps wake the model. Certificates store hashes and the skipped callback id.

Both flags default false. An unset config behaves as this tree did before the change.

## Milestones

### M1 — Runbook library

- `src/runbook.rs` capture, leakage screen, retrieval, preface.
- A focused pass stores a candidate that retrieval hides until `fresh_passes` is 1.
- A home path and a long fence are rejected and not stored.
- Flag off writes nothing and adds no preface.

### M2 — Runbook wiring

- `agent.runbooks` defaults false.
- Turn preface uses `transient_user_prompts`.
- `AutomaticVerificationFinished` records partial progress and, on a focused pass, archives a clean candidate off the UI tick.

### M3 — Decision graph

- `src/decision_graph.rs` parse, controller, certificates.
- Tests: single-step bypass, two-step chain, guard or Ask fallback, exhaustion, placeholder or cycle dropped.

### M4 — Decision-graph wiring

- `agent.decision_graph` defaults false.
- `continue_after_tool_resolutions` dispatches one allowed node or wakes the model.
- Outcome ring holds 32 certificate hashes. Trace append runs only when tracing is on.

## Acceptance Criteria

- `runbook::tests::verifier_pass_stays_hidden_until_a_fresh_pass` passes.
- `runbook::tests::private_path_and_long_fence_are_not_stored` passes.
- `runbook::tests::retrieval_returns_the_matching_runbook_under_the_byte_cap` passes.
- `runbook::tests::flag_off_does_not_write_or_preface` passes.
- `decision_graph::tests::one_allowed_node_skips_the_model_and_records_a_certificate` passes.
- `decision_graph::tests::second_node_waits_for_the_first_receipt` passes.
- `decision_graph::tests::missing_file_or_ask_wakes_the_model` passes.
- `decision_graph::tests::finished_graph_wakes_the_model_once` passes.
- `decision_graph::tests::placeholder_or_cycle_drops_the_graph` passes.
- With both flags absent, prompt assembly and tool continuation are unchanged.

## Validation

Focused:

- `python3 scripts/check-change.py --selector runbook::tests --selector decision_graph::tests --selector session_outcome::task_evidence_tests::runbook_events_and_certificate_ring --release`

Completion:

- `bash tools/bug257_install.sh` on that same artifact.

Manual/visual:

- Not run. Both features are default off and have no new TUI surface.

Blocked checks:

- No live before/after success rate. That needs a credentialed case suite and stays out of this plan.
- `./scripts/verify.sh` is not required for this bounded addition.

## Progress

- [x] M1 runbook library
- [x] M2 runbook wiring
- [x] M3 decision graph
- [x] M4 decision-graph wiring
- [x] Focused check and install

## Decisions

- Decision: the verification handler does not start a provider request.
  Evidence: `AutomaticVerificationFinished` has no request budget, and a second model call would change when verification completes.
  Consequence: `judge` writes the extraction JSON with the host planner. `parse_model_runbook` still accepts that schema, including a future model body.
- Decision: reused tools go through `start_completed_tool_batch` only after `permission::evaluate` returns `Allow`.
  Evidence: Ask and Deny are the existing approval outcomes.
  Consequence: an approval-worthy command wakes the model instead of skipping it.
- Decision: both flags default false.
  Evidence: `agent.loop_refine` and `agent.model_meter` use the same pattern.
  Consequence: the installed binary matches current behavior until the user sets a flag.

## Surprises and Discoveries

- `src/harness_controller.rs` is the promote/rollback driver for a harness cycle, not a per-tool controller. The new controller is `src/decision_graph.rs`.
- `start_completed_tool_batch` joins its worker before returning. Calling it from `continue_after_tool_resolutions` matches the existing tool-batch wait.

## Recovery and Rollback

Idempotence: writing the library replaces `library.json` by a temp file and rename. A second capture of the same body keeps the same id. Certificate append is additive and stops past 64 KiB.

Recovery: set both flags false and start a new process. Remove the profile `runbooks/` directory to drop stored procedures. Sessions are not part of that directory. The installer keeps the previous `ca` binary as a recovery copy.

## Completion Record

Changed files: `src/runbook.rs`, `src/decision_graph.rs`, `src/main.rs`, `src/app.rs`, `src/config.rs` (`agent.runbooks`, `agent.decision_graph`), `src/session_outcome.rs`, `NEXT_STEPS.md`, `CONTINUITY.md`, this plan.

Commands and results: `python3 scripts/check-exec-plan.py` passed. `cargo clippy --locked --offline --bin ca -- -D warnings` passed. Focused `cargo test --bin ca --offline` ran 13 tests, 0 failed (`runbook::tests`, `decision_graph::tests`, `runbook_events_and_certificate_ring`, `hrs253_host_verification_preserves_scope_and_invalidates_mutations`). `python3 scripts/check-change.py` with selectors `runbook::tests`, `decision_graph::tests`, and `session_outcome::task_evidence_tests::runbook_events_and_certificate_ring`, plus `--release`, passed. Stages: pyramid 27.147s, focused 109.908s, format 4.337s, lint 53.274s, release 173.596s. `bash tools/bug257_install.sh` installed that artifact. `ca --version` reports `ca 0.1.225`.

Artifacts (receipt paths, logs): `scratch/check-change/runs/20261208T140631Z-82595/report.json`. Installed `/Users/aji/.local/bin/ca` SHA-256 `2d9102deeab0c41e6851d859af0ddd356b0f9ddccc0c3bf71997224565d514d9`. Recovery `/Users/aji/.local/bin/.ca-release-stage.WRZMNL/ca.recovery-ORC258-20261208T141250Z-c2001080b38bda5734d3cd2185332d5e88b9b1a678a2f52230827a76bac838eb`.

Remaining risks: both flags stay off, so a new process matches the previous prompt and tool path until a user sets one. The first turn can miss a runbook whose disk load has not finished. A missing hook runner, Ask, Deny, or NoMatch wakes the model. The host planner writes the runbook JSON. No live success-rate comparison ran. `./scripts/verify.sh` did not run. The release binary is this working tree, which still contains the uncommitted thin discovery and model meter sources.

Harness updates: `CONTINUITY.md` records the install. LRN-166 stays held.
