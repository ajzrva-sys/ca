# TUI-composer-image-preview — Unsent image frame

Status: COMPLETE
Owner/session: grok/composer-image-preview
Last updated: 2026-12-22

## Goal

While an image chip is still unsent, the transcript area shows one framed preview: a caption on the top border, the picture, and the file path. The composer keeps the `[Image #N]` chip.

## Non-Goals

- Drawing pictures in sent transcript history. Sent turns stay text chips.
- Persisting pixels or paths into the session.
- Changing the bytes the model receives. Those stay a normalized PNG.
- Restyling unrelated composer chips.
- Session, approval, or config changes.

## Evidence and Current Behavior

- Image chips are atomic composer elements labeled `[Image #N]`. Backspace deletes one chip and renumbers the rest.
- `ModelImage` stores only the normalized PNG, width, and height. Format, original byte length, and path live on `ImageChipSource`.
- Before this change the composer reserved one muted row, `#N · WxH · origin`, only while the caret was on a chip or an encode was in flight.
- `ratatui` in this repo is 0.29. `ratatui-image` 10 and newer require ratatui 0.30. The newest 9.x release that still depends on ratatui `^0.29` is 9.0.0. Its default features include `chafa-dyn`, which needs libchafa. This build disables defaults and enables `crossterm` only, so half-blocks work without that library.
- `Picker::from_query_stdio` waits up to two seconds. `NoCap`, `NoStdinResponse`, and `NoFontSize` become a half-blocks picker. The query has to run after the alternate screen is up and before the event thread reads stdin.
- `StatefulImage` defaults to `Resize::Fit`, which scales a picture down to the frame and does not scale it up.

## Scope

Allowed files:

- `Cargo.toml`, `Cargo.lock`
- `src/app.rs`
- `src/main.rs`
- `src/tui/composer.rs`, `src/tui/composer_history.rs`
- `src/tui/event.rs`, `src/tui/image_preview.rs`, `src/tui/mod.rs`
- `src/tui/input.rs`, `src/tui/input_tests.rs`
- `src/tui/render.rs`, `src/tui/render_tests.rs`
- `CONTINUITY.md`, `NEXT_STEPS.md`
- `docs/exec-plans/active/TUI-composer-image-preview.md`

Forbidden files/areas:

- `oracles/`, `reference/`, `ca-hrs-252/`, the nested `ca/` mirror
- Runtime config and session stores

Runtime state affected: none. The preview is process-local. Tests use in-memory `AppState`.

Interfaces and dependencies: `ratatui-image` 9.0.0 with `default-features = false` and `features = ["crossterm"]`. `ImageChipSource::File` now carries `path`, `format`, and `bytes`.

## Design and Invariants

- One preview. The caret on a chip, including the cell just after that chip, selects that image. At a shared boundary the earlier chip wins. Otherwise the latest attached image is shown, and the caption says `Image #N of M` when more than one image is attached. The cap stays `MAX_IMAGES_PER_REQUEST` (4).
- The frame is split from the top of the conversation rect. It is at least 7 rows and at most about half the conversation, and it always leaves at least 8 transcript rows. Below that, `frame_rows` is 0.
- A pane shorter than 24 rows keeps today's one-line hint and does not reserve picture rows in `input_height`. A taller pane drops that composer row. If the pane is tall enough but the conversation chunk is too short, the one-line hint is painted on the last conversation row.
- Pixels use the terminal graphics protocol when the startup query succeeds. Otherwise the picker stays on half-blocks. Text snapshots and `TestBackend` never contain OSC or DCS sequences. Tests assert the caption and the path, not the picture's glyphs.
- After Enter the preview leaves with the chips. Clipboard images have no path: the caption uses PNG, the normalized byte length, and the word `clipboard`, and the path line is omitted. File images keep the extension's format name, the original file length, the filename, and the full path.
- Byte size uses one decimal only when the rounded tenths digit is nonzero: `64205` is `62.7 KB`, `131072` is `128 KB`, `2 MiB` is `2 MB`, `512` is `512 B`.
- The protocol is cached by ordinal, pixel size, encoded length, and PNG pointer, and rebuilt when that identity changes. Resize still happens at render time.
- Decode failure skips the pixels and still draws the caption and path.
- An encode still in flight shows `Processing clipboard image…` and no frame.
- Pasted image bytes with no image chip do not open a frame, so the existing `composer_chips` snapshot stays put.

## Milestones

### M1 — Caption, source metadata, and layout math

- Richer `ImageChipSource`, caption helper, frame selection, and shared hint-row count.
- Expected: unit tests for `62.7 KB`, a single caption, and `Image #2 of 4`.

### M2 — Frame draw and startup query

- `place_composer_image`, half-blocks cache, and one stdio query after `Terminal::new` and before the event thread.
- Expected: a 100×30 render contains the caption above `[Image #1]` and the path, with no escape byte. An 80×12 render keeps the one-line hint and hides `Path:`.

## Acceptance Criteria

- An unsent file image on a 100×30 pane shows `Image #1 — PNG · 8×6 · 62.7 KB · <filename>`, `Path: <full path>`, and `[Image #1]`, with the caption above the chip.
- The rendered text contains no `\u{1b}`.
- An 80×12 pane shows `#1 · 8×6 · <filename>` and does not show `Path:` or the frame caption.
- A clipboard image omits the path line and names `clipboard`.
- A busy encode shows `Processing clipboard image…` and no frame.
- The caret on the first of two chips selects that chip. The caret past both selects `Image #2 of 2`.
- Undo after deleting a file chip restores path, format, and original byte count.
- The model payload is still the normalized PNG.

## Validation

Focused tests, then one release check:

- `composer_image_frame_follows_the_caret_and_falls_back_to_the_latest`
- `composer_image_preview_shows_caption_and_path_above_the_transcript`
- `short_terminal_keeps_the_one_line_image_hint`
- `clipboard_image_preview_omits_the_path`
- `busy_image_attachment_keeps_the_processing_hint`
- `composer_undo_restores_image_path_format_and_byte_count`
- `image_chip_backspace_removes_that_image_and_renumbers`
- `frame_rows_leave_a_transcript_and_collapse_when_short`
- `byte_size_matches_the_composer_caption`
- `caption_names_the_focused_image_and_counts_the_rest`
- `multiline_overflow_and_atomic_chip_snapshots`

Command: `python3 scripts/check-change.py` with those selectors and `--release`, then `bash tools/bug257_install.sh` on that artifact.

Manual: a live terminal pixel check is not part of the automated run. Do not claim it passed unless it was actually run.

## Progress

- [x] Dependency pin and chip metadata
- [x] Frame selection and draw
- [x] Focused tests (11 passed, including the existing chip snapshot)
- [x] Release check and install

## Decisions

- Decision: pin `ratatui-image` to `=9.0.0` with default features off and `crossterm` on.
  Evidence: 10.x requires ratatui 0.30. Default features pull `chafa-dyn`.
  Consequence: half-blocks work without libchafa. A graphics protocol is used only when the startup query returns one.

- Decision: trust the crate's tmux passthrough attempt. On query error or a non-tty, keep the half-blocks picker.
  Evidence: `from_query_stdio` already tries `allow-passthrough` and falls back for the documented query misses.
  Consequence: tmux is not forced onto half-blocks when the query succeeds.

- Decision: show one decimal only when the rounded tenths digit is nonzero.
  Evidence: the requested caption uses `62.7 KB`, and the same helper must also print `128 KB` and `2 MB`.
  Consequence: `64205` bytes renders as `62.7 KB`.

## Surprises and Discoveries

- `ImageChipSource` previously stored only a filename. The history hash now includes the path, format tag, and original byte count so undo can tell two files apart.
- A pane of 24 rows can still leave a conversation chunk shorter than 15 rows when cards are open. That case paints the one-line hint instead of overlapping the composer.

## Recovery and Rollback

Remove the `ratatui-image` dependency and the `image_preview` module, and restore `ImageChipSource::File { name }`. The installed binary is replaced only through `tools/bug257_install.sh`, which keeps a recovery copy. Running sessions are left alone.

## Completion Record

`python3 scripts/check-change.py --release` receipt `scratch/check-change/runs/20261223T013655Z-71250/report.json` passed pyramid, the 11 focused tests, format, lint, and the release build. `source_stable` is true. Release SHA-256 `cc6a160e7a3fb4570b5fe819c2e479cb6d60797eec57168ce47054e9cd650988`. `bash tools/bug257_install.sh` installed that artifact. Two readbacks matched. `ca --version` prints `ca 0.1.225`. Recovery of the previous binary: `/Users/aji/.local/bin/.ca-release-stage.Vf0msy/ca.recovery-ORC258-20261223T014333Z-1494798d01a4a53f66652e4e6f330863ae03e165e2eb6395c462b5270f6ac264`. Running sessions were not changed. `./scripts/verify.sh` was not run. A live terminal pixel check was not run.
