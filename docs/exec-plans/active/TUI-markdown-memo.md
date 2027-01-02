# TUI-markdown-memo — Memoize unchanged transcript markdown

Status: ACTIVE
Owner/session: cursor/tui-markdown-memo-62aa
Last updated: 2027-01-02

## Goal

Warm TUI frames reuse rendered markdown for unchanged transcript messages, so `conversation_content` does not re-highlight and wrap the same bodies on every rebuild.

## Non-Goals

- No change to approvals, `src/permission.rs`, sandbox, or `evaluate_harness`.
- No rewrite of PR #128 pinned-prompt placement. Bind the existing markdown memo inside `conversation_content` so a later pinned-prompt cache can sit on top.
- No change to plan-reader markdown, which is outside the transcript cache.
- Do not touch PR #124 or the other open PRs listed for this task.

## Evidence and Current Behavior

- `src/tui/transcript_cache.rs` already stores a `MarkdownMemo` keyed by content hash, width, line numbers, syntax, theme, and prose width. Layout builds call `with_memo`. `conversation_content` callers such as search, privacy copy, and the pre-#128 pinned prompt do not.
- On `daa47b3`, `conversation_content_reuses_markdown_for_unchanged_messages` failed because the memo stayed empty after a direct `conversation_content` call.
- Baseline debug timing on that tree, 160 messages at width 200: first `conversation_content` 78405 µs, warm median 40514 µs.
- Messages have no separate id. Annotations already key by `timestamp`. Streaming replies live in `AppState.streaming` and grow each frame.
- Snapshot workers copy `AppState` without the live `TranscriptCache`. Layout builds keep the original memo in `ACTIVE_MEMO`.

## Scope

Allowed files:
- `src/tui/transcript_cache.rs`
- `src/tui/render.rs`
- `src/cache_memory.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`
- this plan

Forbidden files/areas:
- `src/permission.rs`, sandbox code, `crates/ca-automation/src/self_improvement/harness.rs`
- `oracles/`, `reference/`, `ca-hrs-252/`
- PR #124 privacy branch

Runtime state affected:
- Process-only markdown memo on `TranscriptCache`. Session files and model requests stay unchanged.

Interfaces and dependencies:
- Existing `MarkdownMemo`, `PAYLOAD_BUDGET`, and `cache_memory` tickets
- `palette()` / `no_color_enabled()`

## Design and Invariants

1. `conversation_content` binds the live transcript memo when no memo is already active. A worker that already called `with_memo` keeps the original cache.
2. Cache key includes content hash, width, line numbers, syntax, theme, prose width, message timestamp, role, body/thinking kind, collapsed state, and `NO_COLOR`.
3. Streaming markdown is not inserted. A later token must render the new text.
4. A content change for the same timestamp/role/kind drops previous hashes for that slot. Width and theme variants of the current content stay until LRU eviction.
5. Memo bytes stay within `PAYLOAD_BUDGET`.
6. Rendered transcript text stays the same. Snapshot checks use `tui::render` with `NO_COLOR` unset and `NO_COLOR=1`.

## Milestones

### M1 — characterization
- Failing reuse test and baseline timing on `daa47b3`.

### M2 — memo bind and key
- Bind memo in `conversation_content`, extend the key, skip streaming inserts, add focused tests.

### M3 — merge latest main and validate
- Merge `origin/main` after the sequential PR landings, rebuild on #128 if it is present, rerun the required checks, open the PR.

## Acceptance Criteria

- Unchanged messages hit the memo on the next `conversation_content` call.
- Content, width, theme, `NO_COLOR`, and thinking expansion miss and redraw.
- Streaming content is uncached and shows the latest text.
- Memo bytes stay within budget.
- `tui::render` snapshots stay byte-identical with `NO_COLOR` unset and `=1`.

## Validation

Focused:
- `cargo test --locked --offline --bin ca conversation_content_`
- `cargo test --locked --offline --bin ca tui::render` with `NO_COLOR` unset and `=1`

Completion:
- `cargo build --locked --offline --bin ca`
- `cargo fmt --all -- --check`
- `python3 scripts/check-pyramid.py`
- `cargo clippy --locked --offline --bin ca --no-deps -- -D warnings`
- `cargo test --locked --offline --bin ca`

Manual/visual:
- Not run unless a live TUI session is available.

Blocked checks:
- Post-task install needs `codesign` and an installed `ca`.

## Progress

- [x] Confirmed main does not memoize direct `conversation_content` markdown.
- [x] Recorded baseline timing.
- [x] Focused tests pass after the memo bind.
- [x] Merge latest main and rerun checks.
- [ ] Open the PR.

## Decisions

- Decision: bind the memo inside `conversation_content` instead of rewriting `pinned_prompt_text`.
  Evidence: PR #128 moves pinned placement onto `TranscriptCache` and still rebuilds content on a miss.
  Consequence: this change stays small in the files #128 and #123 touch.

- Decision: leave streaming markdown uncached.
  Evidence: the streaming tail changes every frame.
  Consequence: completed messages still hit; the live tail always renders current text.

## Surprises and Discoveries

- Layout builds already memoized markdown. Direct `conversation_content` callers did not, which is why the reuse test failed on main.
- `cache_memory::reserve` uses `try_lock` and returns `None` on contention. Parallel tests then skipped storing transcript layout blocks. Transcript layout and markdown memo inserts now wait for that lock.

## Recovery and Rollback

Idempotence: the memo is process-only and rebuilds from message text.
Recovery: revert this branch. No session or config migration.

## Completion Record

Changed files: `src/tui/transcript_cache.rs`, `src/tui/render.rs`, `src/cache_memory.rs`, harness docs.
Commands and results: after merging `origin/main` at `ea5d52d`, required checks passed. `tui::render` 415 passed, 0 failed, 1 ignored with `NO_COLOR` unset and `=1`. `cargo test --locked --offline --bin ca` 5174 passed, 0 failed, 44 ignored. Warm `conversation_content` median was 11157 µs versus 40514 µs on `daa47b3` before the memo.
Artifacts (receipt paths, logs): debug timing lines from `conversation_content_long_transcript_markdown_timing`.
Remaining risks: PR #128 may still land and rebuild pinned-prompt content on a miss; streaming tails still re-render every frame.
Harness updates: `CONTINUITY.md`, `NEXT_STEPS.md`, `TESTING.md`, `docs/.INDEX.md`.
