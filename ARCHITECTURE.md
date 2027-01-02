# Architecture

Module ownership for the current tree. The previous long map is archived at
[docs/archive/ARCHITECTURE-before-iso337-summary.md](docs/archive/ARCHITECTURE-before-iso337-summary.md).

## Source owners

| Area | Owner |
|---|---|
| CLI and turn loop | `src/main.rs`. `run_tui` owns a `TurnCx` for the stream, tools, approval, and goal task handles. |
| Turn interrupt and tool-batch finish | `src/turn/mod.rs`. `TurnCx` holds the four per-turn `JoinHandle`s. `ApprovalCx` binds the approval queue to `stream_generation` and rejects a late answer. `interrupt_active_turn`, `apply_requested_workflow_pause`, and `finish_tool_batch` live here. `stop_active_turn` and `prepare_interrupt_submission` stay in `src/main.rs`. |
| Cold-start timing | `src/startup_timing.rs`. `ca --doctor --startup` reports config, plugin/MCP discovery, skill/AGENTS.md, memory, workspace, session, and terminal phases. Headless `ping` records the native revision and git baseline as deferred until after the first provider request. |
| Crate-root unit tests | `src/main_tests.rs`. Child module `tests` of the crate root, loaded with `#[path]` so `use super::*` still reaches private `src/main.rs` items. |
| Raw config API-key warning and migration | `src/config.rs` scan/migrate helpers and `src/config_secrets.rs`. `ca --doctor` and a rate-limited startup warning name the provider and config file without printing the key. `ca config migrate-secrets` moves raw keys into the provider secret store. |

| Parallel multi-model drafts | `src/multi_run.rs`. `/multi-run` is opt-in. Human pick applies one isolated worktree into the parent review loop. Candidate rows keep the pre-run estimate and show recorded actual cost; after apply the overlay shows cost per accepted draft. |
| In-flight tool batch | `src/turn_journal.rs` beside the session store. Interrupt, steer, and workflow pause fence late approvals and write a `Cancelled` marker for every unfinished call. A live card is bound to the stream generation. `src/turn_recovery.rs` stays process-local. |
| In-flight tool batch | `src/turn_journal.rs` beside the session store. Interrupt fences late approvals and writes a `Cancelled` marker for every unfinished call. The journal lock is exclusive on every platform; cancel and close persist failures are returned and shown on TUI status and stderr. `src/turn_recovery.rs` stays process-local. |
| Finished-turn receipt | `src/turn_receipt.rs`. Idle host card. Not a session field and not a model message. An unbacked completed-change claim in the final reply adds one advisory note. |
| Test integrity | `src/test_integrity.rs`. Turn-start git baseline plus receipts. Deleted tests, deleted or relaxed assertions, and new skips hold Done with file and line details. |
| Mutation sensitivity | `src/mutation_sensitivity.rs`. When a turn changes both source and tests, an isolated worktree reverts the source and reruns the changed tests. Tests that still pass hold Done. Skips record a reason and are never reported as passed. |
| Conversation and UI state | `src/app.rs`, `src/tui/`. Live history stays on `AppState.messages`. After load, save, or owned reload, `current_session` keeps identity, `storage_binding`, and message-count stubs rather than a second copy of tool output. Snapshots copy messages from `state.messages` before save or branch. |
| TUI job control | `src/tui/event.rs`. Ctrl+Z restores the terminal through the existing lifecycle, raises `SIGTSTP` for the process group on Unix, and re-enters with a full redraw. Windows shows a status hint. Approvals, jobs, and the agent turn stay untouched. |
| Loop-guard shadow log | `src/stuck_shadow.rs`. Append-only digest JSONL under the session state directory. `[agent] stuck_shadow` stays off. The dialog and approvals stay on the existing path. |
| LSP lookup shadow log | `src/lsp_nudge_shadow.rs`. Append-only digest JSONL of repeated symbol lookups while a matching language server is running. `[agent] lsp_nudge_shadow` stays off. Messages, tools, and approvals stay on the existing path. |
| Provider preparation | `src/agent/client.rs`, `src/agent/provider.rs`, `src/request.rs` |
| Anthropic inline MCP tools | `src/anthropic_inline_tools.rs`. On supported Anthropic Messages models, MCP tool activation, schema change, or removal keeps the epoch top-level `tools` list and records a mid-conversation `tool_addition` or `tool_removal`. Dispatch, approvals, and manifest pinning stay on the resolved catalog. |
| OpenAI additional MCP tools | `src/anthropic_inline_tools.rs` and `src/agent/provider.rs`. On GPT-5.4 and later OpenAI Responses models, an MCP tool added mid-conversation keeps the epoch top-level `tools` list and appends an `additional_tools` input item. Removals, baseline schema changes, and unsupported protocols rewrite the full `tools` list. Dispatch, approvals, and manifest pinning stay on the resolved catalog. |
| Request-only tool noise reduction | `src/tool_noise.rs`, called from `src/context_pruning.rs` `project_request`. Canonical history is not edited. |
| Prompt-cache temperature and warm offload cutoff | `src/prompt_cache_warm.rs` prices keep-alives and the rent-or-buy cutoff. `src/context_pruning.rs` offloads stale tool bodies on a cold cache, and on a warm cache only when that cutoff pays. The TUI identity line reads `cache_life` for warm/cold and remaining TTL. |
| Auto-compact countdown | `src/context.rs` `auto_compact_threshold` and `auto_compact_tokens_remaining`. Occupancy publish stores the threshold on `AppState`; the identity line shows tokens remaining. |
| Semantic command-output summaries | `src/command_output.rs`. Presentation only. Default Bounded shortens passing recognized verification summaries when they are shorter than the bounded text. Failures and unrecognized output stay on the bounded text. Short `git status` lines are parsed only when the first two bytes are a character boundary. |
| Untrusted-input parser tests | `src/parser_fuzz_tests.rs`. Deterministic chunk-split, garbage, repair, patch, TOML, and TUI diagnostic/link cases. `CA_PARSER_FUZZ_CASES` raises the counts. |
| Exact native wire provenance | `src/host_instructions.rs`, `src/provider_replay.rs` |
| Task filter policy and local preview | `src/task_filter.rs`, `src/filter_review.rs`, `src/privacy/`, `src/tui/privacy/` |
| Tools | `src/agent/registry.rs`, `src/agent/tools.rs` |
| Diagnostic locations | `src/diagnostic_location.rs`. Transcript `path:line` spans become `/links` targets when the path stays in the workspace. `read_file` `around_line` opens that window. |
| `execute_code` | `src/execute_code.rs`. Compiles one std-only Rust program with a resolved host `rustc`, runs it under the parent sandbox, and serves nested `ca_tool` calls with that same sandbox. Nested network stays off. Compile-time include and env macros are rejected. |
| Tools | `src/agent/registry.rs`, `src/agent/tools.rs`. `search_files` and `glob` keep existing walk limits. A time or size budget returns matches found so far plus a partial trailer, skipped directories, and a path-filter retry hint. |
| Cloud-only placeholders | `src/cloud_files.rs`. `search_files`, `glob`, and `list_dir` skip files whose metadata marks them cloud-only and report the skip count. An explicit `read_file` still reads a named file and notes that it is cloud-only. Linux production returns false without extra I/O. Tests inject the detector. |
| Approval hold order | `src/hold_order.rs` `ordered_holds`. Every front end applies stale-approval fence, MCP manifest drift, outside-workspace write, destructive/unreadable edit, then fetch provenance. Blocking holds fail the call. Prompt holds keep the existing card, headless error, service approval, child parent approval, or `execute_code` approval-required error. |
| `web_fetch` URL provenance | `src/fetch_provenance.rs`. After outside content is read, a URL the user never typed needs a fresh approval even under `/yolo` or an allow rule. Matching uses extracted URL tokens and normalized equality. Child dispatch and `execute_code` stubs apply the same hold. Headless fails the call. Service asks after a generic or network approval. |
| `web_fetch` URL provenance | `src/fetch_provenance.rs`. After outside content is read, a URL the user never typed needs a fresh approval even under `/yolo` or an allow rule. Headless fails the call. |
| Destructive edit approval | `src/precise_edit.rs`. A write or edit that would delete more than the configured share of a non-trivial existing file needs a fresh approval even under `/yolo` or an allow rule. The hold uses the real proposed bytes. Model-supplied `_ca_*` keys are stripped in `src/formatting.rs` before classification. The card names the loss and shows the real diff. Headless fails the call. |
| Destructive edit approval | `src/precise_edit.rs`. A write or edit that would delete more than the configured share of a non-trivial existing file needs a fresh approval even under `/yolo` or an allow rule. The card names the loss. Headless fails the call. An existing file whose current state cannot be read also holds. Service asks again after any generic approval and includes the loss summary plus a bounded preview of the real proposed change. |
| `web_fetch` SSRF | `src/web_fetch.rs`. Production refuses loopback, private, CGNAT, link-local, unspecified, and metadata addresses on every hop. Each hop resolves once, pins the checked addresses, and verifies the connected peer when it is available. |
| Destructive edit approval | `src/precise_edit.rs`. A write or edit that would delete more than the configured share of a non-trivial existing file needs a fresh approval even under `/yolo` or an allow rule. The card names the loss. Headless fails the call. |
| Literal tool-call repair | `src/prose_recovery.rs`, `src/agent/literal_repair.rs`. Conservative schema-checked recovery of a malformed or textual tool frame before the existing anomaly or retry path. Repaired calls keep the normal approval path. |
| Incomplete streamed tool calls | `finalize_streamed_tool_calls` in `src/main.rs` and `AssistantTurnAssembler::finish` in `src/agent/stream.rs`. A missing id, name, or arguments, or a Finish finalize mismatch, ends the turn with `provider sent an incomplete tool call` and runs no tool. |
| Host-mediated HTTP, Git, and SSH | `src/mediated_ops.rs`. `ssh_operation` batches related remote commands and reuses a private ControlMaster connection when available. |
| Child admission | `src/agent/subagent.rs`, `src/execution_grant.rs` |
| Jobs and environment | `src/jobs.rs`. Opt-in `[jobs] timing_history` stores hashed timing-only records for repeated test and build jobs and shows a one-line median comparison when a later run finishes. |
| Jobs and environment | `src/jobs.rs`. Ctrl+B can promote a foreground job. `[agent] steer_running_command` can wait, cancel, or promote a running `run_command` when the user steers. |
| OS sandbox | `src/sandbox.rs`, `crates/ca-automation/src/freebsd_sandbox.rs` |
| Jobs and environment | `src/jobs.rs` |
| OS sandbox | `src/sandbox.rs`, `src/linux_sandbox.rs`, `crates/ca-automation/src/freebsd_sandbox.rs`. Networked jobs may read host VCS credentials. Ordinary commands keep credential writes. MCP defaults those paths to read-only unless user config opts in. |
| Destinations | `src/network_broker.rs` |
| Worker launch | `src/isolated_worker.rs` |
| Skills and learning | `src/skills.rs`, `src/skill_cli.rs`, `src/learning.rs`, `src/learning_journey.rs` |
| Harness audit and lint | `src/security_audit.rs`, `src/harness_lint.rs`. `ca audit` scans harness security surfaces and lints `AGENTS.md` plus skill bundles without executing scripts. |
| Memory recall manifest | `src/memory.rs` `recall_manifest`. `/memory recall [query]` is a read-only pager view of prompt recall inclusion, exclusion reasons, and token estimates. |
| Memory ablation trial | `src/memory_trial.rs`. `ca memory trial <memory-id> --task <fixture>` runs paired with/without trials for one saved record, reuses eval-matrix bootstrap CI and McNemar thresholds, and only recommends. |
| Memory search compare | `src/memory.rs` `compare_memory_search`. `/memory search <query> --compare` and `ca memory search --compare` show BM25, semantic, and hybrid top-k ranks, scores, and drop-off. Read-only. |
| Checkpoints | `src/context.rs`, checkpoint functions in `src/main.rs`. Local continuation fallback `compact_tool_continuation` seeds `parity_backend::local_compaction_summary_with_calls`, which keeps topic lines and a host-recorded dropped-call breadcrumb. |
| Harness evaluation | `crates/ca-automation/src/self_improvement/harness.rs` |
| Failed-session offline replay | `src/eval_matrix.rs`. Capture rebuilds outbound requests from a failed session and replays recorded replies without a live model. |
| Reviewed-session regression fixtures | `src/eval_matrix.rs`. `ca eval-matrix capture --reviewed` writes a redacted fixture and editable expectations from any reviewed session. `replay --mutate` requires tool-call mutants to fail that fixture. |
| Paired eval-matrix comparison | `src/eval_matrix.rs`. `ca eval-matrix compare` samples one shared task set with a fixed seed, stratifies by difficulty, and reports pass rates, paired deltas, and confidence intervals. Measurement only; `evaluate_harness` is unchanged. |
| Confirmation | `src/harness_confirmation.rs` |
| Hint edits | `src/harness_hints.rs` |
| Security records | `src/security_journal.rs` |
| External effects | `crates/ca-automation/src/runtime.rs` (`RunStore`) |
| Local archive sync | `crates/ca-automation/src/local_sync.rs`. Local controller profiles copy without host `rsync`. Remote controllers still use fixed SSH and `rsync`. |

`codex-team` re-exports the evaluator. It does not own a second one.

`ca-hrs-252/` is a side snapshot in this checkout. Do not edit it.

## Where to start in a large file

Function names below were read from this tree. Line numbers drift. Search the name if the line has moved.

| Change | Start here |
|---|---|
| Process entry and CLI parse | `main` (`src/main.rs` line 274), `parse_launch_args` (1488), `parse_cli_args` (1879) |
| TUI session | `run_tui` (`src/main.rs` line 5140). Per-turn handles are `TurnCx` in `src/turn/mod.rs`. |
| One model turn | `forward_turn_attempt` (`src/main.rs` line 35274) |
| Streamed tool finalize | `finalize_streamed_tool_calls` and `StreamMsg::Finish` in `src/main.rs` |
| Filter stop during a turn | `enforce_provider_filter_stop` (`src/main.rs` line 35746) |
| Tool batch and dispatch | `execute_pending_tools_async` (39660), `execute_tool_dispatch` (39917) |
| Approval holds | `ordered_holds` in `src/hold_order.rs`, then TUI `execute_pending_tools_in_privacy_context`, headless `execute_call_with_discovery`, service `execute_service_call`, child dispatch in `src/agent/subagent.rs`, and `execute_code` stubs |
| Untrusted `web_fetch` URL | `fetch_needs_provenance_prompt` in `src/fetch_provenance.rs`, then the interactive tool gate in `execute_pending_tools_in_privacy_context`, child dispatch in `src/agent/subagent.rs`, and `execute_code` stubs |
| Untrusted `web_fetch` URL | `fetch_needs_provenance_prompt` in `src/fetch_provenance.rs`, then the interactive tool gate in `execute_pending_tools_in_privacy_context` |
| `web_fetch` SSRF | `open_checked` and `send_pinned` in `src/web_fetch.rs` |
| Headless entry | `run_headless` (`src/main.rs` line 2906), then `src/headless.rs` |
| Key handling | `handle_event` (`src/tui/input.rs` line 169) |
| Transcript block keys | `handle_scrollback_key`, `fold_transcript_selection`, `open_transcript_selection`, `quote_selection` in `src/tui/input.rs` |
| Drawing | `render` (`src/tui/render.rs` line 578). Filter row: `paint_filter_status` (664) |
| Composer text and cursor | `normalize_boundary`, `previous_grapheme_boundary`, `next_grapheme_boundary` in `src/tui/composer.rs` |
| Pre-send filter review | `hold` and `dispatch` in `src/filter_review.rs` |
| Child tool preparation | `prepare_child_tool` (`src/agent/subagent.rs` line 2301) |
| Child spawn admission | `admit_request` (`src/agent/subagent.rs` line 5019) |
| Load config | `CaConfig::load` (`src/config.rs` line 2174), `ConfigStore::load` (2813) |
| Compile and arm the provider filter | `normalize` (525), `install` (4878), `publish_outbound_body` (5340) in `src/provider_filter.rs` |

Interactive root submissions enter `filter_review` before planning or sending.
The accepted task owns its filter snapshot and durable alias mappings; planner,
workers and tool continuations inherit that snapshot. Send authorization passes
through `WorkState` into the existing transactional graph-start path. Explicit
Plan review and restored paused work retain their existing review requirement.
Graph persistence and privacy receipt publication share the existing context
commit lock on a blocking worker. Changed graph state is durable before its UI
update; the terminal completion message is then appended once.

Filename discovery enumerates the root, then at most 25,000 descendant entries.
Denied descendants and bounded recursion yield process-only coverage notices;
an unreadable root remains an error. A partial census cannot establish bare-name
uniqueness, while exact encountered paths retain executable references and local
restoration. Coverage revisions invalidate previews and stay out of provider input.
The closed native structured-output contract binds the exact host-generated task
map before projecting descriptive strings; caller schemas and report values retain
their normal filtering and preflight checks.

Closed host instructions carry process-only spans through authored content and
adapter lowering. Exact wire receipts protect only those spans; dynamic, imported
and retrieved text remains filtered. The same exact-field mechanism retains
route/policy-matched provider reasoning continuation bytes. It does not make
reasoning executable or exempt visible text/tool arguments, and final restored
bytes still receive explicit stop checks.

Existing home-relative paths bind only when their canonical targets are within
current authorized roots. Local display retains the original spelling; native
execution rechecks the target. Native automatic task maps normalize typed path
fields to workspace-relative locations without rewriting task prose.

Literal issued-reference glob queries resolve only their target under the current
prepared base; wildcard queries retain normal enumeration. Failed listings remain
filtered diagnostics and do not establish listing roots. Duplicate-listing notes
explain target equivalence only when a live observation authenticates the marker
and its retained source result. URL masking preserves only authority spans issued
by that task; surrounding text and final stop checks still apply.

## Grants

`AdmittedExecutionGrant` is host state created at spawn. Model arguments can
narrow tools, paths, commands, and references. They cannot select
`child_execution` or widen authority. `isolation` is workspace placement
(`shared` or `worktree`), not the execution mode.

## Boundaries that stay

The fixed 100,000-token shared worker ceiling and separate planner accounting
stay in place. SessionV4 and Automation V2 stay. New security and confirmation
data is separate from those schemas. Provider authentication stays in the host.

## Known gaps

See [CONTINUITY.md](CONTINUITY.md). macOS absent child execution uses the
Seatbelt worker. Linux and FreeBSD absent settings stay in-process. Explicit
isolated uses Landlock plus a static network block on Linux, and the FreeBSD
jail helper when that helper is present. A proxy port or a path denial under
a broader grant fails closed instead of opening the network or the path. A
restricted read holds the
admission lock until it finishes, so a concurrent unapproved send fails.
`RunStore::perform_once` does not replay an uncertain effect. A policy
generation change closes the live proxy and cancels owned jobs and workers.
