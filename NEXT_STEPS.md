# Next steps

## PRIV-outbound-redaction

Status: Done on `privacy/outbound-redaction`
Priority: High

Opt-in outbound secret redaction and the revived keyword filter are on `privacy/outbound-redaction`. Round 4 scores a frozen held-out set from gitleaks and detect-secrets, records before and after recall separately from the round-3 corpus, and merges `origin/main` at `75137fd`. The held-out and round-3 fixture payloads are stored XOR-then-base64 encoded, and `heldout/FROZEN.sha256` is the SHA-256 of the decoded content. Entropy-off held-out leak rate moved from 0.476 to 0.238. The branch stays unmerged. `cargo test --locked --offline --bin ca` finished 5258 passed, 0 failed, 44 ignored. The plan is [PRIV-outbound-redaction](docs/exec-plans/active/PRIV-outbound-redaction.md). This is not the queue.
## Cold-start latency

Status: Done
TUI first frame no longer waits on identity-inventory warmup or unheld lock sweeps. Headless `ping` sends the first provider request before the native repository revision and git baseline finish, then joins that work before tools. `ca --doctor --startup` prints the phase breakdown. MCP catalogs are still resolved before tools are offered. Approvals, `src/permission.rs`, sandbox, and `evaluate_harness` are unchanged. This is not the queue.

## TUI transcript markdown memo

Status: Done
Unchanged transcript messages reuse cached markdown lines. The cache key includes content, width, theme, `NO_COLOR`, and collapsed state. Streaming replies stay uncached. The plan is [TUI-markdown-memo](docs/exec-plans/active/TUI-markdown-memo.md). This is not the queue.

## Long-session retained memory

Status: Done
Resuming a long saved session keeps conversation payloads on `AppState.messages` and length stubs on `current_session`. Bundle load attaches log records without a JSON round-trip of message bodies. Save metadata serializes session fields without history. Provider request bytes and the pinned TUI screen stayed the same on the 1,100-turn fixture. The plan is [MEM-long-session-rss](docs/exec-plans/completed/MEM-long-session-rss.md). This is not the queue.

## Parser fuzz tests for untrusted input

Status: Done
Deterministic property tests cover provider SSE chunk splits, tool-argument JSON repair, edit/patch round-trips, config TOML, and TUI diagnostic/link parsing. `summarize_git_status` no longer panics on a status line that starts with a multi-byte UTF-8 character. The plan is [TEST-parser-fuzz](docs/exec-plans/completed/TEST-parser-fuzz.md). This is not the queue.

## TUI pinned-prompt frame cost

Status: Done
Warm frames reuse a cached pinned-prompt index instead of rebuilding conversation content on every paint. The plan is [TUI-pinned-prompt-frame-cost](docs/exec-plans/completed/TUI-pinned-prompt-frame-cost.md). This is not the queue.

## Memory ablation trial

Status: Done
`ca memory trial <memory-id> --task <fixture>` reruns one task with and without one saved memory. The with lane injects that record; the without lane does not. The report uses the existing paired bootstrap interval and McNemar check, then classifies the note as helps, no effect, ignored, or hurts. It also reports whether the with-memory replies referenced the record. The command never edits or deletes memories. This is not the queue.


## Memory search rank comparison

Status: Done
`/memory search <query> --compare` and `ca memory search --compare` show BM25, semantic, and hybrid top-k ranks, scores, and drop-off without changing memories or ranking config. Semantic is unavailable when embeddings are not configured. The plan is [MEM-search-compare](docs/exec-plans/completed/MEM-search-compare.md). This is not the queue.


## Raw config API key warning and migration

Status: Done
`ca --doctor` warns when a provider `api_key` is stored as a raw string and names the provider and config file without printing the key. TUI and headless launches print the same warning once to stderr. `ca config migrate-secrets` moves those keys into the provider secret store after `--yes` or an interactive confirm, keeps a `0600` backup, and `--dry-run` changes nothing. The plan is [SEC-raw-api-key-migration](docs/exec-plans/completed/SEC-raw-api-key-migration.md). This is not the queue.


## TUI activity-row cache and off-tick undo I/O

Status: Done
The UI tick collects undo watch paths without stating or reading files. Metadata and changed-file reads run on `spawn_blocking`, and a later tick applies the result. Unchanged transcript activity rows are reused from a cache keyed by the live snapshot `Arc` pointer. The plan is [TUI-activity-undo-tick](docs/exec-plans/completed/TUI-activity-undo-tick.md). This is not the queue.


## Diagnostic location jump

Status: Done
Compiler and linter locations in the transcript (`path:line:col`, rustc `-->`, tsc, Go, ESLint, Python traces) are `/links` targets when the path stays in the workspace. `o` or Enter opens the file in the pager at that line. `read_file` accepts `around_line` with optional `context`. This is not the queue.


## TUI Ctrl+Z job control

Status: Done
Ctrl+Z in the interactive TUI restores the terminal on Unix, raises `SIGTSTP` for the process group, and re-enters with a full redraw after continue. Pending approvals, running jobs, and the agent turn stay untouched. Windows shows a status hint. The plan is [TUI-ctrl-z-job-control](docs/exec-plans/completed/TUI-ctrl-z-job-control.md). This is not the queue.


## Opt-in job timing history

Status: Done
`[jobs] timing_history` defaults off. When on, repeated recognized test and build jobs store timing-only records keyed by a hash of the normalized command and working directory. Finished repeated runs show a one-line median comparison in the job result and TUI. `ca jobs history --clear` deletes the store. Arguments, environment, and output are not stored. This is not the queue.

## Steer a running command into the background

Status: Done
When the user steers during a foreground `run_command`, `[agent] steer_running_command` can wait, cancel, or move that process into a managed job. Default `cancel` keeps the current interrupt. The plan is [STEER-running-command-background](docs/exec-plans/completed/STEER-running-command-background.md). This is not the queue.

## TUI tool-batch loop freeze

Status: Done
The interactive loop no longer joins the tool-batch worker, so ticks, redraws, and Esc stay live while tools run. The batch still uses the 32 MiB `ca-tool-batch` stack and boxed futures. `StreamMsg::ToolBatch` resumes the turn, stale generations after cancel are ignored, and one batch runs at a time. The plan is [TUI-tool-batch-unjoin](docs/exec-plans/completed/TUI-tool-batch-unjoin.md). This is not the queue.

## Auto-review honesty and card yolo confirm

Status: Done
`--auto-review` help, CLI_REFERENCE, USER_GUIDE, GETTING_STARTED, doctor, and TUI labels describe auto-review as auto-running local tools, including file writes and shell commands, inside the sandbox, while named gates still ask. TUI sessions default to auto-review; headless runs default to require-approval unless `--auto-review` or `--yolo` is set. Approval-card `a` asks for a second `a` within 3 seconds before switching the session to yolo. `auto_review_safe_invocation` is unchanged. The plan is [SEC-auto-review-honesty](docs/exec-plans/completed/SEC-auto-review-honesty.md). This is not the queue.

## Incomplete streamed tool-call finalize

Status: Done
Interactive streamed tool finalize fails closed with `provider sent an incomplete tool call` when a call is missing id, name, or arguments, or when Finish sees a finalize mismatch. The plan is [BUG-incomplete-streamed-tool-call](docs/exec-plans/completed/BUG-incomplete-streamed-tool-call.md). This is not the queue.

## Durable turn-journal lock and persist errors

Status: Done
Non-Unix targets take a real exclusive journal lock through `File::try_lock`. Cancel and close return persist errors, and interrupt or turn completion shows the failure on TUI status and stderr. Resume still retries a brief busy lock for 1s. The plan is [SES-turn-journal-durable-lock](docs/exec-plans/completed/SES-turn-journal-durable-lock.md). This is not the queue.

## Session temporary directory cleanup

Status: Done
Session commands still share `$TMPDIR/ca-session-{session_id}`. Closing a TUI, headless, or service session removes that directory after its jobs stop. Startup sweeps stale `ca-session-{uuid}` directories owned by the current user when the session is not live, without following symlinks. This is not the queue.

## Prefix-grant approval fast path

Status: Done
A stored command-prefix grant no longer executes a `run_command` before deny rules and later residual checks. The live card still does not own `A`. The plan is [SEC-prefix-granted-fast-path](docs/exec-plans/completed/SEC-prefix-granted-fast-path.md). This is not the queue.

## Host-key approval-hold bypass

Status: Done
A model cannot hide a destructive write or delete by supplying `_ca_edit_preview`. Host-only `_ca_*` keys are stripped before classification, the hold uses the real proposed bytes, and the approval card shows that diff. The plan is [SEC-host-key-approval-hold](docs/exec-plans/completed/SEC-host-key-approval-hold.md). This is not the queue.

## execute_code nested sandbox and compile-time includes

Status: Done
Nested `execute_code` `ca_tool` calls keep the parent sandbox. Nested network stays off. Compile-time include and env macros are rejected. `rustc` is a resolved absolute compiler, not `RUSTC`. Required-mode compile uses the same sandbox. The plan is [SEC-execute-code-sandbox](docs/exec-plans/completed/SEC-execute-code-sandbox.md). This is not the queue.

## Untrusted `web_fetch` provenance gaps

Status: Done
Child dispatch and `execute_code` stubs now re-check `web_fetch` provenance after outside reads. A typed URL matches only as a whole normalized token. The plan is [SEC-web-fetch-provenance-gaps](docs/exec-plans/completed/SEC-web-fetch-provenance-gaps.md). This is not the queue.

## MCP and formatter host-credential writes

Status: Done
Networked stdio MCP servers read host Git, SSH, and GitHub credential files and cannot write them unless user config sets `host_credentials = "read-write"`. Project `.ca/mcp.toml` still needs the existing trust gate before that write grant applies. The formatter receives no host-credential grant. Ordinary `run_command` credential writes are unchanged. The plan is [SEC-mcp-credential-readonly](docs/exec-plans/completed/SEC-mcp-credential-readonly.md). This is not the queue.

## MCP concurrent start serialization

Status: Done
Concurrent `ensure_started` and tool calls for the same MCP server share one start. A per-server lifecycle lock serializes start, refresh, idle park, close, and reconnect for that server; different servers still start in parallel. If `start_server` finds an existing running entry, it closes and kills the extra child through the discovery-failure path. Trust, network approval, and manifest pinning are unchanged. This is not the queue.

## Isolated worker handshake publication

Status: Done
The isolated worker publishes `ready.json`, `dispatch.json`, and `result.json` by writing a sibling temp file and renaming it into place. Host and worker wait for a complete JSON handshake instead of treating a newly created empty file as ready. `release_worker_runs_one_command_only_after_confinement_and_acceptance` still requires `process-protection` before the command and still refuses a mismatched grant or a missing capability. The plan is [TEST-isolated-worker-handshake-race](docs/exec-plans/completed/TEST-isolated-worker-handshake-race.md). This is not the queue.

## TUI transcript paint cost

Status: Done
Transcript paint no longer walks every conversation cell to apply the theme fallback. Fallback colors are applied when transcript lines, empty-session guidance, and control lines are built, and unused fallback-buffer cells are prefilled with the theme surface. Cursor blink scans only rows painted this frame. Link matching skips an empty link list. Rendered snapshots stay byte-identical. This is not the queue.

## Partial search results on timeout

Status: Done
When `search_files` or `glob` hits its time or size budget, the tool returns the matches found so far plus `partial: searched N of M files; K skipped (timeout)`, the top skipped directories, and a path-filter retry hint. A timeout is not a bare error. Existing query limits stay the same. This is not the queue.

## web_fetch SSRF hardening

Status: Done
Production `web_fetch` refuses loopback on every hop, including the first. Each hop resolves once, checks every address, pins the HTTP client to those checked addresses, and verifies the connected peer when it is available. Mixed public and private answers are refused. CGNAT, IPv4-mapped IPv6, unspecified, and metadata ranges stay blocked. Local fetch tests still reach a temporary loopback server through the `cfg(test)` policy. This is not the queue.

## Formatter stdin close race

Status: Done
`formatting::run` classifies formatter stdout even when the child closes stdin before the parent write. A broken pipe on stdin is ignored, and `tokio::join!` keeps UTF-8 and size-bound errors instead of `formatter stdin failed`. `orc290_formatter_classifies_stdout_after_child_closes_stdin` delays the stdin write so `/usr/bin/printf` exits first. This is not the queue.

## Cold identity inventory delivery flake

Status: Done
A warmed identity scan no longer spends the 25 ms owned-write budget on cache SHA-256 verification or probe-cache lock wait. Recorded automation delivery can finish after preparing a cold inventory that includes a large unrelated legacy history. SHA-256 verification stays on when `max_uncached_bytes > 0`. Budget 0 stays stamp-only. This is not the queue.

## Hermetic ca-automation lib tests

Status: Done
`cargo test --locked --offline -p ca-automation --lib` no longer needs host `rsync` or a networked Cargo registry. Local controller sync copies with `crates/ca-automation/src/local_sync.rs` and keeps archive semantics for permissions, symlinks, delete, keep-both backups, and file lists. Isolated cargo and rustc keep the rustup proxy name. Isolated rustup reads are limited to `settings.toml` and the active toolchain, and isolated Cargo still sees only the sanitized registry. Cross-filesystem private-move fixtures use `/dev/shm` when `/tmp` shares the build device. This is not the queue.

## check-change Clippy without `--no-deps`

Status: Done
`python3 scripts/check-change.py` lints `ca` without `--no-deps`, so pre-existing `crates/ca-automation` Clippy findings failed the lint stage. Those findings are fixed in the crate. `evaluate_harness` is unchanged. This is not the queue.

## TUI transcript multi-click selection

Status: Done
Double-click selects a word and triple-click selects the wrapped transcript line. Multi-click uses a 500 ms interval and a one-cell same-row tolerance. Copying uses the existing clipboard/OSC 52 path. Wide/CJK cells and OSC 8 labels stay intact. This is not the queue.

## Path-lock wait time

Status: Done
When a tool call waits on a workspace path lock, the TUI card shows the elapsed wait and the holder when known. The tool result records the total wait after the call proceeds. Locking order is unchanged. This is not the queue.

## Job output stall reporting

Status: Done
Running shell jobs track time since the last stdout or stderr chunk. After 10 seconds without output, the job card, `/jobs` list, and model-visible `await_job` / `run_command` status show `no output for Ns`. The notice clears when output resumes and can show `resumed after Ns`. The notice never cancels or kills the job. Tests inject a clock and do not sleep for the threshold. This is not the queue.

## Skip cloud-only files in search and listing

Status: Done
`search_files`, `glob`, and `list_dir` skip cloud-only placeholder files and report `skipped N cloud-only files`. An explicit `read_file` of a named path still reads the file and notes that it is cloud-only. Detection uses macOS `SF_DATALESS` and Windows recall/offline attributes behind `src/cloud_files.rs`; tests inject the detector. Linux production finds nothing to skip. This is not the queue.

## Plugin capability preview before enable

Status: Done
Before enable, plugin show/enable lists declared programs, write paths, network access, and hooks. A manifest with no `[capabilities]` table says `declares nothing; treat as full access`. Plugins stay off by default and enable still needs exact confirmation after the preview. A catalog update that changes declarations shows the diff and requires re-confirmation. The plan is [PLG-capability-preview](docs/exec-plans/completed/PLG-capability-preview.md). This is not the queue.

## Destructive edit approval

Status: Done
An edit or write that would delete more than half of a non-trivial existing file asks again even under `/yolo`, auto-review, or an allow rule. The card names the loss. Headless yolo fails the call. The plan is [SEC-destructive-edit-approval](docs/exec-plans/completed/SEC-destructive-edit-approval.md). This is not the queue.

## Destructive edit hold gaps

Status: Done
A generic service approval no longer satisfies the destructive-edit hold. The dedicated service approval event includes the loss summary and a bounded preview of the real proposed change. An existing file that cannot be measured also requires approval. The plan is [SEC-destructive-edit-hold-gaps](docs/exec-plans/completed/SEC-destructive-edit-hold-gaps.md). This is not the queue.

## Linux confinement helper for `--bin ca` tests

Status: Done
`cargo test --bin ca` now builds `target/debug/ca` once before the Linux confinement and isolated-worker unit tests that spawn it. The four tests that failed because the wrapper was missing can run under a plain `--bin ca` invocation. This is not the queue.

## Parallel `ca` binary test flakes

Status: Done
Default-thread `cargo test --bin ca` no longer fails the jobs, recovery, sidecar, skill-directory reminder, identity-probe mtime, background-job reminder, turn-journal resume, or fake-tmux tests that passed in isolation. The plan is [TEST-parallel-bin-ca-flakes](docs/exec-plans/completed/TEST-parallel-bin-ca-flakes.md). This is not the queue.

## HTTP fallback 429 classification test isolation

Status: Done
`tests::http_fallback_allows_429_but_not_auth_route_or_protocol_failures` uses unique provider and model names per case so a process-global 429 cooldown cannot follow an ephemeral loopback port onto a later 401, 403, 404, or protocol-failure case. `http_fallback_401_ignores_a_foreign_429_cooldown_on_a_reused_loopback_port` covers that reuse. This is not the queue.

## Hermetic TUI color tests

Status: Done
Palette, theme, and inline agent activity tests keep color when the host sets `NO_COLOR`. Tests inject a thread-local color mode. Production still forces mono when `NO_COLOR` is present. This is not the queue.

## Host-dependent ca binary tests

Status: Done
Permission, ChatGPT plan-store, schema-count, local-turn, and skill CLI tests no longer depend on `/exec-daemon/rg`, unset `XDG_CONFIG_HOME`, a missing Tokio runtime, or the `command` shell builtin. The eager Bare schema count is 64 plus privilege capability. This is not the queue.

## Linux TUI newline-hint snapshots

Status: Done
Snapshot renders pin the Shift+Enter newline-hint capability so the seven Linux `tui::render` failures (`multiline_overflow`, `prompt_stash`, `skill_suggestions`, `split_panes`, `unicode_cursor`, `voice_failure`, `voice_ready`) match the existing macOS snapshot text. Live Linux rendering still omits `Shift+Enter`. This is not the queue.

## Transcript keyboard link hints

Status: Done
`/links` labels visible safe transcript links so a keyboard user can copy a destination or open an `http`/`https` URL. The plan is [TUI-transcript-link-hints](docs/exec-plans/completed/TUI-transcript-link-hints.md). This is not the queue.

## Compacted-turn subagent results

Status: Done
Finished subagent results from compacted turns stay visible in the transcript under `Subagent results from compacted turns`. Uncompacted turns and `/model` keep the previous groups. Display only. This is not the queue.

## TUI auto-compact countdown and prompt-cache expiry

Status: Done
The identity status line shows tokens remaining until automatic compaction, using `auto_compact_threshold`, and `cache warm, expires in N min` or `cache cold` from `src/prompt_cache_warm.rs`. Unknown windows, unknown TTLs, and narrow terminals omit the extra signals. This is not the queue.

## Multi-run actual cost per accepted draft

Status: Done
`/multi-run` records each candidate's provider usage, prices it from the route card, and shows actual cost beside the pre-run estimate. After every candidate is terminal the overlay reports spend on those candidates, and after a human-picked draft is applied it reports cost per accepted draft. Missing usage or pricing stays unknown. Judge and fusion spend stay on the shared ledger and are labeled candidates-only. This is not the queue.

## MCP idle stdio timeout

Status: Done
Idle stdio MCP servers stop after a configurable timeout and keep their last advertised tools in the prompt catalog. Default `mcp.idle_timeout_secs` stays `0`. Restart uses the same trust, network, and manifest-pin checks. The plan is [MCP-idle-stdio-timeout](docs/exec-plans/completed/MCP-idle-stdio-timeout.md). This is not the queue.

## Anthropic inline MCP tools

Status: Done
Supported Anthropic Messages models keep the cached top-level `tools` list when MCP tools are activated, changed, or removed. The change is a mid-conversation `role: "system"` `tool_addition` or `tool_removal`. The plan is [MCP-anthropic-inline-tools](docs/exec-plans/active/MCP-anthropic-inline-tools.md). This is not the queue.

## OpenAI additional MCP tools

Status: Done
GPT-5.4 and later on OpenAI Responses keep the cached top-level `tools` list when an MCP tool is added mid-conversation. The change is an `additional_tools` input item. Removals, baseline schema changes, and other protocols keep the previous full `tools` rewrite. The plan is [MCP-openai-additional-tools](docs/exec-plans/active/MCP-openai-additional-tools.md). This is not the queue.

## Inline `/diff` review comments

Status: Done
`/diff` inspect mode can select a line range, queue comments, list or discard pending comments, and send them as one user message. `i` opens the pending list, `x` removes the selected comment, and `D` discards the queue. Commit review keys stay the same. This is not the queue.

## Per-hunk `/diff` review marks

Status: Done
`/diff` inspect mode can mark the hunk under the cursor reviewed with `R`. `m` still marks the file, and that mark now covers every hunk; unmarking the file clears those hunk marks. The file list shows `[ ]`, `[~]`, or `[x]` from the hunk marks. Marks survive redraws and drop when that hunk's content changes. Commit review keys stay the same. This is not the queue.

## Untrusted `web_fetch` URL approval

Status: Done
After a session has read outside content, `web_fetch` of a URL the user never typed asks again even under `/yolo` or an allow rule. Headless fails the call. The plan is [SEC-web-fetch-provenance-approval](docs/exec-plans/completed/SEC-web-fetch-provenance-approval.md). This is not the queue.

## Local compaction tool-call breadcrumb

Status: Done
When local continuation compaction drops old steps, the fallback summary keeps a host-recorded breadcrumb of changed paths, read paths, and commands from assistant `tool_calls`. Empty assistant content no longer loses those hints. This is not the queue.

## Paired eval-matrix comparison

Status: Done
`ca eval-matrix compare --input <path>` compares harness variants on one shared sampled task set. The seed is fixed, every variant runs the identical task IDs, and the report is stratified by difficulty from task metadata or historical pass-rate buckets. Each stratum shows pass rates, paired deltas, a paired-bootstrap confidence interval, and a McNemar check. The output says when the difference is not significant. This is measurement only and does not change `evaluate_harness`. This is not the queue.

## Reviewed-session regression fixtures

Status: Done
`ca eval-matrix capture --session <id> --reviewed` writes a redacted regression fixture from any reviewed session, plus an editable expectations file for the tool sequence, forbidden tools, tool results, and final-file assertions. `ca eval-matrix replay --fixture <path> --mutate` requires drop, reorder, alter-args, and swap-results mutants to fail that fixture and reports a surviving mutant as weak. Failed-session export without `--reviewed` is unchanged. The plan is [EVAL-reviewed-session-regression](docs/exec-plans/completed/EVAL-reviewed-session-regression.md). This is not the queue.

## Failed-session offline regression replay

Status: Done
`ca eval-matrix export --session-file <path> --out <path>` writes a `ca.failed-session-regression.v1` fixture from a failed session. Capture rebuilds each outbound request from the conversation prefix and records the model reply. `ca eval-matrix replay --fixture <path>` feeds those replies back offline, compares each rebuilt request, and fails on the first diverged field with turn and step. Volatile keys are ignored and secrets are redacted. This is not the queue.

## Reversible omission of one tool result from future requests

Status: Done
`/context omit <tool-call-id>` drops one completed older tool result from future request copies without editing session history. `/context restore` reverses it. The omission set is in-memory, bounded, and cleared on `/new` and session switch. This is not the queue.

## Memory recall manifest

Status: Done
`/memory recall [query]` shows which scoped records prompt recall includes or leaves out, why, and their estimated token cost. The command is read-only and does not change prompt text. The plan is [MEM-recall-manifest](docs/exec-plans/completed/MEM-recall-manifest.md). This is not the queue.

## Unbacked change-claim receipt note

Status: Done
The idle turn receipt adds `Note: reply says a change was made, but no file edit or command completed in this turn.` when the final reply claims a completed change and no file tool, command, or other mutating tool completed after the turn anchor. The check is display-only. This is not the queue.

## Code-mode subagents

Status: Done
Default thin and lazy Main prompts omit `spawn_agent` and `spawn_agent_batch`. Helpers start through `execute_code`. The plan is [CODE-MODE-subagents](docs/exec-plans/completed/CODE-MODE-subagents.md). This is not the queue.

## Warm-cache rent-or-buy tool-body offload

Status: Done
A warm prompt cache offloads stale tool bodies only when eight future cached reads of the saved tokens cost more than rewriting the request suffix. Cold caches keep the previous offload. The plan is [CTX-rent-or-buy-cache-offload](docs/exec-plans/active/CTX-rent-or-buy-cache-offload.md). This is not the queue.

## MCP doctor schema cost and secret audit

Status: Done
`/mcp` reports per-server schema tokens, totals, deferred versus active tokens, and heavy servers. `ca --doctor` and `/doctor` add the same offline MCP inventory plus a redacted secret audit of profile and project MCP config. The plan is [MCP-doctor-schema-cost-audit](docs/exec-plans/active/MCP-doctor-schema-cost-audit.md). This is not the queue.

## Parallel multi-model drafting with human selection

Status: Done
`/multi-run` drafts one request with several configured models in isolated worktrees. The user picks one completed candidate; only that draft is applied into the current workspace and opened in `/diff`. Unpicked candidate worktrees are discarded after confirmation. The plan is [RUN-multi-model-human-draft-selection](docs/exec-plans/completed/RUN-multi-model-human-draft-selection.md). This is not the queue.

## Literal tool-call repair

Status: Done
When the model writes a tool call as text or a malformed frame, `ca` first tries a conservative repair. A call is accepted only when it matches one advertised tool and its arguments validate. Otherwise the existing fail-closed or retry path stays. Repaired calls still use the normal approval path. The plan is [LIT-340](docs/exec-plans/completed/LIT-340-literal-tool-call-repair.md). This is not the queue.

## Composer image preview

Status: Done
An unsent image chip draws one framed preview above the transcript: caption, picture, and path. A pane shorter than 24 rows keeps the one-line hint. Installed from check-change receipt `20261223T013655Z-71250`. The plan is [TUI-composer-image-preview](docs/exec-plans/completed/TUI-composer-image-preview.md). This is not the queue.

## Headless `--no-session` startup skips

Status: Done
Headless `-p --no-session` skips unused runtime-log and learning-ledger writes and defers the skill catalog scan until a skill is invoked. Sessionful headless and interactive launches keep the previous startup path. The plan is [HEADLESS-no-session-startup](docs/exec-plans/completed/HEADLESS-no-session-startup.md). This is not the queue.

## Headless minimal-repo verification

Status: Done
Headless `ca -p` skips automatic verification when no recognized project verifier exists, and starts independent review only with `--check` or `--check-converge`. The plan is [HEADLESS-minimal-repo-verification](docs/exec-plans/active/HEADLESS-minimal-repo-verification.md). This is not the queue.

## SSH command batching and connection reuse

Status: Done
`ssh_operation` accepts optional `commands` and runs related remote steps in one SSH invocation. Every command is permission-checked. ControlMaster reuse falls back when the private control directory is unavailable. The plan is [SSH-batch-controlmaster](docs/exec-plans/completed/SSH-batch-controlmaster.md). This is not the queue.

## xAI OAuth invalid provider stream

Status: Done
`xai-oauth` turns keep going when the Responses stream matches the documented xAI completed shape, keepalive frames, `[DONE]`, or unknown advisory events. Non-SSE success bodies and HTTP 401 refresh are classified without leaking tokens. The plan is [XAI-oauth-invalid-provider-stream](docs/exec-plans/active/XAI-oauth-invalid-provider-stream.md). This is not the queue.

## Mutation-sensitivity check

Status: Active
Before a turn completes, if both source and tests changed, the host reverts the source in an isolated worktree and reruns the changed tests. Tests that still pass flag the claim as unproven and hold Done. The plan is [TEST-mutation-sensitivity](docs/exec-plans/active/TEST-mutation-sensitivity.md).

## Git-diff test-weakening check

Status: Active
Before a turn completes, the host inspects uncommitted diffs and commits made during the turn, flags deleted tests, deleted or relaxed assertions, and newly added skips with file and line details, and holds Done. The plan is [TEST-git-diff-weakening](docs/exec-plans/active/TEST-git-diff-weakening.md).

## Advisory test-integrity check

Status: Done
Before a turn completes, the host compares turn-owned receipts and shows `Test integrity: N findings` when test assertions were deleted or loosened, skips were added, or tests were deleted. The later git-diff check holds completion. The plan is [TEST-integrity-advisory](docs/exec-plans/active/TEST-integrity-advisory.md). This is not the queue.

## Request-only tool noise reduction

Status: Done
Older successful tool and MCP results drop generated-path runs, lockfile bodies, minified lines, and long base64 blobs from the request copy only. Canonical history, Ctrl+O expansion, errors, skills, withheld results, and the newest tool batch stay exact. `[context] tool_noise_reduction` defaults on. This is not the queue.

## Shell command undo

Status: Done
`/undo` and `/redo` reverse captured `run_command` file edits, creates, and deletes. Fingerprinted and oversize files stay put and are reported `not undoable`. This is not the queue.

## User-armed checkpoints

Status: Done
`/checkpoint [proceed|ship|off]` arms a stop in `src/checkpoint.rs`. The next mutating tool or turn completion uses the existing approval card. Only that card's keypress accepts or denies it. AutoReview and RunEverything cannot clear it. The decision is checkpoint metadata on the in-flight turn journal. This does not change permission outcomes when no checkpoint is armed.

## Spawn write lanes

Status: Done
`spawn_agent` accepts optional `write_lane` paths. The admitted write scope is the intersection of that lane, `assigned_files`, and the parent grant. Reads stay on the assigned scope. Overlapping named lanes of live siblings are rejected unless `allow_lane_overlap` is set. The flag does not add paths or skip approval. This is not the queue.

## Stuck-shadow labels

Status: Done
`[agent] stuck_shadow` stays off. When it is on, loop-guard detections and the later outcome are appended as digest JSONL under the session state directory. The Replan, Continue, and Cancel dialog and the approval checks stay on the existing path.

## LSP nudge shadow log

Status: Done
`[agent] lsp_nudge_shadow` stays off. When it is on, three symbol-like lookups of the same identifier in one user turn append one digest JSONL record if a language server for that language is running. No reminder is shown. The plan is [LSP-nudge-shadow](docs/exec-plans/completed/LSP-nudge-shadow.md). This is not the queue.

## verify-ca skill and frozen reasoning manifest

Status: Done
`.ca/skills/verify-ca/` is tracked again. The gitignore exception is only that skill. `tests/benchmarks/frozen_suite.v1.json` pins the six reasoning-pilot fixture digests and the target plus two held-out slots. The offline eval-matrix adapter loads that suite, checks the fixture digests, and keeps `ca.benchmark-manifest.v1` plus the default catalog. This is not the queue.

## Dashboard attention detail

Status: Done
The agent dashboard shows what each attention row is waiting for and what each answer does. The plan is [DASH-attention-detail](docs/exec-plans/active/DASH-attention-detail.md). Opening the row still goes to the normal card. This is not the queue.

## Dashboard attention sorting

Status: Done
The agent dashboard puts approvals, then questions, then failed runs first. `Ctrl+N` cycles that selection and does not approve anything. Saved sessions stay in their previous order because they do not store a last-run outcome. This is not the queue.

## OBS-339: Finished-turn receipt

Status: Done
The plan is [OBS-339-finished-turn-receipt.md](docs/exec-plans/completed/OBS-339-finished-turn-receipt.md). An idle turn shows a host-only card. It does not replace SES-292. Still open from the Dec 11 review: a live thin-context comparison and a new one-command worktree implementer/reviewer. `ca audit` lint for AGENTS.md and skill bundles is [OBS-339-audit-agents-skills-lint](docs/exec-plans/completed/OBS-339-audit-agents-skills-lint.md). The harness-config eval matrix is the offline `eval-matrix` proposal on the ca-automation CLI. It does not promote, activate, or write config.

## TUI-AX8: Screen-reader mode

Status: Done
The plan is [TUI-AX8-screen-reader-mode.md](docs/exec-plans/completed/TUI-AX8-screen-reader-mode.md). Focused `screen_reader` tests passed (5).

## TUI-AX8: Leave the alternate screen

Status: Done
When screen-reader mode is on, the TUI stays on the terminal's main screen. Enter, exit, resize, suspend/resume, panic restore, and external editor handoff skip `EnterAlternateScreen` and `LeaveAlternateScreen`. Default mode still uses the alternate screen. The plan is [TUI-AX8-leave-alternate-screen.md](docs/exec-plans/completed/TUI-AX8-leave-alternate-screen.md).

## TUI-14: Reduced motion

Status: Done

`[ui.animation] reduced_motion = true` and `fps = 0` freeze working marks and skip animation-frame redraws. The plan is [tui-14-reduced-motion](docs/exec-plans/completed/tui-14-reduced-motion.md). This is not the queue.

## /diff review overlay

Status: Done
`[ui] diff_view` is `auto`, `split`, or `unified`. The plan is [tui-diff-review-overlay](docs/exec-plans/completed/tui-diff-review-overlay.md).

`l`, `t`, `f`, and `h` hide lockfiles, tests, whitespace-only diffs, and comment-only diffs in that overlay. The footer shows `hidden: N`. The filters do not change staging, line counts, or commit. The plan is [tui-diff-review-hide-filters](docs/exec-plans/completed/tui-diff-review-hide-filters.md).

`R` toggles a reviewed mark on the current hunk. `m` marks every hunk in the file, and the file list shows none/some/all from those hunk marks.

## Syntax theme follows the palette

Status: Done

Fenced code and diff fences use a syntect theme mapped from the active palette. The light auto palette uses `InspiredGitHub`. `[ui] code_theme` overrides that map for a bundled syntect theme name and falls back to the map when the name is unknown or blank. Mono and `NO_COLOR` draw the fence in the text color. Focused tests passed. The full `./scripts/verify.sh` gate was not run. Linux strict Clippy still fails in untouched files.

## SES-292: In-flight turn journal

Status: ACTIVE
The plan is [SES-292-inflight-turn-journal.md](docs/exec-plans/active/SES-292-inflight-turn-journal.md). It is the named task for an fsynced interactive tool-batch journal and crash resume. It does not replace the held queue.

## Stale approval rejection after interrupt

Status: ACTIVE
The plan is [SES-stale-approval-cancellation.md](docs/exec-plans/active/SES-stale-approval-cancellation.md). Interrupt, steer, and workflow pause reject a late approval from the cancelled batch and pair unfinished tool calls with cancellation markers in the journal and conversation. A live card is bound to the current stream generation. Focused tests passed. Remaining: PR review.

Linux and FreeBSD confinement is [ISO-338](docs/exec-plans/completed/ISO-338-linux-freebsd-confinement.md). Absent `child_execution` stays in-process. The full `./scripts/verify.sh` gate was not run for that change.

## Mid-turn auto-compaction

Status: Active
The plan is [BUG-mid-turn-auto-compaction](docs/exec-plans/active/BUG-mid-turn-auto-compaction.md). Focused compaction, checkpoint, context, and token-format tests passed. Remaining: PR review. Live 710K `grok-4.7` replay was not run.

## MCP advertised tool-manifest pinning

Status: Done
Trusted MCP servers pin a canonical SHA-256 of advertised tool names, descriptions, and input schemas. A later drift, including after restart or `tools/list_changed`, hides those tools and refuses tool and resource calls until `/mcp trust-manifest <server> <sha256>`. `/mcp trust-manifest <server>` without the hash reprints the live drift and leaves the pin unchanged. Headless runs stay fail-closed. The plan is [MCP-manifest-pinning](docs/exec-plans/completed/MCP-manifest-pinning.md). This is not the queue.

## Hold allow while a command preview is hidden

Status: Done
A `run_command` card holds allow keys while the preview truncates or top-trim drops command rows. Deny, expand, and edit stay available. The plan is [TUI-hold-hidden-command-approval](docs/exec-plans/completed/TUI-hold-hidden-command-approval.md). This is not the queue.

## Queue rules

Local Chrome attach, the screenshot card, and `/browser take|release` are in [brw-local-chrome-attach](docs/exec-plans/active/brw-local-chrome-attach.md).

Small local work uses the task template in this file. Risky, multi-file, protocol, event-loop, approval, or session-format work gets an ExecPlan under `docs/exec-plans/active/` that follows `.agent/PLANS.md`. Link the plan here. The plan holds the steps.

Install receipts that used to fill this file are in [docs/archive/NEXT_STEPS-install-notes-2026-11-13.md](docs/archive/NEXT_STEPS-install-notes-2026-11-13.md).

## Incomplete plan inventory (2026-09-03 audit)

- The host command step is in ca 0.1.223. [verify-drive](docs/exec-plans/completed/verify-drive.md) is complete at M3. No edit gate and no visible stop were added. The recommendation in [docs/ca-next-recommendations.md](docs/ca-next-recommendations.md), recorded against ca 0.1.225 on 2026-12-05, is performance and security: share unchanged activity rows, read changed undo files off the UI tick, then send the host envelope for a narrow-worker await. It is not the queue. Receipt `scratch/verify/20261205T025109Z-12077/report.json` still lists the earlier 11 names; focused runs leave three, and only the narrow-worker wire is in this recommendation.
- [AGT-272](docs/exec-plans/completed/AGT-272-agent-groups-shared-log.md) is complete. M1 through M8 are installed.
- Validation-gated holds (implementation complete, only duration/model/install gates open): BUG-257, ORC-258 (×3), ORC-291.
- HELD backlog and why each is not the continuation: [docs/exec-plans/README.md](docs/exec-plans/README.md) — AGT-269, AUT-231, INT-151, LRN-150, REL-156, SEC-158, install-binary-tool, BUG-provider-timeout-recovery (status banner added 2026-09-03).
- Explicitly deferred: LRN-166 (user manual-learning decision), MAIN-SPLIT (below), LoopForge slice 2 ([docs/loopforge-ca-recommendations.md](docs/loopforge-ca-recommendations.md)), AGT-271 live cheaper-quality claim (below).
- [grok-align-four-subsystems](docs/exec-plans/completed/grok-align-four-subsystems.md) is COMPLETE and filed under `completed/` as of 2026-09-03.
- `active/` clutter noted in [docs/exec-plans/README.md](docs/exec-plans/README.md): `AUT-231-resume/`, two `.status.gz.b64` files. Not plans.
- Red baseline tax: receipt `scratch/verify/20261205T025109Z-12077/report.json` failed `test-default` and `test-all-features` on 11 `ca` binary names. Focused runs after it leave three. [docs/ca-next-recommendations.md](docs/ca-next-recommendations.md) takes the narrow-worker wire as the security step and leaves the mode-cycle fixture and the workflow-tree digest. Steer snapshots are already signed off.

`[agent] tool_discovery` defaults to `"thin"`. Explicit `"eager"` still sends the full eligible catalog. `agent.model_meter` stays off by default. A frontier-versus-local comparison of those arms is not started.

`python3 scripts/check-pyramid.py` is the comment ceiling, the `src/tui/` blocking-call ban, and the oracle include ban. It is not a new ExecPlan. Do not start another file in `docs/exec-plans/active/` unless the task names it. [verify-drive](docs/exec-plans/completed/verify-drive.md) is complete at M3. M1 through M3 are in ca 0.1.187. No edit gate and no visible stop were added.

The host command step is in ca 0.1.223. The recommendation, recorded against ca 0.1.225 on 2026-12-05, is [docs/ca-next-recommendations.md](docs/ca-next-recommendations.md). It is performance and security. It is not the queue.

ca 0.1.222 is installed at `/Users/aji/.local/bin/ca` (SHA-256 `a5bc559ed03638c67709beea6621599b8403f30d36ae8ae401b1f9bf455f1163`). Activity publish reuses an unchanged row from the last watch-channel list. Focused check `scratch/check-change/runs/20261203T091913Z-97758/report.json` passed. It is not a full gate. A new process is required. The FreeBSD binary remains 0.1.221.

ca 0.1.221 is installed on FreeBSD at `/home/aji/bin/ca` (SHA-256 `8edeb423ab29e72a0430de5e28eb162fb9213e30b1b29ac81bd05821ec408731`) and on macOS at `/Users/aji/.local/bin/ca` (SHA-256 `8749aba55f1903a4b7a64123493faa0d77a420dcc877aecd1b8226dde9827f81`). Focused check `scratch/check-change/runs/20261203T080957Z-75721/report.json` passed. It is not a full gate. The FreeBSD account has no `ca` provider config yet. The jail sandbox service was not installed.

ca 0.1.220 shows the MiMo usage panel as a plan ratio. The annual Pro pool is `456 billion credits · USD 528`. A missing observation keeps the title and `Live quota unavailable` and draws no bar. A real ratio uses the row width, and a context percent above 100 stays that number while the bar caps at full. Details follow the active provider. v2.6 and ultraspeed rates are published only when the catalog has no card and billing is a token plan. Focused check `scratch/check-change/runs/20261130T150722Z-32208/report.json` passed (it is not a full gate). A new process is required.

ca 0.1.219 makes `publish_activity` skip `send_replace` when the rebuilt snapshot list is unchanged, so a repeat publish cannot wake the watch channel, clone the snapshot Vec in the poll, or reach `apply_agent_activity_snapshot`. Focused check `scratch/check-change/runs/20261128T024545Z-94048/report.json` passed (it is not a full gate). The rebuild of every snapshot row per event remains the one queued hot-path item (needs a per-record dirty signal); red-baseline triage still needs explicit sign-off for the snapshot edits.

ca 0.1.218 stops unchanged agent-activity publishes from forcing transcript rebuilds and removes the O(n) event-ring eviction. `apply_agent_activity_snapshot` invalidates `transcript_cache` only when a summary or the live activity list actually changed (`src/main.rs`); behavioral test `agent_activity_publish_invalidates_the_transcript_only_on_change`. `AgentSnapshot.events` is a `VecDeque` with `pop_front` past 128 (`src/agent/subagent.rs`). Focused check `scratch/check-change/runs/20261128T023616Z-93340/report.json` passed (it is not a full gate). Still queued on the audit hot path: `publish_activity` rebuilds every snapshot row per event (11 call sites) before `send_replace` — skipping unchanged rows needs a per-record dirty signal. Red-baseline triage still needs explicit sign-off for the snapshot edits.

ca 0.1.217 fixes the two provider-stream interruptions and the transcript scroll-up bug, and ships the unfinished `verification_ran` cross-check work. Long thinking turns no longer die with `mimo · invalid provider stream`: the `reasoning_content` replay buffer truncates at 256 KiB instead of failing the turn (`src/agent/provider.rs`). Long sessions no longer die with `mimo · incomplete provider response`: the same replay is now budgeted to 256 KiB **in aggregate** per request, newest messages first, so 102 accumulated `ChatReasoning` items (3.4 MB ≈ 864k tokens in session `01c8da4a`) can no longer push the request past the Mimo 1,048,576-token window. PageUp now moves exactly one page: message-window expansion no longer inflates the bottom offset and a pending layout rebuild no longer resets it (`src/tui/transcript.rs`, `src/tui/transcript_cache.rs`). Regression tests `transcript_page_up_moves_exactly_one_page`, `pending_layout_rebuild_preserves_scroll_offset`, `replayable_chat_reasoning_is_aggregate_byte_bounded`, `replayable_chat_reasoning_keeps_streaming_past_the_replay_cap`, `chat_reasoning_replay_is_aggregate_budgeted_newest_first`. Focused check `scratch/check-change/runs/20261128T020519Z-88456/report.json` passed (it is not a full gate). Queued next: the audit's activity-publish hot path (`publish_activity` rebuilds every row per event; `apply_agent_activity_snapshot` always invalidates the transcript cache even when nothing changed) and the red-baseline triage, which still needs explicit sign-off for the snapshot edits.

ca 0.1.216 makes `mimo-v2.6-pro-ultraspeed` a first-party Mimo contract model so it shows in the picker: a `FirstPartyModel::Mimo26ProUltraspeed` variant and resolve arm, plus the id in the documented Mimo list. The closed first-party route filter drops any id `provider_contract::resolve` does not accept, which is why a model the live `/models` catalog returns stayed invisible. `mimo-v2.6-flash` and the tts/asr ids still have no contract and stay hidden. Focused check `scratch/check-change/runs/20261127T205825Z-56784/report.json` passed (54 tests; it is not a full gate). ca 0.1.215 raises the Grok-style approval card for a subagent parked on `Waiting for approval`, so a reviewer waiting on `run_command` is resolved by a single keypress instead of sitting behind a passive dock line and the Ctrl+X J → y gesture. Rows are `run once [y]` / `deny [n]` with `Enter` confirming the cursor row, `1`/`2` quick-pick, `↑`/`↓` movement, and `Esc` deny while the composer is idle; a one-letter draft names its action on `Enter`. The permission gate is untouched — Ask-classified and unmatched invocations still ask — the main approval queue keeps priority, and answers go through the existing `approve <id>` / `deny <id>` path. The completed plan is [AGT-273-subagent-approval-card.md](docs/exec-plans/completed/AGT-273-subagent-approval-card.md). Focused check `scratch/check-change/runs/20261127T201017Z-54309/report.json` passed (25 tests; it is not a full gate). Manual smoke against a live session is blocked and not run. ca 0.1.214 rebuilds the approval card on the Grok/Hermes/MiMoCode model and makes run-everything mean run-everything. The answers are numbered selectable rows; `Enter` confirms the highlighted row (it was a silent no-op before, so the card could not be answered at all), `1`-`n` quick-pick, `↑`/`↓` move the cursor, and `v` expands a bounded command preview that no longer floods the card. A one-letter composer draft names its own action on `Enter`, the reason line no longer advertises a swallowed shortcut, and the status bar names `Enter confirm … · ↑↓ select · Esc deny`. Run-everything now runs interpreter code, network use, and ordinary commands unprompted; `sudo`/`doas`, `dd`/`mkfs`, `rm` outside the workspace, git history rewrites, `find` mutating actions, and shell-injection env assignments still prompt, and that bypass applies only to run-everything. Focused check `scratch/check-change/runs/20261125T030118Z-22879/report.json` passed. It is not a full gate. ca 0.1.213 aligns four broken subsystems with grok-build behavior and removes no feature. Compaction never fails on length: structural validation with one repair, then `truncate_checkpoint_to_limits`, and a provider output-limit retry falls back to the previous summary or a skeleton. The independent reviewer runs `run_command`/`execute_code` under a `"*"` scope and reports `verification_ran`, while Ask-classified destructive commands stay refused. `explore` and `plan` can run commands and cannot edit files. `AgentSpawnRequest.max_turns` gives the reviewer 256 turns; a turn-exhausted reviewer is respawned once and then held with an actionable message. Finished jobs drop their capture handles and the job registry evicts retired records past 64, so open descriptors return to baseline. The plan is [docs/exec-plans/completed/grok-align-four-subsystems.md](docs/exec-plans/completed/grok-align-four-subsystems.md). Focused check `scratch/check-change/runs/20261124T234238Z-77994/report.json` passed. It is not a full gate. The full `./scripts/verify.sh` gate was started at `scratch/verify/20261124T234910Z-78484` and is not green on pre-existing findings; `CONTINUITY.md` names them. ca 0.1.212 unlatches a local wrap-up so the next no-progress batch can stop tools, baselines in-turn writes when the turn completes, and labels a GGUF with the 4096-token serve context. Focused check `scratch/check-change/runs/20261123T210623Z-10781/report.json` passed. It is not a full gate. ca 0.1.211 runs the optional local check after the file write and returns its tail on that tool result. Focused check `scratch/check-change/runs/20261123T203601Z-9060/report.json` passed. It is not a full gate. ca 0.1.210 puts the local snapshot on the user message, keeps one wrap-up or open-todo line on a reused turn, gates every file mutation until `todo_write` when the task names three steps, and shortens every managed-local builtin description. Focused check `scratch/check-change/runs/20261123T202833Z-8497/report.json` passed. It is not a full gate. ca 0.1.209 adds the local finish rule, short schemas on `local-managed-` requests, memory-fit labels, optional KV cache-type flags, worktree links, `CA_PORT`, and merge loose ends. Focused check `scratch/check-change/runs/20261123T200750Z-7318/report.json` passed. It is not a full gate. ca 0.1.208 copies the unchanged edges of a local edit from a full read in the same turn. Focused check `scratch/check-change/runs/20261123T191431Z-5401/report.json` passed. It is not a full gate. ca 0.1.207 keeps an xAI reply that starts reasoning and then runs server-side web or X search. Focused check `scratch/check-change/runs/20261123T185615Z-4903/report.json` passed. It is not a full gate. ca 0.1.206 adds default-off loop refine in `src/loop_refine.rs`. `agent.loop_refine` stays false. The focused check `scratch/check-change/runs/20261123T164831Z-3508/report.json` passed. It is not a full gate. At that install, verify-drive M4 and M5 were still unstarted. ca 0.1.205 writes a high-effort diff concern and one follow-up edit onto the plain message after an earlier edit. An empty answer records `ran: false` on that message and still finishes. A parallel child keeps the user task. `finish` clears that worktree path, and the merge runs only after every part of the job is idle. At that install, LoopForge slice 2 was unstarted and verify-drive was still open. Focused check `scratch/check-change/runs/20261123T045605Z-88452/report.json` passed. It is not a full gate. A new process is required. The 0.1.204 check `scratch/check-change/runs/20261123T043951Z-87241/report.json` passed for the earlier wiring.

The provider filter and project-privacy rewriter are removed in ca 0.1.181. The plan is [docs/exec-plans/completed/remove-filter.md](docs/exec-plans/completed/remove-filter.md). `[provider_filter]` still parses and does nothing. The previous sources are in [docs/archive/filter-removed-2026-11-18/](docs/archive/filter-removed-2026-11-18/). Focused check `scratch/check-change/runs/20261118T122653Z-6694/report.json` passed. It is not a full gate. A new process is required.

The latest local fix is ca 0.1.167. Shift+Tab cycles Normal, Plan, Auto-review, and Always-approve. The installed file matches candidate `41c41bf9d7ec5218887df025b5df548114b26de8c78725f626aabc16408825eb`. Focused check `scratch/check-change/runs/20261117T032757Z-88374/report.json` passed. A batch that completes the goal and then waits for approval keeps that goal completed. Tool dispatch publishes the active `/goal` goal before `update_goal` and copies it back after. `scheduler_create` enables a `ScheduleStoreV2` record that `claim_due` can run and honors `fire_immediately`. The built-in spec count is 126. ca 0.1.162 added `search_replace`, `todo_write`, `update_goal`, `enter_plan_mode`, `exit_plan_mode`, `lsp`, `scheduler_create`, `scheduler_list`, `scheduler_delete`, and `monitor`. ca 0.1.163 added `image_gen`, `image_edit`, `image_to_video`, and `reference_to_video`. Focused check `scratch/check-change/runs/20261117T030121Z-87653/report.json` passed. Those receipts are not a full gate. A new process is required. `workflow` stays unspecified and is not added. verify-drive is the named plan; do not start a different file in `docs/exec-plans/active/`.

## AGT-274: Opt-in cheap or local subtask route

Status: Active
Priority: High

The plan is [AGT-274-cheap-local-subtask-route.md](docs/exec-plans/active/AGT-274-cheap-local-subtask-route.md). Focused selection, activity, and usage tests passed. The full `./scripts/verify.sh` gate is blocked on pre-existing Linux Clippy failures outside this diff. AGT-271 stays closed. This does not add a second executor and does not claim live cheaper-model quality.

## AGT-271: Task-first economic delegation

Status: Done
Priority: High

Closed record. M0 through M5 are finished. A live cheaper-quality claim stays separately authorized and is not started. verify-drive is complete at M3. The host command step is in ca 0.1.223. See [docs/ca-next-recommendations.md](docs/ca-next-recommendations.md). Do not start another file in `docs/exec-plans/active/` unless the task names it. The hold list is in [docs/exec-plans/README.md](docs/exec-plans/README.md).

Context:
- Closed. M0 through M5 are checked in the plan. The live cheaper-quality claim is not started.
- The host command step is in ca 0.1.223. verify-drive is complete at M3.
- ORC-291's progress boxes are all checked, including install as 0.1.26, so it is not the continuation.

Instructions:
1. Do not implement this plan. It is finished.
2. The host command step is in ca 0.1.223. verify-drive is complete at M3.
3. A live cheaper-quality claim stays separately authorized. Do not add a second mechanical executor.

Acceptance criteria:
- M0 is recorded: the test exists, production code is unchanged, and the focused compile failed on the missing function.
- M5 is recorded: `economic_delegation_acceptance_fixture` passes without a provider credential. A live cheaper-quality claim stays separately authorized.
- This file still names the finished plan.

## MAIN-SPLIT: Move seams out of main.rs

Status: Active
Priority: Low

The crate-root `mod tests` body now lives in `src/main_tests.rs` and is loaded from `src/main.rs` with `#[cfg(test)] #[path = "main_tests.rs"] mod tests;`. Test names stay `tests::<name>`. Later crate-root test modules remain in `src/main.rs`. Production function moves still need a shared interface: the tool-dispatch and turn functions call private functions that fill `src/main.rs`. The plan is [MAIN-SPLIT-tests-module](docs/exec-plans/active/MAIN-SPLIT-tests-module.md). Proposed next cuts, not started: extract `TurnCx`/`ApprovalCx`, move `execute_pending_tools*` into `src/turn/`, move `run_tui` into `src/tui/session.rs`.

## GRD-010: Check new ExecPlans for required sections

Status: Done
Priority: Medium

Allowed files:
- `scripts/check-exec-plan.py` (create)
- `docs/QUALITY.md` (status line for GRD-010 only)
- `TESTING.md` (one command row)

Forbidden files:
- Product source under `src/` and `crates/`
- Existing files in `docs/exec-plans/`

Context:
- `docs/QUALITY.md` GRD-010 is enforced by `python3 scripts/check-exec-plan.py <plan.md>`. Existing plans were not rewritten.

Reference parity:
- Reference: N/A
- Match: the section names in `.agent/PLANS.md`
- Do not match/copy: `crates/codex-team/.agent/PLANS.md` headings
- Verification method: run the new script on a fixture plan and on one known-good plan such as `docs/exec-plans/active/SEC-158-privilege-supervisor-and-service-v2.md`

Instructions:
1. Read `.agent/PLANS.md` and the GRD-010 entry.
2. Add a script that reads one plan path and exits non-zero with `active ExecPlan missing required section: <name>` when a required heading is absent.
3. Point `TESTING.md` and GRD-010 at that command. Leave existing plans unchanged.

Acceptance criteria:
- A plan missing `## Recovery and Rollback` fails with that message.
- `docs/exec-plans/active/SEC-158-privilege-supervisor-and-service-v2.md` passes.

Tests:
- `python3 scripts/check-exec-plan.py docs/exec-plans/active/SEC-158-privilege-supervisor-and-service-v2.md`
- One temporary fixture with a section removed, then removed after the run.

Discovery budget:
- `.agent/PLANS.md`, `docs/QUALITY.md` GRD-010, and the SEC-158 headings. Stop if SEC-158 no longer has those headings.

Stop conditions:
- Stop if the check would need to rewrite historical plans to pass.
- Stop if the script would import product crates.

## DEF-stack-and-personality: Recorded test-default failures

Status: Done
Priority: High

`editable_personality_reaches_actual_provider_prompt_with_profile_and_bare_isolation` passes. An unanswered personality template is not sent as user-authored steering. Seed-only documents still load. `sol_parent_routes_mocked_simple_tasks_to_luna_mimo_and_deepseek` passes on the default test stack and still checks the mocked simple routes to luna, mimo, and deepseek.

The local queue after this is Held plans in `docs/exec-plans/README.md` and stopped MAIN-SPLIT. Do not start those.

## RPE-001: Repaired the recorded test-default failures

Status: Done
Priority: High

The four test-default failures recorded on 2026-12-10 are repaired and the full `bash scripts/verify.sh` gate is green (`scratch/verify/20261211T135606Z-24322`; test-default 5390 passed, test-all-features 5546 passed, 0 failed). The builtin-tool lock counts 131 with valid-argument samples for `post_group_entry`, `send_peer_message`, and `read_group_log`; the `builtin_workflow_tree` snapshot carries the current definition digest; the lost `.ca/skills/verify-ca` skill is reconstructed from the locked MODE_CYCLE script; and `await_agent` projects the native-control envelope only while a privacy policy, provider filter, or narrow repair is active, so child summaries reach the parent wire in unprotected contexts (`await_result_stays_plain_text_while_privacy_is_off_and_no_repair_is_bound`).

## Done

TUI-280 is done. A JSON file in the ca config `themes/` directory or a project's `.ca/themes/` inherits a built-in theme and can override existing palette fields. Unknown keys and bad colors fall back to that base. `/theme` lists and previews the file and reloads it when the file changes. The plan is [TUI-280-user-theme-files.md](docs/exec-plans/completed/TUI-280-user-theme-files.md). Focused tests passed (17). It is not a full gate.

RPE-001 is done. Every model-initiated `run_command` result carries `recorded_event_id` and `record_plan_evidence` errors are self-correcting. The plan is [record-plan-evidence-event-id.md](docs/exec-plans/completed/record-plan-evidence-event-id.md). Focused check `scratch/check-change/runs/20261210T041900Z-7659/report.json` passed; full `verify.sh` gate green at `scratch/verify/20261211T135606Z-24322`.

AGT-272 is done. Grouped children share one append-only log, message one named peer, and the TUI shows the feed when no approval card is up. The plan is [AGT-272-agent-groups-shared-log.md](docs/exec-plans/completed/AGT-272-agent-groups-shared-log.md). Focused check `scratch/check-change/runs/20261209T000807Z-88470/report.json` passed. It is not a full gate.

RSI-274 is done. `agent.runbooks` and `agent.decision_graph` stay off. The plan is [RSI-274-verified-runbooks-and-guarded-reuse.md](docs/exec-plans/completed/RSI-274-verified-runbooks-and-guarded-reuse.md). Focused check `scratch/check-change/runs/20261208T140631Z-82595/report.json` passed. It is not a full gate. LRN-166 stays held.

DOC-001 is done. Completed-plan narration from `docs/.INDEX.md` is in [docs/archive/INDEX-completed-plans.md](docs/archive/INDEX-completed-plans.md). Active-plan links stayed in the index.

xAI (Grok) Responses is installable from the `xai` template with `${XAI_API_KEY}`, and from the `xai-oauth` row with a device-code sign-in and a stored refresh token. The official route is `https://api.x.ai/v1`. The starter model is `grok-4.7`. Encrypted reasoning replay covers `grok-4.5`, `grok-4.6`, and `grok-4.7`.
