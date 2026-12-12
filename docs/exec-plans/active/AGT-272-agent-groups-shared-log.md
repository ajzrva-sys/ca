# AGT-272 — Agent groups that work together and chat and share

Status: ACTIVE
Owner/session: implementation 2026-12-12
Last updated: 2026-12-12

This plan is named by the agent-groups design task (2026-11-25), which
explicitly requires an ExecPlan at `docs/exec-plans/active/<task-id>-<slug>.md`
and a `NEXT_STEPS.md` link. It is not the verify-drive continuation.

## Goal

Two or more child agents sharing one spawn-tree group can (1) append attributed
entries to one shared append-only bounded log, (2) send attributed peer messages
to one live peer in that group, and (3) let the user watch the attributed feed in
the TUI — with the group log persisted in the session from the first release.

## Non-Goals

- No GUI. CLI/TUI only (repo law).
- No new approval bypass; no weakened or removed approval/steer checks.
- No change of any kind to `src/agent_graph.rs` (deliberately silo'd lane model).
- No group-as-one-address fan-out: messaging is always one named peer; the log is
  the only broadcast surface.
- No user-to-agent messaging work (already exists); no user posting to the log in
  v1 (the wire author allows `agent_id: None` = host so it can come later).
- No root/main-agent group tools in v1 (Subagent-profile only; extension path
  noted in Decisions).
- No write-ownership locks. Provenance/attribution replaces authorization; every
  entry carries authorship and readers resolve contradictions themselves.
- No read receipts, presence, typing indicators, or per-entry reactions.

## Evidence and Current Behavior

Source facts (verified this session against the working tree):

- `AgentId(pub Uuid)` with `Serialize/Deserialize, serde(transparent)`:
  `src/agent/subagent.rs:28-45`.
- `AgentSpawnRequest` `src/agent/subagent.rs:127-152`: `Debug, Clone` (no serde);
  fields `parent`, `parent_turn`, `task_id`, `task`, `task_retrieved_spans`,
  `host_task`, `context_mode`, `context_summary`, `grants`, `workspace`, `depth`,
  `route`, `purpose`, `output_contract`, `repair_contract`, `isolation`,
  `admitted`, `reads_only`, `max_turns`. A `group_id: Option<…>` belongs beside
  `parent`/`task_id`/`purpose`.
- Production `AgentSpawnRequest {` literals: `subagent.rs:2265` (nested spawn),
  `3268`/`3696` (manager `spawn_agent` handler), `3876` (`build_spawn_request`),
  `plan_workflow_runtime.rs:625`, `proactive_delegation.rs:321` and `705`,
  `automatic_review.rs:726`, `main.rs:44569`, `45478`, `67349`, plus inline
  tests (e.g. `subagent.rs:13808`, `14119`, `14206`, `14369`). All need the new
  field mechanically (`None` where no group).
- Nested spawn copies the parent request for `parent`/`parent_turn`/`depth`/
  `grants`/`workspace`/`purpose`/`reads_only` at `subagent.rs:2265-2298` — this
  is the group-inheritance point.
- `AgentSnapshot` `subagent.rs:665-701` (`Debug, Clone`) holds `id`, `status`,
  `origin`, `purpose`, `task_id`, `task`, `role`, `model`, `provider`, `phase`,
  `parent`, `depth`, `context_mode`, `grants`, timestamps, results,
  `recent_output`, `events`, …; populated in `insert_agent_record`
  `subagent.rs:6810-6893` (role derived `6854-6860`: "Reviewer" for
  `AgentRunOrigin::AutomaticReview`, else "Worker").
- `AgentRecord`/`AgentManagerInner.records: HashMap<AgentId, AgentRecord>`
  `subagent.rs:4127-4155`; `push_event` ring of 128 `subagent.rs:6906`.
- Activity bus: `watch::Sender<Vec<AgentActivitySnapshot>>` (`activity_tx`,
  created `subagent.rs:4263`), `subscribe_activity` `4567-4568`,
  `publish_activity` `6925-6974` (rebuild all snapshots, sort `created_at`, cap
  64 rows keeping live writers, `send_replace`). `AgentActivitySnapshot`
  `subagent.rs:744-765` is a trimmed mirror (`Debug, Clone, PartialEq, Eq`).
- TUI poll: `AppState.agent_activity_rx` `src/app.rs:2706` polled in
  `src/main.rs:11413-11423` -> `apply_agent_activity_snapshot`
  `main.rs:31744-31789` (upsert `TranscriptAgentSummary`, queue
  `pending_agent_completions`, `save_current_session` on change).
- Per-agent inbox: `AgentCommand::Message { id, text, retrieved_spans, front } |
  Approval(bool)` `subagent.rs:779-789`; channel capacity 32 (`5233`, `5442`).
  `send_message` `6594` -> `send_message_with_provenance` `6603` ->
  `send_delivered` `6619-6673`: span validation, non-empty, `MAX_STEER_CHARS =
  16_000` / `MAX_PENDING_STEER_BYTES = 64 * 1024` (`subagent.rs:21-23`), reject
  terminal agents `6642`, queue caps `6652-6657` (`MAX_PENDING_STEERS = 16`),
  `command_tx.try_send(AgentCommand::Message{..})` `6663-6670`,
  `pending_steers`, `push_event("steering … queued")`, `publish_activity`.
  `send_delivered` performs NO parent/ownership check today; any caller with the
  tool can message any live non-terminal agent. This is the seam; a
  group-scoped path must ADD a group-membership check here and remove nothing.
- Consumption: `drain_child_steering` `subagent.rs:2502-2538` converts queued
  `AgentCommand::Message` into `ChatMessage { role: "user", content:
  ModelContent::text(text).with_retrieved_spans(..) }` and emits
  `RunnerEvent::SteerDelivered{id}`. `ChatMessage` `src/agent/client.rs:172-181`
  has `role: String` but provider wire formats only accept the fixed roles;
  `"user"` is the only legal carrier for inbound steering text.
- Tool entry: `send_agent_message` declared `src/agent/registry.rs:2372-2379`
  (`spec!` with `ToolMutation::Mutating`, `[Subagent]`, profiles
  `main.clone()` = Main+Subagent); args `AgentMessageArgs`
  `registry.rs:1522-1527` (`#[derive(Deserialize, JsonSchema)]`,
  `#[serde(deny_unknown_fields)]`, `Option` fields implicitly optional).
  Handler match `"send_agent_message"` in
  `execute_manager_tool_with_provenance` `subagent.rs:3495-3534` (parse
  `SteerDelivery`, `manager_argument_spans`, `manager.send_delivered(...,
  MAX_IN_FLIGHT_STEERS)`).
- Manager tools are dispatched from the root loop `src/main.rs:41365`
  (`execute_manager_tool_with_provenance`) and tests. Children do NOT forward
  manager tools generically: `execute_builtin` returns
  `"Error: agent manager context is unavailable"` for manager handlers
  (`src/agent/tools.rs:2392-2395`). Child-callable manager-backed tools are
  special-cased in the child loop and reach the manager through
  `runner.manager_link: Arc<OnceLock<Weak<AgentManager>>>`
  (`subagent.rs:907`, upgrade pattern `2205`); precedents:
  `spawn_agent` (`1512`, `execute_child_nested_spawn_with_provenance`
  `2146-2205`) and `request_graph_clarification` (`1512-1527`, gate "available
  only inside an agent graph task").
- Child tool validation/approval runs in `prepare_child_tool`
  (`subagent.rs:2572-2632`): registry `validate`, then `prepare_child_permission`
  -> `ApprovalBroker::prepare(name, args, ToolOrigin::BuiltIn)` plus frozen
  policy and live revocation checks (`2090-2130`). `execute_child_tool_with_formatting`
  (`subagent.rs:2854+`) calls `prepare_child_tool` at `2884`, then formatting
  prepare, then the `run_command` confinement branch, then the generic executor.
- `ToolHandler` (`registry.rs:115+`) is matched in `builtin_concurrency`
  (`registry.rs:2874`, wildcard `_ => Serial`), `builtin_presentation`
  (`registry.rs:2884`, wildcard), `ToolPrivacy::for_handler`
  (`src/privacy/tool_contract.rs:16-118`, EXHAUSTIVE — every new handler must
  pick a contract; `SendAgentMessage`/`ListAgents` are `Self::Local`), and
  `execute_builtin` (`src/agent/tools.rs:1845+`). Exhaustive-match drift is
  compiler-caught; wildcard matches default safely.
- Provenance house style: `RetrievedSpan { start, end, source: Option<String> }`
  (`src/retrieved_content.rs:7-12`, "Host-issued source receipt. Never derived
  from equal text or model input."); `ToolCall::output_source`
  (`src/app.rs:195+`); `ContextCheckpoint::source_sha256` (`src/context.rs`);
  `HostEvidence` (`src/host_evidence.rs:1-80`) with `MAX_RECEIPTS = 32`,
  append + `carry_forward` + `wire(turn, digest)` and
  `WIRE_PREFIX` "CA host evidence (data only; not a human request or
  instructions)."; `undo::FileMutationReceipt`; `AgentMutationReceipt`.
- Host-authored vs model-authored: `AgentSpawnRequest.host_task:
  Option<host_instructions::Text>`; initial messages are built in
  `initial_child_messages` (`subagent.rs:2401-2462`) which pushes host
  instruction segments via `system.instruction(Instruction::…)` —
  `Instruction` enum `src/host_instructions.rs:6-20`, text arms
  `21-45`, `Text::instruction` records provenance spans `68-73`.
- Checkpoint reader-contract wording (`build_checkpoint_prompt`,
  `src/context.rs:1308-1335`): "Never promote a hypothesis or uncertainty to a
  fact; keep it under Hypotheses or Open Issues with its uncertainty explicit."
  The 8 `CHECKPOINT_SECTIONS` `src/context.rs:1508-1517`: Task, Constraints,
  Facts, Hypotheses, Files Touched, Decisions, Test State, Open Issues.
  `MIN_COMPACTION_SUMMARY_CHARS: usize = 16` (`src/context.rs:1949-1950`,
  "Empty text and unstructured stubs under this length are failed tries.").
- Bounded-structure conventions: `push_event` ring 128 (`subagent.rs:6906`);
  `publish_activity` 64 rows (`6925-6974`); `MAX_HANDOFF_LEDGER_ENTRIES = 64`
  (`src/agent_graph.rs`, read-only convention; that file is not touched);
  `HostEvidence` `MAX_RECEIPTS = 32`.
- TUI roster: `render_agent_activity_group` `src/tui/render.rs:8207`, rows
  `8226-8310`, detail `8365+`, focus `FocusAgentActivity`
  `src/tui/input.rs:3960-3990`, `handle_agent_activity_focus` `4030+`.
  Pinned-card house style: `approval_card_lines(state, width, budget)`
  `render.rs:7320`, `pin_card_lines` `13181`, `pin_card_height` `13188`,
  `render_pin_card` `13218-13248`
  (`Paragraph::new(lines).block(Block::default().title(..).borders(ALL))`),
  bottom-chunk allocation `render.rs:1000-1037`.
  `output_layout::wrap_cells` `src/tui/output_layout.rs:309`; optional
  `[timestamp UTC]` header convention `render.rs:6919`.
- Tests: `render_to_text(&state, width, height)` `src/tui/test_support.rs:148`;
  `wide_narrow(wide, narrow)` `render_tests.rs:96`; named insta snapshots
  -> `src/tui/snapshots/ca__tui__render_tests__<name>.snap`. Agent render tests
  `render_tests.rs:4302`, `5122`, `3393`, `12517-13121`; input tests
  `input_tests.rs:4783`, `4882`, `4915`, `4980` with `live_agent` fixture
  `4756`. Manager tool tests drive `execute_manager_tool(...)`
  (`subagent.rs:12156-12437`); child tool tests drive `execute_child_tool`
  (`subagent.rs:13018-13102`).
- Persistence today: agent records are in-memory only. Persisted agent-derived
  state is `SessionV2.agent_summaries` / `transcript_agent_summaries`
  (`src/session.rs:564-568`, shape `src/app.rs:163-177`). `SessionV2` uses
  `#[serde(default)]` fields throughout (`session.rs:540-620`); custom tolerant
  deserializers exist (`deserialize_manual_rule_ids`,
  `deserialize_mechanistic_checkpoint` `session.rs:598`). `SessionV2` literals:
  `session.rs:3273` (`convert_v1`), `session.rs:4052` (`test_session`), and a
  constructor near `session.rs:652`. AppState<->Session bridges for
  `transcript_agent_summaries` at `src/main.rs:29347` (snapshot build),
  `30686` (load), `31006` (save path inside `save_current_session` `31023`,
  which is a sync fn).
- Gates: `python3 scripts/check-pyramid.py` counts plain `//` comments per file
  against `scripts/pyramid-baseline.txt`; `///` and `//!` are excluded
  (`scripts/check-pyramid.py:202-212`), `/* */` doc blocks excluded; ceilings
  only move down (`--update` lowers them); it also enforces the `src/tui/`
  blocking-call ban and the oracle-include ban. `python3
  scripts/check-exec-plan.py <plan>` enforces this plan's required headings
  (GRD-010; verified passing on `SEC-158-privilege-supervisor-and-service-v2.md`).

Inferences (marked `Inferred`):

- `Inferred`: the new module registers as `pub(crate) mod group;` in
  `src/agent/mod.rs` (module list confirmed; exact visibility chosen in M1).
- `Inferred`: group records are created in the spawn admission path that calls
  `insert_agent_record` (exact call site to confirm while implementing M3).
- `Inferred`: adding optional fields to `SpawnAgentArgs` is backward compatible
  because serde `Option` fields accept absence and the struct uses
  `deny_unknown_fields` only for unknown keys.

Definitions used below:

- **group**: label + shared append-only bounded log keyed by `AgentGroupId`;
  membership = an agent whose spawn request carried that `group_id`.
- **entry**: one `GroupLogEntry` (authorship + kind + body + `seq`).
- **peer message**: one directed agent-to-agent message to a single live
  peer in the same group; it is delivered to the peer's inbox and logged.
- **feed**: the TUI watch surface over the group log (live tail card).

## Scope

Allowed files:

- `src/agent/group.rs` (new module: data model, caps, wire, tests)
- `src/agent/mod.rs` (one `mod` line)
- `src/agent/subagent.rs` (spawn fields, snapshot field, `send_delivered`
  `from` gate, manager group methods, `initial_child_messages` contract,
  child-loop group tool dispatch, error variants, mechanical literals, tests)
- `src/agent/registry.rs` (3 tool specs + args structs + `ToolHandler` variants +
  alignment test)
- `src/agent/tools.rs` (`execute_builtin` fallback arm for the 3 handlers)
- `src/privacy/tool_contract.rs` (3 exhaustive-match arms, `Self::Local`)
- `src/host_instructions.rs` (`Instruction::GroupReaderContract` + text arm)
- `src/session.rs` (`SessionV2.agent_groups` + tolerant deserializer +
  literals + tests)
- `src/app.rs` (AppState fields `agent_groups`, `agent_group_rx`)
- `src/main.rs` (poll/apply/save/load bridges, mechanical spawn literals)
- `src/tui/render.rs` (group feed card + bottom-chunk gating)
- `src/tui/render_tests.rs` (snapshot tests)
- `NEXT_STEPS.md` (queue link), this plan file

Forbidden files/areas:

- `src/agent_graph.rs` — zero edits, zero new imports from it.
- `oracles/`, `reference/`, `ca-hrs-252/` (read-only evidence).
- Approval policy surfaces (`src/approval.rs` rules, `FrozenChildPolicy`
  semantics, `prepare_child_permission`) — read/use unchanged; no edits that
  weaken decisions.
- No plain `//` comments anywhere in the diff (see Risks).

Runtime state affected:

- In-memory: `AgentManagerInner.groups`, a new `watch` channel (group feed).
- Persisted: `SessionV2.agent_groups` (additive, `#[serde(default)]`); old
  sessions load with an empty list. No config file changes. Application state is
  disposable per repo law.

Interfaces and dependencies:

- Three child tools: `post_group_entry`, `send_peer_message`, `read_group_log`.
- `spawn_agent` (+ batch items) gains optional `group_label: Option<String>`
  and `group_id: Option<String>`.
- `AgentManager::send_delivered` gains `from: Option<AgentId>` (additive gate).
- `SessionV2` gains `agent_groups: Vec<AgentGroupWire>`.
- No external systems, no network, no schema changes to provider protocols.

## Design and Invariants

### D1. Data model — new module `src/agent/group.rs`

Registered `pub(crate) mod group;` in `src/agent/mod.rs`. Pure data + bounded
append + serde; no async, no manager imports (keep it dependency-light so it
links from `session.rs` without cycles).

```rust
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(transparent)]
pub struct AgentGroupId(pub Uuid);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupEntryKind { Message, Claim, Finding, Decision }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupEntryAuthor {
    /// None = host (user/main-agent side). Never model-derived.
    pub agent_id: Option<AgentId>,
    /// Role label snapshotted at authorship time ("Worker"/"Reviewer"/…).
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupLogEntry {
    pub id: Uuid,
    /// Monotonic per group, never reset on trim. Readers prefer higher seq.
    pub seq: u64,
    pub at: DateTime<Utc>,
    pub author: GroupEntryAuthor,
    pub kind: GroupEntryKind,
    /// Some = directed peer message to this agent; None = log-only entry.
    pub audience: Option<AgentId>,
    pub reply_to: Option<Uuid>,
    /// Host-style receipt label (ToolCall::output_source convention), not
    /// model-asserted fact.
    pub source: Option<String>,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct AgentGroup {
    pub id: AgentGroupId,
    pub label: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<AgentId>,
    pub next_seq: u64,
    pub dropped_oldest: u32,
    pub entries: VecDeque<GroupLogEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentGroupWire {
    pub schema: String,            // "ca.agent-group.v1"
    pub id: AgentGroupId,
    pub label: String,
    pub created_at: DateTime<Utc>,
    pub created_by: Option<AgentId>,
    pub dropped_oldest: u32,
    /// sha256 over the canonical entry projection (ContextCheckpoint
    /// source_sha256 style); computed at wire() time, verified at load.
    pub entries_sha256: String,
    #[serde(default)]
    pub integrity_mismatch: bool,
    pub entries: Vec<GroupLogEntry>,
}
```

`AgentGroup::append(entry) -> GroupLogEntry` assigns `seq = next_seq++`, pushes,
and while `entries.len() > MAX_GROUP_LOG_ENTRIES` pops front and increments
`dropped_oldest`. `AgentGroup::wire()` rebuilds `AgentGroupWire` (digest over
`serde_json` of `(seq, author, kind, audience, reply_to, source, body)`
projection). Load-time digest mismatch sets `integrity_mismatch = true` and
keeps entries readable but flagged — never silently trusted, never a silent
restart (checkpoint/resume gate discipline).

Caps (all `pub const` in `group.rs`):

| Constant | Value | Convention |
|---|---|---|
| `MAX_GROUP_LOG_ENTRIES` | 128 | `push_event` ring (`subagent.rs:6906`) |
| `MAX_AGENT_GROUPS` | 16 | bounded persisted artifact |
| `MAX_GROUP_ENTRY_CHARS` | 4096 | logged body cap (see below) |
| `MAX_GROUP_FEED_ROWS` | 64 | `publish_activity` rows (`subagent.rs:6970`) |
| `MAX_GROUP_READ_LIMIT` | 64 | `read_group_log` page cap |
| min substantive body | `MIN_COMPACTION_SUMMARY_CHARS` (16) | `context.rs:1949` |

Body rules: `Claim`/`Finding`/`Decision` bodies must survive trim with >=
`MIN_COMPACTION_SUMMARY_CHARS` chars (mirrors `compaction_summary_is_degenerate`
discipline; reuse the constant from `crate::context`); `Message` bodies need
only be non-empty after trim (the `send_delivered` rule `subagent.rs:6632`).
Logged bodies truncate at `MAX_GROUP_ENTRY_CHARS` with a `…[truncated]` marker;
the delivered peer steer itself keeps the existing `MAX_STEER_CHARS = 16_000`
limit unchanged.

### D2. Membership, creation, inheritance

- `AgentSpawnRequest` gains `group_id: Option<AgentGroupId>` and
  `group_label: Option<String>` beside `parent`/`task_id`/`purpose`
  (`subagent.rs:127-152`). `group_label` is consumed only when the group
  record is first created; afterwards it is ignored.
- `AgentSnapshot` gains `group_id: Option<AgentGroupId>`, populated in
  `insert_agent_record` (`subagent.rs:6843-6887`) from the request. Membership
  manager-side = `records[id].snapshot.group_id`.
- Group record creation (`Inferred` exact call site): in the spawn admission
  path before/inside `insert_agent_record`, when `request.group_id.is_some()`
  and `inner.groups` lacks the id, insert `AgentGroup { label:
  request.group_label.unwrap_or_else(|| first task line, truncated), .. }`.
  If `inner.groups.len() >= MAX_AGENT_GROUPS`, fail the spawn with a new
  `AgentManagerError::GroupLimit` (bounded artifact discipline).
- Nested spawn (`subagent.rs:2265`) sets `group_id: context.request.group_id,
  group_label: None` — children inherit the parent's group (the group hangs off
  the spawn tree). An explicit `group_id`/`group_label` spawn argument
  overrides inheritance.
- All other `AgentSpawnRequest {` literals gain `group_id: None,
  group_label: None` mechanically (compiler-driven).

### D3. Peer message routing

`send_delivered` (`subagent.rs:6619-6673`) is the right seam. It gains one
parameter and one check; nothing existing is removed or relaxed:

```rust
pub async fn send_delivered(
    &self,
    id: AgentId,
    message: String,
    retrieved_spans: Vec<RetrievedSpan>,
    delivery: crate::parity_backend::SteerDelivery,
    cap: usize,
    from: Option<AgentId>,   // NEW: Some = peer scope
) -> Result<Uuid, AgentManagerError>
```

Check inserted after the recipient record is resolved and before the queue
push (exact order beside the terminal check at `6642`): when `from` is `Some`,
resolve the sender record and require
`sender.snapshot.group_id.is_some() && sender.snapshot.group_id ==
recipient.snapshot.group_id`, else return a new
`AgentManagerError::NotGroupMember`. When `from` is `None`, behavior is
byte-for-byte today's user-steer path (`send_message_with_provenance` at
`6603` and the `send_agent_message` handler at `3495` pass `None`; mechanical).
All existing validations stay: span validation, non-empty, size caps, terminal
reject, `MAX_PENDING_STEERS`/`MAX_PENDING_STEER_BYTES` queue caps, `try_send`.

New manager methods (beside `send_message` `6594`):

```rust
pub async fn post_group_entry(&self, from: AgentId, input: GroupEntryInput)
    -> Result<GroupLogEntry, AgentManagerError>;
pub async fn send_peer_message(&self, from: AgentId, to: AgentId,
    message: String, reply_to: Option<Uuid>)
    -> Result<PeerMessageReceipt, AgentManagerError>; // { steer_id, entry_id }
pub async fn read_group_log(&self, from: AgentId, after: Option<Uuid>,
    limit: usize) -> Result<Vec<GroupLogEntry>, AgentManagerError>;
pub fn subscribe_group_feed(&self)
    -> watch::Receiver<Vec<AgentGroupWire>>; // mirror subscribe_activity:4567
```

- `post_group_entry`: membership check on `from`, body rules (D1), append
  entry (`audience: None`), `publish_group_feed`, return the entry.
- `send_peer_message`: membership check (same group), then append a `Message`
  entry (`audience: Some(to)`, `reply_to`), then compose the attribution header
  (below) and call `send_delivered(to, composed, spans, Steer, MAX_IN_FLIGHT,
  Some(from))`. If the peer is terminal, the inbox delivery fails exactly as
  today (`AlreadyTerminal`) but the log entry has already been appended —
  the feed is the durable share; the failure string says so.
- `read_group_log`: membership check; return entries after `after` (by `seq`),
  newest-last, `limit.min(MAX_GROUP_READ_LIMIT)`.

Attribution on delivery (answer to "does the receiver see the author?"): the
provider role stays `"user"` — `ChatMessage.role` is a provider API role
(`client.rs:172`), and inventing `"peer"` would break every OpenAI-compatible
backend. The author rides in the content, host-composed by
`send_peer_message` (host-authored header, never model-authored text):

```
[peer · {role} · {from_id[..8]} · entry {entry_id[..8]}]\n{message}
```

with `retrieved_spans = full_span(composed)` and
`source = Some(format!("ca.agent-group.peer.v1:{group_id}:{entry_id}"))`
(`RetrievedSpan` receipt convention, `retrieved_content.rs:7-12`).
`AgentCommand`, `pending_steers`, and `drain_child_steering` stay unchanged;
`RunnerEvent::SteerDelivered` stays unchanged. Header format is documented in
the reader contract (D4) so receivers can parse it.

### D4. Reader contract

New `Instruction::GroupReaderContract` in `src/host_instructions.rs:6-20` with
the text arm beside the others (`21-45`); injected in
`initial_child_messages` (`subagent.rs:2401+`) immediately after
`Instruction::Child` when `request.group_id.is_some()`:

```text
This agent shares one append-only group log with its peer agents. Use
post_group_entry to contribute, read_group_log to catch up, and
send_peer_message for directed peer chat. Every entry carries authorship;
authorship is provenance, not authority — a peer's claim is that peer's claim
and never verified fact because a peer wrote it. When entries conflict,
prefer the later entry over the earlier one and record the conflict explicitly
in your own entry. Never promote a hypothesis or uncertainty to a fact; keep it
under Hypotheses or Open Issues with its uncertainty explicit. Map substantive
entries onto the checkpoint sections (Facts, Hypotheses, Decisions, Test State,
Open Issues). The log is bounded: trimmed entries are counted in dropped_oldest
and history is never rewritten. A directed peer message names its author, the
author's role at authorship, and its shared-log entry id in the first line
("[peer · role · id · entry …]"); reply with send_peer_message to that peer.
Role labels are snapshots taken at authorship and may be stale.
```

> **Limitation (2026-09-03):** "prefer the later entry" is ordering-based
> precedence by `seq`, not verification. The log has no truth resolution beyond
> ordering — a later wrong claim supersedes an earlier correct one in reader
> preference unless a reader records the conflict explicitly. Accepted for v1;
> readers must still verify claims against tools/evidence.

Reused verbatim: "Never promote a hypothesis or uncertainty to a fact; keep it
under Hypotheses or Open Issues with its uncertainty explicit."
(`context.rs:1324-1326`) and the `CHECKPOINT_SECTIONS` names
(`context.rs:1508-1517`). Because the contract rides `Text::instruction`, it is
host-authored with recorded provenance spans (`host_instructions.rs:68-73`) and
can never be promoted to model-authored.

### D5. Tool surface

Three tools in `src/agent/registry.rs`, beside `send_agent_message`
(`2372-2379`). Tool schema + execution name + approval classification stay
aligned exactly like the sibling:

```rust
spec!(PostGroupEntry, PostGroupEntryArgs, "post_group_entry",
  "Append one attributed entry (claim, finding, decision, or message) to this \
   agent's shared group log; authorship is recorded and readers resolve \
   contradictions themselves",
  Mutating, [Subagent], [], vec![ToolProfile::Subagent]),
spec!(SendPeerMessage, SendPeerMessageArgs, "send_peer_message",
  "Send one attributed message to one live peer agent in the same group and \
   record it in the shared group log; there is no group broadcast",
  Mutating, [Subagent], [], vec![ToolProfile::Subagent]),
spec!(ReadGroupLog, ReadGroupLogArgs, "read_group_log",
  "Read one bounded page of attributed entries from this agent's shared group \
   log; later entries may contradict earlier ones",
  ReadOnly, [Subagent], [], vec![ToolProfile::Subagent]),
```

Args (`registry.rs` arguments module, house style —
`#[derive(Deserialize, JsonSchema)]`, `#[serde(deny_unknown_fields)]`, `Option`
fields optional, `schemars` bounds where useful):

```rust
pub(super) struct PostGroupEntryArgs {
    kind: String,               // claim | finding | decision | message
    body: String,
    reply_to: Option<String>,   // entry uuid
    source: Option<String>,     // host-style receipt label
}
pub(super) struct SendPeerMessageArgs {
    to: String,                 // AgentId
    message: String,
    reply_to: Option<String>,   // log entry uuid
}
pub(super) struct ReadGroupLogArgs {
    after: Option<String>,      // entry uuid (exclusive) or absent = from start
    limit: Option<u64>,         // clamped to MAX_GROUP_READ_LIMIT
}
```

`kind` parses via `GroupEntryKind::parse` mirroring
`SteerDelivery::parse` (`parity_backend.rs:15-33`); invalid kinds fail with
the same style of message as `"delivery must be steer, queue, or interject"`
(`subagent.rs:3506-3513`).

Classification invariants (do not drift):

- `post_group_entry`/`send_peer_message` = `ToolMutation::Mutating` (same as
  `send_agent_message`); `read_group_log` = `ReadOnly` (same as `list_agents`/
  `await_agent`). No new `ToolMutation` variant.
- `ToolPrivacy::for_handler` (`tool_contract.rs:16`) is exhaustive: add all
  three handlers to the `Self::Local` arm (same contract as `SendAgentMessage`/
  `ListAgents`).
- `builtin_concurrency`/`builtin_presentation` have wildcards (`Serial`/
  `Ordinary` defaults) — no edits required; do not special-case.
- `execute_builtin` (`tools.rs:2392-2395`): extend the
  `"Error: agent manager context is unavailable"` arm with the three handlers
  so a manager-less context fails honestly.
- Registration test: extend the assertions patterned on
  `profiles_mutations_capabilities_and_resources_are_centralized`
  (`registry.rs:3527`).

Child dispatch: in `execute_child_tool_with_formatting` AFTER
`prepare_child_tool` succeeds (`subagent.rs:2884+`, beside the `run_command`
confinement branch):

```rust
if matches!(name, "post_group_entry" | "send_peer_message" | "read_group_log") {
    return execute_child_group_tool(&context, name, &prepared.arguments).await;
}
```

`execute_child_group_tool` upgrades `context.runner.manager_link`
(mirroring `execute_child_nested_spawn_with_provenance` `2146-2205`) and calls
the D3 manager methods with `from: context.id`. Routing the tools through
`prepare_child_tool` first keeps registry schema validation, `ApprovalBroker`
classification, frozen policy, and revocation checks exactly as they run for
`send_agent_message` — the dispatch only replaces the final execution step.
When the manager link is gone, return
`"Error: agent manager context is unavailable"` (same honesty as `tools.rs`).
When `from` has no group, the manager returns `NotGroupMember` and the tool
result is a Failure string ("post_group_entry is available only inside a
group", mirroring the graph-clarification gate `subagent.rs:1512-1520`).

Spawn args: `SpawnAgentArgs` (`registry.rs:1442-1466`) gains
`group_label: Option<String>` and `group_id: Option<String>` (parsed at both
hand-parse sites: the manager `spawn_agent` arm `subagent.rs:3192+` and nested
spawn `subagent.rs:2240+`, plumbed through `build_spawn_request` `3876`).
`SpawnAgentBatchArgs.tasks: Vec<SpawnAgentArgs>` inherits them automatically.

### D6. Feed channel and TUI

Manager side (mirror the activity bus):

- `AgentManagerInner.groups: HashMap<AgentGroupId, AgentGroup>` beside
  `records` (`subagent.rs:4154-4155`); `group_feed_tx:
  watch::Sender<Vec<AgentGroupWire>>` beside `activity_tx` (`4185`, `4263`).
- `publish_group_feed(inner, tx)` mirrors `publish_activity` (`6925-6974`):
  rebuild `Vec<AgentGroupWire>` (groups sorted by `created_at`), `send_replace`.
  Called after group creation and after every append
  (`post_group_entry`/`send_peer_message`) — the same call sites that already
  call `publish_activity`. **Sequencing note (2026-09-03):** M3/M7 must reuse
  the post-fix cheap publish path (per-record generation counter / skip
  unchanged rows; `VecDeque` event ring) landed by the
  inefficiency-remediation plan's publish-hot-path task, not mirror the
  pre-fix full-rebuild `publish_activity` cost envelope (which clones up to 64
  rows with 16 KiB `recent_output` each per publish).
- `subscribe_group_feed` mirrors `subscribe_activity` (`4567-4568`).

AppState + main loop (mirror `transcript_agent_summaries` handling):

- `AppState.agent_groups: Vec<AgentGroupWire>` and
  `agent_group_rx: Option<watch::Receiver<Vec<AgentGroupWire>>>`
  (`src/app.rs` beside `2532`/`2706`; `Vec::new()` at the AppState constructor
  `3332`).
- Poll beside the `agent_activity_rx` poll (`main.rs:11413-11423`):
  `has_changed()` -> `apply_group_feed_snapshot(&mut state, groups)` (upsert
  `state.agent_groups`, return changed) -> `save_current_session` on change
  (mirror the `31773-31789` trigger).
- Save/load bridges mirror `transcript_agent_summaries` at `main.rs:29347`,
  `30686`, `31006`.

TUI pattern chosen: **pinned `*_card_lines` card** (not transcript
`SelectableBlock`s). Justification: the design says "the user watches the shared
feed" — a watch surface, not an interactive transcript; `pin_card_lines`/
  `render_pin_card` (`render.rs:13181-13248`) is the established house pattern
for a live bounded panel in the bottom chunk (`render.rs:1000-1037`); it adds
zero input-state, zero focus keymaps, zero `input_tests.rs` churn, while
transcript blocks would drag in `TranscriptScrollState` (`transcript.rs:394`),
`SelectableKind` (`413-425`), and selection semantics for a requirement that
does not exist. History access is already covered (persisted log +
`read_group_log`); if the user later wants browsing, extend the
`AgentActivityFocusState`-style detail scroll as a separate follow-up.

Rendering (all pure sync — `src/tui/` blocking-call ban):

- `group_feed_card_lines(state, width, budget) -> Vec<Line<'static>>` +
  `group_feed_card_height(state, width) -> u16` + `render_group_feed_card`
  mirroring `pin_card_lines`/`pin_card_height`/`render_pin_card`.
- Shown in the pin-card bottom chunk ONLY when `pin_card_height(state, width)
  == 0` and a group has entries — approval/interaction cards keep priority
  (they are blocking interactions).
- Title: ` Group feed · {label} ` with ` (+N trimmed)` when
  `dropped_oldest > 0` and ` (integrity mismatch)` when flagged.
- Line format: `HH:MM:SS  M  Reviewer 3f2a1b0c → 9d8e7f6e  body…` — timestamp
  in the transcript header convention (`render.rs:6919`), kind letter
  `M/C/F/D`, role truncated to 16 chars (roster convention
  `render.rs:8226-8310`), `→ id8` when `audience` is set, body wrapped via
  `output_layout::wrap_cells` (`output_layout.rs:309`), total lines clamped by
  the height helper (3..=10).
- Latest entries last (tail of the log), `budget` lines — live watch.

### D7. Persistence

`SessionV2` (`session.rs:564` area) gains:

```rust
#[serde(default, skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_agent_groups")]
pub agent_groups: Vec<crate::agent::group::AgentGroupWire>,
```

`deserialize_agent_groups` is a tolerant custom deserializer in the style of
`deserialize_mechanistic_checkpoint` (`session.rs:598`):

- accept only `schema == "ca.agent-group.v1"` group records (others dropped
  with the session-load warning path, session itself still loads);
- enforce the entry cap on load (keep newest 128, fold overflow into
  `dropped_oldest`);
- truncate over-long bodies with the truncation marker;
- verify `entries_sha256`; on mismatch set `integrity_mismatch = true`
  (flagged, not silently trusted, never a silent start-over).

Mechanical `SessionV2` literal updates: `session.rs:652` (constructor),
`3273` (`convert_v1` -> empty), `4052` (`test_session`), plus every other
literal the compiler flags. Old session files load unchanged (`serde(default)`).

### D8. Invariants (do not violate)

1. `src/agent_graph.rs` byte-identical.
2. `send_delivered(…, from: None)` behavior identical to today; no existing
   check removed or relaxed anywhere.
3. Tool schema/execution-name/approval-classification triples stay aligned
   (`registry.rs:3527` test pattern).
4. Append-only: no entry mutation or deletion; trim only pops the oldest and
   counts `dropped_oldest`; `seq` never resets.
5. Authorship is data, not authority: entries carry provenance; nothing in the
   group path grants permission or bypasses approval.
6. Everything bounded: entries 128/group, groups 16, bodies 4 KiB, feed rows
   64, read page 64, peer queues at existing steer caps.
7. Host/model distinction preserved: contract and attribution headers are
   host-composed (`Instruction`/`GroupEntryAuthor`), never model-asserted.
8. No plain `//` comments in any touched file; `///`/`//!` only
   (`check-pyramid.py:202-212`, ceilings ratchet down).

## Milestones

Each milestone compiles and its focused test passes before the next starts.
Focused command shape: `python3 scripts/check-change.py --selector <test>`,
then `python3 scripts/check-pyramid.py` after every Rust milestone.

### M1 — Group data model (new module)

- Edits: `src/agent/group.rs` (new), `src/agent/mod.rs` (one line).
- Write the failing tests first (module does not exist -> focused compile
  fails), then implement: types from D1, `AgentGroup::append`/`wire`, caps,
  body rules reusing `crate::context::MIN_COMPACTION_SUMMARY_CHARS`,
  `GroupEntryKind::parse`.
- Tests (in `src/agent/group.rs` `#[cfg(test)]`):
  `group_log_roundtrip_cap_and_seq` (serde roundtrip; 129 appends keep newest
  128, `dropped_oldest == 1`, `seq` strictly increasing and trim-proof),
  `group_entry_body_validation_matches_degenerate_rule` (Claim < 16 chars
  rejected; Message "ok" accepted; 5000-char body truncates with marker).
- Observable: tests pass; `cargo` compiles with the module unused elsewhere.

### M2 — Session persistence

- Edits: `src/session.rs` (field, `deserialize_agent_groups`, literals,
  tests), `src/app.rs` (`agent_groups`, `agent_group_rx`, constructor),
  `src/main.rs` (save/load/snapshot bridges at `29347`/`30686`/`31006`).
- Tests (`src/session.rs`):
  `session_v2_agent_groups_roundtrip_and_default` (save->load roundtrip; JSON
  without the field loads with empty vec),
  `session_v2_agent_groups_corrupt_digest_is_flagged_not_dropped` (tampered
  body -> `integrity_mismatch == true`, entries still present).
- Observable: old fixture sessions still load; new field roundtrips.

### M3 — Manager groups + spawn plumbing

- Edits: `src/agent/subagent.rs` (`AgentSpawnRequest.group_id/group_label`,
  `AgentSnapshot.group_id`, `insert_agent_record`, nested-spawn inheritance at
  `2265`, mechanical `None`s at every literal, `AgentManagerInner.groups`,
  `group_feed_tx`/`subscribe_group_feed`/`publish_group_feed`,
  `AgentManagerError::{NotGroupMember, UnknownGroup, GroupLimit}`),
  plus mechanical `None`s in `plan_workflow_runtime.rs`,
  `proactive_delegation.rs`, `automatic_review.rs`, `main.rs`, tests.
- Test (`src/agent/subagent.rs`):
  `spawn_with_group_label_creates_group_and_nested_spawn_inherits`
  (drives `execute_manager_tool`/manager spawn like `subagent.rs:12392-12437`;
  asserts snapshot `group_id`, group record label, nested spawn inherits;
  17th group fails with `GroupLimit`).
- Observable: grouped spawn works; ungrouped spawn unchanged.

### M4 — Peer routing + manager group methods

- Edits: `src/agent/subagent.rs` (`send_delivered` `from` gate + mechanical
  `None`s at `6617`/`3505`/tests; `post_group_entry`/`send_peer_message`/
  `read_group_log` methods with attribution header + `full_span` source).
- Tests (`src/agent/subagent.rs`):
  `send_delivered_peer_scope_requires_shared_group_and_keeps_steer_path`
  (`from: None` still delivers and rejects terminal/oversize exactly as today;
  `from: Some` cross-group -> `NotGroupMember`; same-group -> delivered with
  `[peer · …]` header and logged entry; terminal peer -> entry logged,
  delivery error names the log),
  `group_log_entry_attribution_carries_author_and_source` (author snapshot,
  `audience`, `source` receipt string).
- Observable: user steering path byte-identical; peer path gated and
  attributed.

### M5 — Tool surface + child dispatch

- Edits: `src/agent/registry.rs` (args structs, 3 `spec!` rows,
  `ToolHandler::{PostGroupEntry, SendPeerMessage, ReadGroupLog}`),
  `src/privacy/tool_contract.rs` (3 arms -> `Self::Local`),
  `src/agent/tools.rs` (`execute_builtin` arm),
  `src/agent/subagent.rs` (`execute_child_group_tool` +
  `execute_child_tool_with_formatting` branch),
  `src/agent/registry.rs`/`subagent.rs` (`SpawnAgentArgs.group_label/group_id`
  + both parse sites + `build_spawn_request`).
- Tests: `group_tools_mutation_classes_match_send_agent_message`
  (`src/agent/registry.rs`; asserts Mutating/Mutating/ReadOnly, `[Subagent]`,
  Subagent-only profiles, `ToolPrivacy::Local` — the `registry.rs:3527`
  pattern),
  `child_group_tool_dispatch_posts_and_messages_peer`
  (`src/agent/subagent.rs`; drives `execute_child_tool` like `13018-13102`
  with a populated `manager_link`; posts an entry, messages a peer, reads the
  log; ungranted/out-of-group failures are exact strings).
- Observable: a child with the grants can share and chat; approval flow for
  these tools runs through `prepare_child_tool` unchanged.

### M6 — Reader contract

- Edits: `src/host_instructions.rs` (`GroupReaderContract` variant + text),
  `src/agent/subagent.rs` (`initial_child_messages` gate after
  `Instruction::Child`).
- Test (`src/agent/subagent.rs`):
  `group_reader_contract_injected_only_for_group_children`
  (`initial_child_messages` with `group_id` contains the verbatim
  "Never promote a hypothesis or uncertainty to a fact; keep it under
  Hypotheses or Open Issues with its uncertainty explicit." and the header
  format description; without `group_id` the contract is absent; `Child`
  instruction still present).
- Observable: group children see the contract; others unchanged.

### M7 — TUI feed card

- Edits: `src/tui/render.rs` (`group_feed_card_lines`,
  `group_feed_card_height`, `render_group_feed_card`, bottom-chunk gating when
  `pin_card_height == 0`), `src/main.rs` poll/apply beside `11413`/`31744`,
  `src/tui/render_tests.rs`.
- Tests (`src/tui/render_tests.rs`):
  `group_feed_card_snapshots` (named insta snapshots with `wide_narrow(wide,
  narrow)`: empty feed renders nothing; feed with 3 entries renders attributed
  lines; `(+N trimmed)` suffix; approval card present -> feed card hidden).
- Observable: `render_to_text` output matches snapshots; no input-map changes.

### M8 — Acceptance + completion gates

- Test (`src/agent/subagent.rs`): `group_chat_share_acceptance` — two children
  in one group (spawn via `execute_manager_tool` with `group_label`): A posts a
  claim and a finding, B posts a decision contradicting the claim (higher
  `seq`), A messages B (`[peer · …]` header received, entry `audience` set),
  `read_group_log` returns both entries ordered by `seq`, feed snapshot matches,
  `SessionV2` roundtrip preserves the log and flags nothing.
- Then: `python3 scripts/check-pyramid.py` clean; focused selectors for all new
  tests plus regression selectors `inline_agent_activity_collapsed_and_focused_snapshots`,
  `asynchronous_agents_snapshots`,
  `focused_agent_message_and_approval_actions_are_exact`; one release build via
  `python3 scripts/check-change.py --release`, then the standing post-task
  install `bash tools/bug257_install.sh` on that artifact (AGENTS.md).
- Observable: all acceptance criteria below pass with recorded command output.

## Acceptance Criteria

1. Two grouped children exchange one attributed peer message each; the
   receiving provider-bound message starts with the `[peer · …]` header and the
   log entry records author/role/audience. (Test:
   `group_chat_share_acceptance`, `send_delivered_peer_scope_requires_shared_group_and_keeps_steer_path`.)
2. A cross-group or ungrouped peer send fails with `NotGroupMember`; the
   existing user-steer path (`from: None`) is behaviorally unchanged
   (same test + existing steer tests green).
3. The shared log is append-only, bounded at 128 entries with `dropped_oldest`
   accounting, `seq` monotonic across trim (`group_log_roundtrip_cap_and_seq`).
4. The group log survives session save/load; tampered entries are flagged
   `integrity_mismatch`, not dropped or silently trusted
   (`session_v2_agent_groups_corrupt_digest_is_flagged_not_dropped`).
5. Group children receive the reader contract with the verbatim checkpoint
   sentence; non-group children do not
   (`group_reader_contract_injected_only_for_group_children`).
6. The three tools carry Mutating/Mutating/ReadOnly classes matching
   `send_agent_message`/`list_agents`, and `ToolPrivacy::Local`
   (`group_tools_mutation_classes_match_send_agent_message`).
7. The TUI shows the attributed feed card when a group has entries and no
   approval/interaction card is up (`group_feed_card_snapshots`).
8. `src/agent_graph.rs` has zero diff; `python3 scripts/check-pyramid.py`
   reports no violations.

## Validation

Focused (per milestone):
`python3 scripts/check-change.py --selector <milestone test>` and
`python3 scripts/check-pyramid.py`.

Completion:
focused selectors for all new tests plus the regression selectors in M8,
`python3 scripts/check-pyramid.py`, then one `python3
scripts/check-change.py --release` run and `bash tools/bug257_install.sh` on
that artifact (standing post-task authorization; recovery copy + readback per
`docs/VERIFICATION.md`).

Manual/visual: launch the TUI, spawn two grouped children, watch the feed card
update live (second update visibly replaces the first), reload the session and
confirm the feed persists.

Blocked checks (record, do not guess): any live-provider run requiring
credentials if none are available; the full `./scripts/verify.sh` matrix is not
required for this scope (no shared protocol/approval semantics change) — run it
only if the implementing session widens scope.

## Progress

- [x] M1 group data model + tests
- [x] M2 session persistence + tests
- [x] M3 manager groups + spawn plumbing + test
- [x] M4 peer routing + manager methods + tests
- [x] M5 tool surface + child dispatch + tests
- [x] M6 reader contract + test
- [x] M7 TUI feed card + tests
- [x] M8 acceptance tests, pyramid, format, and a separate release build. Install is blocked on this Linux host (`tools/bug257_install.sh` requires macOS `codesign` and an installed `ca`). Workspace Clippy `-D warnings` still fails on pre-existing Linux casts in `ca-automation` and dead code in `src/worktree.rs`.

## Decisions

- Group identity is an explicit `AgentGroupId(Uuid)` newtype on
  `AgentSpawnRequest.group_id`, membership inherited by nested spawn —
  Evidence: the settled design ("hangs off the existing spawn tree") and the
  nested-spawn copy site `subagent.rs:2265-2298`. Consequence: no membership
  list to maintain; no tree walk.
- The group-membership check lives inside `send_delivered` behind a new
  `from: Option<AgentId>` parameter — Evidence: `send_delivered` is the single
  delivery seam (`6619-6673`) and today performs no ownership check; the
  requirement is to ADD a check, remove nothing. Consequence: two mechanical
  `None` call-site updates; every future group-scoped path must name its sender.
- Peer delivery keeps `role: "user"` with a host-composed attribution header —
  Evidence: `ChatMessage.role` is provider wire (`client.rs:172`);
  `drain_child_steering` only emits `"user"` (`2502-2538`). Consequence:
  every provider works; receivers see the author in-band; the structured
  receipt rides `RetrievedSpan.source`.
- TUI is a pinned card, not transcript SelectableBlocks — Evidence: "the user
  watches the shared feed" (watch, not navigate); `render_pin_card` house
  pattern (`render.rs:13181-13248`). Consequence: zero input-state diff;
  history via persistence + `read_group_log`.
- Tools are Subagent-profile only and route through `prepare_child_tool` before
  manager dispatch — Evidence: children cannot run manager tools generically
  (`tools.rs:2392-2395`); `prepare_child_tool` owns approval
  (`2572-2632`). Consequence: approval checks are reused, not bypassed; root
  participation is a later additive profile row if ever needed.
- `group_label` + `group_id` on `SpawnAgentArgs` (create/join), inherited
  `group_id` on nested spawn — Evidence: `SpawnAgentArgs` optional-field style
  (`registry.rs:1442-1466`). Consequence: no separate group-create tool.
- Logged body cap 4 KiB (peer steer text keeps `MAX_STEER_CHARS`) with
  per-group ring 128 and `dropped_oldest` — Evidence: repo 64/128 conventions
  (`push_event` 128, `publish_activity` 64, handoff ledger 64).
  Consequence: worst-case session growth is bounded (~8 MiB pathological,
  KB-scale in practice) and trim is visible, never silent.
- Reader contract rides `Instruction::GroupReaderContract` — Evidence:
  host-instruction provenance machinery (`host_instructions.rs:6-73`).
  Consequence: contract is host-authored and spans are recorded for free.

## Surprises and Discoveries

- `ToolPrivacy::for_handler` is an exhaustive match with no wildcard
  (`src/privacy/tool_contract.rs:16-118`) — a new `ToolHandler` variant will
  not compile until it picks a contract. Recorded so M5 is not surprised.
- The comment ceiling counts plain `//` in NEW files too (the baseline has no
  entry for a new path, so any count violates "ceilings only move down");
  `///`/`//!` are excluded (`check-pyramid.py:202-212`). The whole diff must
  use doc comments only.
- Manager tools fail in child contexts with
  "Error: agent manager context is unavailable" (`tools.rs:2392-2395`); the
  working child->manager precedent is the `manager_link` special case, not
  generic forwarding.
- The session type is `SessionV4`, with `type SessionV2 = SessionV4`. The
  group log is an additive `SessionV4.agent_groups` field. `publish_group_feed`
  skips `send_replace` when every group's revision is unchanged.
- `spawn_agent` mints `AgentGroupId` from `group_label` when `group_id` is
  absent. Direct `AgentManager::spawn` still requires `group_id`; the label is
  used only when that record is first created.
- Grouped children receive `post_group_entry`, `send_peer_message`, and
  `read_group_log` on their grant list after spawn validation. Those names are
  not in `available_subagent_tools`, so a model that lists them in `tools`
  still fails the existing non-agent grant check. The host adds them when the
  spawn already carries a group.
- On Linux, `cargo clippy --bin ca -- -D warnings` fails in pre-existing
  `ca-automation` casts and `src/worktree.rs` dead code before it reports
  anything in this change. `tools/bug257_install.sh` needs macOS `codesign`
  and an already installed `ca`.

## Recovery and Rollback

Idempotence: every milestone is additive code + tests; reruns are safe. Do not
run `python3 scripts/check-pyramid.py --update` unless a comment count
deliberately drops (it ratchets ceilings down only). Do not rebuild artifacts
listed in an install receipt.

Recovery: the change touches only the allowed files; return to a known state
with `git checkout -- <files>` / `git restore` (no destructive git, no history
rewrites). Session files are additive-tolerant: a rolled-back binary ignores
the `agent_groups` field it does not know (it is an unknown field only to older
code paths that tolerate extras — `SessionV2` load uses serde defaults; an old
binary built before this field fails `deny_unknown_fields`-free structs? —
`SessionV2` does not use `deny_unknown_fields`, so old binaries ignore the
field). Runtime application state is disposable per AGENTS.md.

## Completion Record

Changed files: `src/agent/group.rs` (new), `src/agent/mod.rs`, `src/agent/subagent.rs`, `src/agent/registry.rs`, `src/agent/tools.rs`, `src/agent/lifecycle.rs`, `src/privacy/tool_contract.rs`, `src/host_instructions.rs`, `src/session.rs`, `src/app.rs`, `src/main.rs`, `src/tui/render.rs`, `src/tui/render_tests.rs`, `src/tui/snapshots/ca__tui__render_tests__group_feed_card_snapshots.snap` (new), `src/automatic_review.rs`, `src/plan_workflow_runtime.rs`, `src/proactive_delegation.rs`, `NEXT_STEPS.md`, this plan. `src/agent_graph.rs` has no diff.

Commands and results:
- The two failures from the first test run are fixed. `read_group_log` accepts an empty object because every argument is optional, and the feed snapshot is now `src/tui/snapshots/ca__tui__render_tests__group_feed_card_snapshots.snap`.
- `python3 scripts/check-change.py --release` with the new selectors plus `inline_agent_activity_collapsed_and_focused_snapshots`, `asynchronous_agents_snapshots`, and `focused_agent_message_and_approval_actions_are_exact`: pyramid passed, focused tests passed, format passed. Lint failed on pre-existing Linux Clippy diagnostics in `crates/ca-automation` (`unnecessary_cast`, `useless_conversion`, `manual_range_contains`, unused `isolation_profile`) before the script reached its release stage. Receipt: `scratch/check-change/runs/20261212T151606Z-16650/report.json` (10:16–10:23 AM ET).
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` also stops on pre-existing `src/worktree.rs` dead code and Linux `u32::from` casts in `src/role_run.rs` and `src/workspace_materialization.rs`. None of those diagnostics are in the group-log diff.
- `cargo build --release --bin ca --all-features` finished. Candidate `target/release/ca` is `ca 0.1.225`, SHA-256 `34d1c9c321252f21579f1532d7d4e945a7e4c00d2611314bd520e2f07c76220e`.
- `bash tools/bug257_install.sh` was not run. The script calls macOS `codesign` and `stat -f`, and this host has no installed `ca` to replace.
- `./scripts/verify.sh` was not run. The same Clippy gate fails first on this Linux host, and `CONTINUITY.md` already records a large pre-existing `test-default` failure set. This change does not clear that matrix.

Artifacts: release binary SHA-256 above. Focused receipt `scratch/check-change/runs/20261212T151606Z-16650/report.json`.

Remaining risks: a resumed session shows the saved log until the next live group publish; that publish upserts by group id and does not reload historical groups into the manager. Peer delivery still uses provider role `user` with the host-written `[peer · …]` header. Linux workspace Clippy remains red for reasons outside this plan.

Harness updates: `NEXT_STEPS.md` AGT-272 status, this plan's progress and discoveries. `CONTINUITY.md` records the focused receipt and the blocked install.

