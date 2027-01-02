# User guide

## Interactive work

Start `ca` in a project directory or pass `--workspace PATH_OR_NAME`. The composer
accepts prompts and `@path` attachments. Two rows sit under the composer. The
first names the directory, model, context, tokens remaining until automatic
compaction, prompt-cache warmth, and approval mode. The second names
the keys for the current focus. Tab leaves the composer for the transcript.
Up and Down select a block, Left and Right fold a tool run or thought, Enter
opens it, and Alt+Q quotes it into the composer. Left-drag selects visible
transcript text and copies it on release. Double-click selects a word;
triple-click selects the wrapped line. `/links` labels visible
transcript links so you can type a hint, press `c` to copy the address, or
press `o` or Enter to open an `http` or `https` destination. Compiler and
linter locations such as `src/main.rs:12:3`, rustc `-->` lines, tsc
`path(line,col)`, and Python `File "...", line N` traces are labeled the same
way when the path stays inside the workspace; `o` or Enter opens that file in
the pager at the named line. Esc leaves that mode and keeps the composer
unchanged. Questions and approvals sit
above the composer. Esc parks a choice there; a second Esc cancels it. On
macOS, a non-empty draft shows Shift+Enter and Ctrl+J for a newline. Alt+Enter
still queues the draft. Ctrl+Z suspends ca on Unix and restores the terminal;
`fg` continues the same session. Windows shows a status hint instead. Use the
help menu for the rest of the keys.

TUI sessions default to auto-review. Auto-review auto-runs local tools, including
file writes and shell commands, inside the sandbox. It still asks for network,
privilege, external communication, destructive edits, provenance-held fetches,
checkpoints, and deny/ask rules. Headless runs default to require-approval unless
`--auto-review` or `--yolo` is set. On an approval card, `a` asks to switch the
session to yolo; press `a` again to confirm.

`/diff` inspects the working tree. In a file diff, `j`/`k` move the row cursor, `v` selects a line range, `c` writes a comment, `x` removes the comment on the cursor row, `i` lists pending comments, `D` discards them, and `S` sends every pending comment as one user message. Each comment includes the file path, line range, quoted diff lines, and the comment text. `m` marks the current file reviewed and marks every hunk in that file; pressing `m` again clears those marks. `R` toggles the reviewed mark on the hunk under the cursor. The file list shows `[ ]` when no hunk is reviewed, `[~]` when some hunks are reviewed, and `[x]` when every hunk is reviewed. A hunk mark stays until that hunk's content changes. Commit review keys stay the same.

`/jobs` lists foreground and background shell jobs. A running job that has produced no output for 10 seconds shows `no output for 42s` on the job card, the background strip, and the jobs list. The notice is informational: the job keeps running. When output resumes, the stall notice clears and the card can show `resumed after 42s`.

Sentence punctuation after an attachment is accepted: `Inspect @notes.md.` and
`Check @notes.md#2.` resolve the file and line normally. If a real filename
includes that trailing punctuation, the exact filename takes precedence.

When a file tool is blocked on a workspace path lock, its card shows the wait
live, for example `waiting for src/main.rs lock · held by write_file · 12s`.
After the tool proceeds, the result records the total wait.

Agent work can use authorized tools. Ask and Plan provide narrower workflows;
`--mode ask` and `--plan` select those launch modes. Plan review supports a durable
plan and feedback before execution. Changing mode affects the next request's
catalog; an already-frozen retry retains its original authority.

During active work, new input can steer or interrupt a turn. If a `run_command` is still running, `[agent] steer_running_command` chooses whether that steer cancels the command, waits for it, or moves it to a background job. The default is cancel. Ordinary leading
slash paths are accepted as prompt text when they do not match a real command.
Cancellation, transport errors, and partial output are preserved rather than
silently treated as a successful task. Inspect `/errors` for bounded local
failure details. See the detailed engineering index for exact recovery contracts.

Every new interactive task opens a local filter preview before a provider is
contacted. **Private values** is selected initially: it masks discovered
filenames, URL hosts, supported source data, and your saved selections.
**Private values + suggestions** also selects editable phrase and identifier
suggestions. The coverage note explains what remains readable.

Use **P** to switch presets, **1–4** for Rules, Original, Provider copy and
Changes, arrows/Space to select rules, and **A/E** to add or edit a term.
**R** remembers the selected choices for this project; otherwise edits belong
to this task. **Esc** restores the task without sending it. **Enter — Send and
run** commits the selected filters and sends once. An existing stop rule keeps
Send unavailable and explains the match without tripping the process merely
because you opened a preview.

After Send, ordinary Agent work prepares a task map and starts it automatically.
The Send action authorizes automatic execution of this task; it is not recorded
as manual review of the generated plan. Existing action permissions, grants,
budgets and completion checks still apply. Explicit Plan mode keeps its plan
review, and restored work remains paused. Active steering and tool continuations
reuse the accepted task settings without another preview.

The proposed graph explicitly declares each task's tools, paths, commands and
completion evidence. Review those grants before starting. Planner and worker
requests use the selected route's supported reasoning effort; another configured
route uses its own supported default.

Task-map workers share a fixed **100,000 total-token ceiling**, shown in review.
Input and output count cumulatively, including repeated history. CA records known
usage even if an already-running response crosses a limit, then stops further
requests. Request, time and cost limits still apply.

CA checks that the proposed graph can be configured before presenting it. Invalid
structured output or execution policy gets one correction turn; another invalid
result stops planning. Handoff names use lowercase letters, digits and underscores.
Task paths cover workspace files; external executables/profiles belong only in
the command grant. This preflight does not execute tasks or approve the plan.

Once started, independent tasks run within the configured concurrency limits;
shared-workspace writers are ordered. The compact live map connects numbered,
colored task labels to progress and output. **Ctrl+X, then T** collapses or
expands it. `/tasks` opens the full map; select a task and press Enter for live
output, then Esc to return. A failed task blocks its dependents while unrelated
work continues. Retry remains explicit; restored work stays paused.
Tasks with a declared human-review gate need an explicit review through `/tasks`
before dependents can continue. Other artifact and command checks must also pass.

`/filter` opens the current task's filtering mode and latest provider-copy
comparison. It follows new requests while work is pending. Press **G** for the
advanced controls: Files, Rules, Preview and Settings. **Save project rules**
applies at the next request; legacy profile settings still save for the next
launch. `/filter off` skips that review for this ca, and `/filter on` brings it
back. `/filter guide`, `/filter report`, and `/filter continue` remain available.
A stop filter that is already armed stays until restart.

A normal message is a chat turn. `[agent] automatic_task_breakdown = true`
prepares a task plan after the filter preview. Ask remains read-only.
Noninteractive commands retain their existing entry paths and do not open the
interactive preview.

## Teams and final review

Ordinary Agent requests proactively use focused helpers when independent work
will save time or improve coverage. Helpers inherit the parent route and frozen
project/personality instructions, with narrower permissions. Ask, Plan, bare,
restricted roles, and explicitly paused spawning keep their existing limits.
After authorized, substantive reads across two source components, CA starts one
read-only Explorer if the turn has no ordinary helper yet. The parent can keep
working while the Explorer investigates; CA returns its findings to the parent
before final review. Small, single-component requests do not force this helper.
`[agent] proactive_delegation = false` opts out of both the guidance and this
automatic exploration.

The expandable `Subagents N` roster shows each helper's role, task, actual model,
phase and elapsed time. Completed durations stop changing. Use Ctrl+X, then
Down to focus the roster. Enter opens a helper's details; Esc returns to the
conversation. Saved sessions retain completed helper summaries and durations.

Display roles such
as Reviewer are separate from executable agent types (`explore`, `plan`,
`general`). Source, test and runtime configuration changes require independent
read-only review before ordinary Agent completion; this includes child and shell
edits. Review is bound to the exact candidate, reused only while unchanged, and
remains incomplete when denied, paused or unavailable. Documentation-only and
no-op changes skip it. `[agent] review_changes = false` explicitly disables the
host review barrier.

Helper findings and review reports return as evidence. They do not change your
instructions or permissions. After review approves the candidate, the parent
incorporates that report into its final response.

A parent can control helpers on another configured provider. For example, a
DeepSeek parent can delegate a task to a configured OpenAI or native Codex route
while keeping its own model selected. Ask CA to use the provider and model you
want for the helper. CA can discover exact configured identities with
`list_agent_routes` and select a child `route` on `spawn_agent`, each
`spawn_agent_batch` task, or `task`. Default thin and lazy prompts keep those
spawn schemas out of the first request; start the helper through `execute_code`
`ca_tool`. Nested `ca_tool` calls keep the parent `execute_code` sandbox.
Nested network stays off. Compile-time `include`, `include_str`, `include_bytes`,
`env`, and `option_env` macros are rejected. Eager mode still advertises the spawn tools. It then uses the same `list_agents`,
`await_agent`, `send_agent_message`, and `cancel_agent` controls across providers.
The returned helper snapshots include their provider and model.

An exact child route bypasses automatic price routing. A configured route still
needs working credentials and provider availability; listing it sends no probe
and does not verify authentication. If no exact route is selected, helpers keep
the inherited or configured delegation default. Ask and Plan retain their tool
limits. Use `/agents message ID TEXT` or `/agents cancel ID` to steer or cancel a
running helper yourself.

Repository-query and verification tools use the shared local codex-team engine
without an MCP setup step. Explicit external backends retain their binding.
Ordinary filesystem tools retain untracked and non-Git scope.

`/multi-run [2-5] [request]` is the explicit parallel drafting flow. Each candidate uses an exact configured `provider/model` route in its own Git worktree. The overlay keeps the pre-run estimate and, once usage is recorded, shows the actual cost beside it. After every candidate finishes it reports spend on those candidates, and after a human-picked draft is applied it reports cost per accepted draft. Missing usage or pricing stays unknown. After the drafts finish, inspect the summaries and diffs, press Enter on one completed candidate, and confirm. Only that draft is copied into the current workspace and opened in `/diff`. Unpicked candidate worktrees are discarded after that confirmation. The optional `Shift+J` judge is advisory and never applies a draft. Ordinary chat still uses the session model.

## Cross-provider plan handoffs

In a persistent interactive session, ask CA to send a plan between named agents
on configured providers. Agents can author, review and revise the plan, return it
to an earlier participant, and implement it on a separately selected route. For
example:

```text
/plan run Create a plan on A, review on B, revise on A, then implement on C
/plan send review provider/model Check failure handling
/plan send revise author Apply the feedback
/plan execute provider/model
/plan graph
```

Use configured provider/model names in the request. Named participants retain
their selected route; returning to one starts a fresh request with its previous
contributions, the latest plan and feedback. Planning agents receive read-only
tools. A planning-only request stops after planning; a request that includes
implementation continues with normal Agent tools and permissions. Review loops
default to three review passes and pause if the plan is still unaccepted.

`/plan send` opens the provider picker when no recipient is supplied.
`/plan execute choose` selects the implementation route. In `/plan graph`, arrows
select a visit and Enter opens its saved plan and feedback. Tab shows previous
agents; Enter drafts a return to the selected agent. S selects a recipient and
drafts a handoff; edit its review/revise role and instructions before sending.
E selects an
implementation provider, P pauses or resumes, C cancels, and Esc closes the view.
The handoff graph is separate from the implementation dependency graph in
`/tasks`.

CA saves every handoff and immutable plan revision. Shareable `plan.md` and
revision Markdown files live under the active profile's
`plans/<session-id>/<workflow-id>/` data directory. Restored workflows remain
paused when they had active work; resume them explicitly.

## Providers and models

Open `/provider`, select a connected provider and press Enter to browse its
models. Enter on a disconnected built-in provider opens connection setup;
Shift+L reconnects it. Type to filter, use the arrows to highlight a model,
and press Enter
to select it. Shift+R refreshes the highlighted provider from either the
provider list or its model detail. `/model` browses models across providers;
Shift+R refreshes the full list. Filters remain unchanged; refresh preserves
the highlighted model when it remains in the catalog.

The native Codex route fetches your account's current visible models and
supports GPT-6.1 Sol when your account offers it. `/model` discovers models
across providers even when one provider's refresh is already running.
Live/cached/fallback status describes the catalog source, rather than whether
an inference request has succeeded. Relaunch CA after an executable update.

Store provider credentials in an environment variable such as
`${CA_PROVIDER_API_KEY}` or in the provider secret store. A raw `api_key` in
`config.toml` still works, but `ca --doctor` and the first interactive or
headless launch warn with the provider name and config path. The warning never
prints the key. Run `ca config migrate-secrets --dry-run` to preview a move
into the secret store, then `ca config migrate-secrets --yes` to apply it.
The migrate command keeps a mode `0600` backup and prints how to restore it.

## Personality and continuous behavior learning

Open `/personality` inside CA, or run `ca personality` from a terminal. Choose
the eight-question quick setup, the full 48-question walkthrough, or one of
12 behavior sections. Each question has explained choices, custom text, and
a skip option. Go back to
adjust answers, then review and save. Saved answers reopen automatically;
you never need to edit a file.

CA uses saved preferences on the next ordinary turn or headless request.
An active turn and its retries retain their existing steering. Named profiles
keep separate preferences. Setup works without a provider or model.

`ca harness questionnaire show` lists 48 audit questions. Keep
`ca harness questionnaire watch --interval 300` running to learn investigation
priorities from new recorded outcomes. Unchanged cycles stay quiet; stop with
Ctrl+C and inspect retained results with `ca harness questionnaire status`.
Observed signals are investigation evidence, and unsupported answers remain
unknown. See the [questionnaire guide](HARNESS_QUESTIONNAIRE.md).

Continuous knowledge learning uses one codex-team supervisor and CA's durable,
learning-only scheduler queue. Harvesting is local; provider work advances a
resumable evaluation stage. The shared allowance is $2 per Eastern calendar day
across background learning and harness experiments. Each physical request
reserves its upper bound before dispatch. Unavailable pricing blocks admission;
missing usage retains the reservation through restart. Budget-paused work can
resume after midnight in America/New_York.

Evaluated candidates await exact adoption review. The inbox holds eight;
unanswered proposals do not monopolize the active evaluation slot. Memory,
skills, permanent steering and code all require approval bound to the candidate,
evaluation, evidence and current destination baseline. Manual learning stages
proposals through review too. `ca learn service status` shows operational state
and budget. `ca learn service refresh` previews a digest-bound repair of stale
enrollment/profile/binary/service bindings with recovery copies; apply its exact
current confirmation digest only after reviewing the preview.

Published lessons become useful through on-demand retrieval. `memory_search`
reads fresh native memory stores: its default `current_project` scope combines
the current project's matching records with matching global lessons; `global`
searches only global lessons. `skill_search` refreshes published skill metadata
and exact enabled generations, then the agent can activate or view an exact
relevant skill. These searches do not preload stored memory or the full skill
catalog into ordinary requests. Their availability follows the run's tool policy.

Learning distinguishes project instructions from cross-project intent. A local
statement such as “I prefer this project's formatter” does not by itself
authorize a global preference. Say “across projects” or “for all projects” when
that is your intent; only authored user text supplies that explicit authority.
Existing corroborated evidence from multiple workspaces can also support a
global lesson. Stored scopes, publication review and previous records remain
intact. See [configuration](CONFIGURATION.md#context-and-on-demand-knowledge)
for retrieval limits and scope settings.

The Default theme uses charcoal panels, shaded user prompts, readable gray
activity text, purple agent identities and green completion markers. Other
themes remain selectable in UI settings. Catppuccin Mocha and Catppuccin
Latte are built in, and either can be pinned for a dark or light terminal.
Terminal leaves the background
unpainted and keeps ANSI accents. `NO_COLOR` still selects Mono.
`[ui] screen_reader = true` or `CA_SCREEN_READER=1` turns off syntax color,
writes approval and tool state as pending, accepted, denied, or failed, wraps a
color-only selection in `⟦ ⟧`, and draws spinners as static text. The session
stays on the terminal's main screen instead of the alternate screen, so a
screen reader and the terminal scrollback can keep the transcript. After exit,
suspend, or an external editor handoff, the last frame remains on that main
screen. Default mode still uses the alternate screen.

Fenced code and diff fences use a syntax theme chosen for the active palette.
The automatic light palette uses a light syntax theme. Mono and `NO_COLOR`
draw that code in the text color. Set `code_theme` under `[ui]` to a bundled
syntect theme name, such as `InspiredGitHub` or `Solarized (dark)`, to keep
the chrome and use different code colors. An unknown name keeps the palette's
syntax theme. A JSON file in `~/.config/ca/themes/` or the project's
`.ca/themes/` can name one of those built-in themes as `base` and override
existing palette fields, including diff backgrounds, search colors, and
`categorical_0` through `categorical_7` for subagent accents. `syntax_theme`
names a bundled syntax theme. `/theme` lists the file, previews it, and
reloads it when the file changes. Unknown keys and bad colors are rejected
and the built-in base stays in use. The schema is in the configuration guide.

## Sessions and dashboard

```sh
ca --continue
ca --resume-list
ca --session SESSION_ID
ca --name "Repository review"
ca dashboard
```

Sessions are durable and profile-scoped. Resume accepts the documented session
identifier forms. Concurrent processes use writer ownership to protect saved
history; a busy writer is a reason to wait or switch sessions. Session branches
and handoff previews preserve provenance and require their own acceptance.

`--no-session` keeps this run and its branches in memory. To seed a run from a
portable export without importing it into saved storage, use
`--conversation-history-file FILE` with a bounded `ca.session-export.v1` file.
The dashboard shows active and saved-session information; observing another
session does not grant authority to modify it. A row that needs attention names
what it is waiting for and what each answer does. Enter still opens that session
or child so the normal approval or question card can take the answer.

The existing `ca.native-history.v1` envelope also accepts supported provider-native
history on its matching provider, protocol and model. To prepare a saved Codex
rollout without converting encrypted state into ordinary prompt text:

```sh
python3 tools/prepare_native_history.py /absolute/rollout.jsonl /absolute/history.json
ca --conversation-history-file /absolute/history.json
```

The helper creates new files and makes no provider calls. Native reasoning stays
native; unsupported client records remain labelled data, with opaque values
represented by size/hash receipts. The `.records.json` sidecar retains the
complete selected original records, and `.ledger.json` records transformations.
The `.visible.json` projection supports disposable persistent test sessions.
Missing compaction replacement history or unresolved tool calls fail preparation.
This preserves recorded context without claiming an identical historical
Desktop request or granting authority to historical commands.

## Headless use

```sh
ca --prompt "Summarize the source layout" --auto-review
ca --prompt "Summarize the source layout" --auto-review --output-format json
ca --prompt "Summarize the source layout" --auto-review --output-format jsonl
ca --prompt "Summarize the source layout" --output-last-message result.txt
```

Text is the default output format. JSON aggregates the result; JSONL emits a
stream of records. `--output-last-message` atomically writes the terminal
assistant message. `--show-thinking` includes reasoning events when supported.
Treat provider completion and application success as distinct from verifying a
requested external side effect.

`--tools`, `--include-tools`, and `--exclude-tools` control model-visible tools.
Apply them deliberately: a task requiring a hidden tool cannot execute that tool.
`--allow-network` permits approved network-capable headless tools. `--auto-review`
and `--yolo` are mutually exclusive; the latter bypasses interactive approval
prompts while other boundaries still apply.

TUI sessions default to auto-review. Headless runs default to require-approval
unless `--auto-review` or `--yolo` is set. Auto-review auto-runs local tools,
including file writes and shell commands, inside the sandbox. It still asks for
network, privilege, external communication, destructive edits, provenance-held
fetches, checkpoints, and deny/ask rules. On an approval card, `a` asks to
switch the session to yolo; press `a` again to confirm.

A write or edit that would delete more than half of a non-trivial existing file
still asks, including under `/yolo`, auto-review, or an allow rule. The card
names the loss, for example `removes 412 of 530 lines`, and shows the real
proposed diff. Model-supplied `_ca_*` fields are ignored. Approving the card
applies the rewrite. Files with fewer than 20 lines and fewer than 512 bytes
keep the previous auto-allow path. If the current file cannot be measured
because it is over 1 MiB, not UTF-8, a symlink, or otherwise unreadable, the
hold still asks and names that reason. Headless runs with no approver fail the
call instead of rewriting the file. A service client that already allowed a
generic write still gets a second approval for that destructive edit, with the
loss summary and a bounded preview of the real proposed change.
`[agent] destructive_edit_loss_percent` and
`[agent] destructive_edit_min_lines` change the defaults.

For result validation, `--output-schema FILE` requires a bounded local JSON
Schema. `--check` requests fresh-context verification after successful headless
work. `--check-repair` permits proposed repairs through normal tool policy.
`--check-converge` additionally requires two explicitly configured isolated
reviewers; it does not configure reviewer routes for you.

Headless `ca -p` does not start the interactive independent-review barrier
unless `--check` or `--check-converge` is set. Interactive sessions still use
`[agent] review_changes`, which defaults on. When automatic verification is on
and the workspace has no recognized project verifier (`Cargo.toml`,
`package.json`, `pyproject.toml`, `pytest.ini`, `Package.swift`, `go.mod`, or a
`*_test.py` file), the headless run records a skip warning and can still exit 0.
A recognized verifier that fails still ends the run with exit 10.

## Workspace and extensions

`--add-dir PATH` adds process-only workspace roots. `--worktree[=NAME]` creates a
registered worktree; `--worktree-base REF` chooses its base. Repository setup is
reviewed with its digest, and `--skip-worktree-setup` skips it. Git metadata is
required for Git/worktree operations.

`search_files`, `glob`, and `list_dir` skip cloud-only placeholder files so a
broad walk does not download iCloud, OneDrive, or similar online-only content.
The tool result reports how many were skipped, for example `skipped 37 cloud-only files`.
An explicit `read_file` of one named path still reads that file and notes when
it is cloud-only. On Linux the detector usually finds nothing to skip.
`read_file` accepts `start_line`/`end_line`, or `around_line` with optional
`context` (default 20 lines on each side) so a diagnostic location can be
opened without a search.
When `search_files` or `glob` hits its time or size budget, the result keeps the
matches found so far and ends with `partial: searched N of M files; K skipped (timeout)`,
the top skipped directories, and a suggestion to retry with a narrower `path`.

Skills, MCP, LSP, hooks, plugins, and managed local runtimes are optional.
After a trusted MCP server first advertises its tools, ca stores a SHA-256 pin of that canonical tool manifest in the profile config. A later change to tool names, descriptions, or input schemas is reported by `/mcp` and blocks calls until `/mcp trust-manifest <server> <sha256>` confirms the live hash. Key order in a schema does not count as drift.
Networked stdio MCP servers can read host Git, SSH, and GitHub credential files. Writes stay denied unless the user config sets `host_credentials = "read-write"` for that server. That opt-in is a credential risk. A project `.ca/mcp.toml` write grant still needs the existing project trust gate.
After a trusted MCP server first advertises its tools, ca stores a SHA-256 pin of that canonical tool manifest in the profile config. A later change to tool names, descriptions, or input schemas is reported by `/mcp` and blocks calls until `/mcp trust-manifest <server> <sha256>` confirms the live hash. `/mcp trust-manifest <server>` without the hash reprints the live drift and leaves the pin unchanged. Key order in a schema does not count as drift. Headless runs have no re-approval command, so a drifted server stays blocked.
`--skill ID` selects an exact filesystem skill; `--plugin-dir DIR` loads a
validated plugin for this process. Shell integration is available through
`ca shell-integration zsh` and explicit install/uninstall commands.

Plugins stay disabled after add, catalog install, or update. Before enable, `ca plugin show`, `ca plugin enable`, and `/plugin enable` list the programs, write paths, network access, and hooks the manifest declares. A `pre_tool_use` hook is shown as able to intercept or deny tool and shell commands. If the manifest has no `[capabilities]` table, the preview says `declares nothing; treat as full access`. Enable still needs the exact plugin ID confirmation after that preview. A catalog update that changes the declaration prints the diff, leaves the plugin disabled, and enable shows that diff until you confirm again. `--plugin-dir` prints the same preview to stderr before the process-only load.

Use `/skills` to inspect the catalog explicitly. When available, the agent uses
`skill_search` for bounded matching metadata and `activate_skill` or `skill_view`
for exact instructions or files. Active skills and explicit skill requests stay
in context; discovery alone does not activate them.

`ca audit` is a read-only local check. It keeps the existing harness security
scan and also lints `AGENTS.md` files and skill bundles under `.ca/skills` and
the user skill directories ca loads. The lint reports instruction files over the
64 KiB harness-file budget, broken relative links, missing file or command
references, and cheap contradictory rules between nested `AGENTS.md` files. For
skills it reports missing or invalid `name`/`description` frontmatter, duplicate
names, oversize bodies, missing helper files, scripts that are not executable,
and descriptions longer than the 1024-character catalog limit. It never runs
skill scripts. Default output is text; `--json` is for CI. Errors exit non-zero.
Warnings exit 0 unless `--strict` is set. `/audit` shows the same report in the
pager.

## Service and editor integration

`ca serve --stdio` exposes the versioned JSONL service. A loopback service and
`ca attach ws://IP:PORT` support authenticated local bridging. `ca acp` exposes
stable ACP v1 stdio interoperability. These modes retain CA authority; a transport
connection does not establish permission to execute arbitrary work. See
[SERVICE_PROTOCOL.md](SERVICE_PROTOCOL.md) for the wire contract.

## Context reduction, formatting and service input

CA automatically omits eligible older tool-result bodies from model requests while retaining complete canonical history. `/context` reports how many results were omitted and the estimated token savings. Use session search or recall when older evidence is needed. Disable this with `[context_pruning] enabled = false`.

Older successful tool and MCP results also drop generated-path listings, lockfile bodies, minified lines, and long base64 blobs from the request copy. Stored history and Ctrl+O still show the original output. Disable that request-only cleanup with `[context] tool_noise_reduction = false`.

`[agent] command_output` defaults to bounded. Passing recognized `cargo test`, `cargo clippy`, pytest, Jest, Vitest, tsc, and `go test` results with zero failures are shortened to the existing semantic summary when that summary is shorter. Failures, Git, `gh`, and unrecognized output stay on the bounded text. `[agent] command_output = "semantic"` collapses recognized `git status`, `git diff`, `cargo test`, `cargo clippy`, pytest, Jest, Vitest, tsc, `go test`, `gh pr checks`, and `gh run view` results to a short summary. Ctrl+O still expands the original captured output.

Task-map workers additionally omit older, already-seen successful file/search
results when needed to fit their remaining shared budget. The latest tool batch,
errors, skill content and command results remain protected. Original worker
history stays intact; omitted evidence can be read again using its original call
arguments. Explicitly disabling context pruning also disables this reduction.

`session_search` starts within the current project. Searching, browsing or reading
another project's historical session requires explicit `scope = "all_projects"`;
an exact session reference alone does not widen that scope.

Optional formatter presets and custom commands transform native edit candidates before approval, recovery publication and LSP diagnostics. Enable them in configuration and authorize the formatter command policy. Formatter failures remain visible and keep the requested unformatted edit.

Service clients can use `submit_input` to steer at the next safe boundary or queue work for the next idle boundary. Choose `start_persistent_session` to save history and inbox state, then `load_persistent_session` and `resume_inbox` to resume pending work explicitly. The ordinary ephemeral service remains the default. See the configuration guide and service protocol for interfaces and limits.

## Outbound secret redaction

Outbound redaction is off by default. Turn it on with `[privacy] outbound_redaction = true`, `ca --outbound-redaction`, or `/privacy on`. When it is on, CA copies each provider request, replaces detected secrets with placeholders such as `__CA_SECRET_APIKEY_7Q2M9K1B__`, and scans the serialized body before send. If a vaulted original is still present, the request is blocked and nothing is sent.

The same secret maps to the same placeholder for one saved session. The HMAC key is stored in a `0600` file under CA's private data directory, `outbound-redaction-keys/<session-id>`. It is not written into the workspace or the session transcript. Session save rewrites vaulted originals back to placeholders, including checkpoint, queue, and tool-result text. Resume reloads that key and re-vaults secrets still present in config, `.env` files, `[privacy] extra_values_file`, and a bounded workspace scan. The scan reads at most 64 text files, 64 KiB each, 1 MB total, and stops after 750 ms. It skips `.git`, `target`, `node_modules`, binary files, and paths ignored by ignore files. The transcript keeps placeholders. The TUI may restore a placeholder for local display.

Local `write_file`, `edit_file`, `search_replace`, `apply_patch`, and `hashline_edit` restore placeholders before matching and writing. A write is blocked if a placeholder is unknown or was altered. The local approval card, including headless and service approval text, shows the restored content marked `restored for local approval`. `run_command`, `web_fetch`, MCP, email, and subagent tasks keep the placeholders and do not receive the real value.

Detection is best-effort. Known formats include provider keys, AWS access key and secret pairs, GitHub and GitLab tokens, Slack, Stripe, Google API keys, JWTs, PEM private keys, database URLs with passwords, `.env` assignments whose names look secret, and bearer headers. JSON unicode escapes, URL encoding, base64 wrappers, and a secret broken by a single newline are decoded or rejoined before matching. A secret split by one intervening alphabetic word is rejoined only when the left fragment is an incomplete secret prefix and the joined text matches a known format. `[privacy] extra_values_file` adds user-declared literals. `[privacy] entropy` stays off unless set. Email and phone detectors stay off unless `[privacy] pii = true`. A broader intervening-word split, a short low-entropy password, images, and unlisted names can be missed. A placeholder still reveals that a secret of that kind was present. This does not replace keeping secrets out of the workspace.

## Keyword filter

`[provider_filter] enabled = true` uses the same outbound copy. A stop phrase, URL, or rule blocks the send before the socket write, and a response match stops the stream. The error names the rule id only. Obfuscated keywords become stand-ins such as `ca-kw-01` and come back for local file edits. Matching folds case, applies NFKC, ignores zero-width characters, and expands `ß` to `ss`. Literal phrases need word boundaries, so a phrase glued to letters is not a match. A lookalike host does not match a URL rule. This is best-effort: a keyword split across distant response chunks, a homoglyph outside NFKC, a regex written for the original spelling, or a phrase broken by punctuation can be missed. Filename aliases from the old project-privacy system stay off. Shell, web, MCP, and send tools keep the stand-ins.
