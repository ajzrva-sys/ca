# Next recommendations for CA

This file is a recommendation. It is not `NEXT_STEPS.md`. verify-drive is
complete at M3. No edit gate and no visible stop were added. The host
command step is in ca 0.1.223. No oracle source was copied into `src/`.

Recorded against installed ca 0.1.225 on 2026-12-05. The three steps
below are installed. The mode-cycle fixture and the workflow-tree digest
stay outside this pass. `admit_outbound` stays `Ok(())`.
`privacy::Context::enabled()` and `filenames_enabled()` stay false.

## Already in place

Leave these in place.

- A child output chunk redraws the spinner on the 180 ms frame. Token events still draw immediately. `a_running_turn_does_not_redraw_on_every_tick`.
- The memory observer walks 64 messages and 8192 nodes per 50 ms tick.
- `publish_activity` skips `send_replace` when the rebuilt list compares equal, and `activity_publish_reuses_an_unchanged_row` shows an unchanged row is projected once. `apply_agent_activity_snapshot` invalidates the transcript only when a summary or the live list changes. The event ring is a `VecDeque` capped at 128.
- Reasoning replay is capped at 256 KiB per request. Runtime workers use a 32 MB stack.
- An exact session grant still hits `command_requires_deny`. `LD_PRELOAD=/tmp/x.so ls` is `Deny`. The privilege helper redacts its captured stream with `StreamingRedactor`. A protected workspace path is write-denied after the ordinary sandbox allows.
- The provider filter stays off. Requests send real paths and command text. The transcript has no filter status row.

## Steps

Do these in order. Stop when the step's done line is true. Each Rust step
uses one `python3 scripts/check-change.py` run, then
`bash tools/bug257_install.sh` on that same artifact.

### 1. Share unchanged activity rows

Done. The watch value and `live_agent_activity` hold `Arc<AgentActivitySnapshot>`. An unchanged row keeps its `Arc`. `activity_publish_reuses_an_unchanged_row` checks `Arc::ptr_eq`, including after a later publish that repeats the edited agent's output. Transcript invalidation follows a new row pointer. Focused check `scratch/check-change/runs/20261205T114254Z-87214/report.json` passed. It is not a full gate. Installed readback SHA-256 `b7c92f9cf43008a252d3c380497f72fda286b367cc8e5294db1a5db0c05fa2d9`. Recovery of the previous binary: `/Users/aji/.local/bin/.ca-release-stage.KF9N90/ca.recovery-ORC258-20261205T114919Z-169c33e96ba79026a1ca89adfed59699bb8121d1e63ae0fb3ed0227a8c1879a0`. Running sessions were not changed. `ca --version` reports `ca 0.1.225`.

### 2. Read changed undo files off the UI tick

Done. The 50 ms tick now calls `external_hunk_watches`, which copies paths and does not stat or read files. Metadata and changed-file reads run in `spawn_blocking`, and a later tick applies those bytes, including a missing file. Transcript display rows reuse a cached row while the live snapshot `Arc` is unchanged. The turn-start `refresh_external_hunks` stays synchronous. Focused check `scratch/check-change/runs/20261205T115751Z-89302/report.json` passed. It is not a full gate. Installed readback SHA-256 `3215f5a71350c090ab6133b799218242df59817b380b59c13ce4b41aa7998fd6`. Recovery of the previous binary: `/Users/aji/.local/bin/.ca-release-stage.Yfmgnu/ca.recovery-ORC258-20261205T120249Z-b7c92f9cf43008a252d3c380497f72fda286b367cc8e5294db1a5db0c05fa2d9`. Running sessions were not changed. `ca --version` reports `ca 0.1.225`.

### 3. Send the host envelope for a narrow-worker await

Done. `await_agent` under a current privacy context returns the host envelope from `project`. `model_text()` and `persistent_text()` are that envelope, including the spoof arm where `narrow_repair` is absent. `enabled()` and `filenames_enabled()` stay false. `admit_outbound` stays `Ok(())`. A spawn result with privacy off stays the plain `Spawned agent` line. A batch await stays on the `enabled()` gate. A bare alias token restores through `restore_text`, and `resolve_filename_path` uses that when filename mode is off. Focused check `scratch/check-change/runs/20261205T120851Z-90240/report.json` passed. It is not a full gate. Installed readback SHA-256 `6ab3365993d8b52c6af8081e738487256bdf2bd3e3d09026a10048b549711966`. Recovery of the previous binary: `/Users/aji/.local/bin/.ca-release-stage.D8A7Xo/ca.recovery-ORC258-20261205T121437Z-3215f5a71350c090ab6133b799218242df59817b380b59c13ce4b41aa7998fd6`. Running sessions were not changed. `ca --version` reports `ca 0.1.225`.

## Leave alone

- The mode-cycle page under `.ca/skills/verify-ca/` and the digest prefix in `ca__tui__render_tests__builtin_workflow_tree.snap`.
- The three `model_picker_native_codex_*.snap` files. They stay on the eight-model list.
- AGT-272 agent groups. Complete. The plan is in `docs/exec-plans/completed/`.
- MAIN-SPLIT. Stopped. Moving one function out of `src/main.rs` does not compile.
- AGT-271 live cheaper-quality claim. Separately authorized. No second executor.
- LRN-166 background learning. Deferred by the manual-learning decision.
- SEC-158. Held. The privilege helper and the deny floor stay as they are.
- LoopForge slice 2. The host command step is already in ca 0.1.223. verify-drive stays complete at M3.
- Copying Hermes, Grok, LoopForge, SoreQen, or Terminess source.
- FreeBSD provider config and the jail sandbox. `~/.config/ca` on that host is empty on purpose. The FreeBSD binary is 0.1.225 at `/home/aji/bin/ca`.
- Restoring the provider filter, project privacy, or the filter status row.
