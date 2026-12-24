# LIT-340 — Deterministic repair of malformed literal tool calls

Status: COMPLETE
Owner/session: cloud agent literal tool-call repair
Last updated: 2026-12-24

## Goal

When the model writes a tool call as literal text or a malformed frame, `ca` first tries a conservative deterministic repair that recovers a schema-valid call for a known advertised tool. A repaired call then follows the same permission and approval path as a native tool call. Ambiguous or invalid frames keep the existing failure or retry path.

## Non-Goals

- No second executor, no self-improvement runtime, and no change to the default session model.
- No invented arguments, default filling, or execution of fenced examples.
- No approval bypass, including AutoReview or RunEverything changes.
- No copy of Ling-Harness, oracle, or `reference/` source.
- Ling-Harness is idea-only: recover a complete literal frame before spending a model retry.

## Evidence and Current Behavior

- `src/prose_recovery.rs` retries repeated prose once and does not parse tool frames.
- `src/agent/stream_anomaly.rs` fails a finished text turn with `SuspectedToolEnvelope` when unfenced JSON/XML names an advertised tool. RES-220 required that failure and forbade executing prose.
- `src/agent/dsml.rs` converts DeepSeek DSML only when that format is selected. Other routes fail closed on the same wrapper.
- `src/agent/stream.rs` `normalized_tool_arguments` keeps one closed JSON object when the suffix is commentary or an exact duplicate. Truncated or otherwise invalid JSON stays `UnresolvedToolCall`.
- Headless, TUI, and subagent dispatch already send native calls through `ApprovalBroker` / `permission::evaluate`.
- Inferred: a complete literal `read_file` object with a real `path` currently never becomes a tool call.

## Scope

Allowed files:
- `src/prose_recovery.rs`
- `src/agent/literal_repair.rs` (new)
- `src/agent/mod.rs`, `src/agent/client.rs`, `src/agent/dsml.rs`, `src/agent/client_tests.rs`
- `src/headless.rs`, `src/main.rs`, `src/agent/subagent.rs`
- `tests/cli.rs`
- `docs/exec-plans/active/LIT-340-literal-tool-call-repair.md`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `ARCHITECTURE.md`, `TESTING.md`, `docs/.INDEX.md`

Forbidden files/areas:
- `oracles/`, `reference/`, `ca-hrs-252/`
- permission, sandbox, and session-format schemas
- user runtime config and installed binaries

Runtime state affected:
- Process-only repair of the current provider turn. Session files stay on the existing save path.

Interfaces and dependencies:
- Advertised `ToolDef` names and JSON schemas from the current request.
- Builtin `ToolRegistry::validate` when the name is a builtin.
- Existing approval and dispatch after a call is accepted.

## Design and Invariants

1. Repair runs only when the turn has no native tool events, or when a native call's arguments are not one JSON object.
2. Accept a repaired call only when exactly one advertised tool matches and the recovered arguments validate against that tool's schema. Missing required fields stay rejected.
3. JSON repair may close a truncated object or array, drop a trailing comma, or keep the first complete object already allowed by `normalized_tool_arguments`. It must not close an open string or invent keys or values.
4. Literal frames accepted: JSON tool objects and arrays, OpenAI-style `tool_calls` wrappers, `<tool_call>` / `<function_call>` / `<invoke>` tags, Hermes `arg_key`/`arg_value` bodies, and DSML wrappers on routes that do not already normalize DSML.
5. Fenced examples and ordinary prose stay text.
6. Two different tools, two conflicting argument objects, an unknown name, or a schema miss leave the turn unrepaired.
7. A repaired call uses id prefix `call_repaired_` and the host records `Repaired a malformed tool call`.
8. Dispatch, permission, and approval stay on the existing path.

## Milestones

### M1 — Characterization
- Record current `SuspectedToolEnvelope` and truncated-argument failures.
- Expected: existing tests still describe the pre-repair fail-closed envelope.

### M2 — Conservative repair
- Add parser, schema gate, stream normalizer, and post-assembly fallback for FakeBackend paths.
- Expected: a complete literal `read_file` with `path` becomes a native call; a missing `path` does not.

### M3 — Approval and visibility
- Repaired `write_file` without `--yolo` still exits approval-required and does not write.
- Status or stderr names the repair.

### M4 — Validation
- Focused tests, format, and the repository completion checks that can run on this host.

## Acceptance Criteria

- `literal_json_read_file_repairs_when_schema_matches` recovers the call.
- `literal_repair_rejects_missing_required_argument_and_unknown_tool` returns no call.
- `literal_repair_rejects_two_conflicting_tools` returns no call.
- `truncated_object_brace_repairs_and_open_string_does_not`.
- `repaired_write_file_still_requires_headless_approval`.
- Existing fenced-example and native-tool tests still pass.
- Unrepairable advertised envelopes still fail as `SuspectedToolEnvelope`.

## Validation

Focused:
- `python3 scripts/check-change.py --selector literal_repair --selector prose_recovery --selector suspected_tool --selector advertised_json_and_xml --selector repaired_write_file`

Completion:
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings` if the host can lint this tree

Manual/visual:
- Not run unless a live TUI session is available.

Blocked checks:
- Record any host Clippy, pyramid, codesign, or install failure without claiming it passed.

## Progress

- [x] Current envelope, DSML, and argument-normalization behavior recorded.
- [x] Conservative repair implemented.
- [x] Approval and visibility covered.
- [x] Focused validation recorded.

## Decisions

- Decision: Repair in the provider stream before the anomaly guard, and again after assembly for backends that skip that stream.
  Evidence: `StreamAnomalyGuard` currently fails the turn before TUI or headless dispatch. Headless tests inject events through `FakeBackend`.
  Consequence: Production streams never execute unrepaired envelopes; FakeBackend tests can still exercise approval.

- Decision: Accept only advertised names whose recovered arguments validate.
  Evidence: the user required a known tool, schema validation, and no invented arguments. Ling-Harness rebuilds unknown names; this tree does not.
  Consequence: unknown or incomplete frames keep the existing failure path.

## Surprises and Discoveries

- RES-220 deliberately refused to execute suspected envelopes. This task changes that only for unambiguous, schema-valid repairs.
- Generic DSML currently errors inside `DsmlStreamNormalizer` before the anomaly guard. Unrepairable DSML must still fail closed.

## Recovery and Rollback

Idempotence: repair is a pure function of the finished turn text, native calls, and advertised schemas.
Recovery: revert the LIT-340 commit. No session or config migration is involved.

## Completion Record

Changed files: `src/prose_recovery.rs`, `src/agent/literal_repair.rs`, `src/agent/mod.rs`, `src/agent/client.rs`, `src/agent/client_tests.rs`, `src/agent/dsml.rs`, `src/agent/subagent.rs`, `src/headless.rs`, `src/main.rs`, `tests/cli.rs`, harness docs.

Commands and results:
- Focused `ca` tests named in CONTINUITY passed.
- CLI `repaired_literal_write_file_still_requires_approval` and `invalid_literal_tool_call_does_not_execute` passed.
- `cargo fmt --all -- --check` passed.
- `python3 scripts/check-pyramid.py` failed on pre-existing comment ceilings.
- Clippy failed on pre-existing `crates/ca-automation` findings.
- `./scripts/verify.sh` was not run.

Artifacts: none.
Remaining risks: conservative parsers leave unusual frames unrepaired; live TUI repair visibility was not manually checked.
Harness updates: CONTINUITY, NEXT_STEPS, ARCHITECTURE, TESTING, INDEX.
