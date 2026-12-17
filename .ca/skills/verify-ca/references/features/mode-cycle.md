# Mode cycle

Shift+Tab cycles the session through Normal, Plan, Auto-review, and Always-approve.

## Sub-features

- Normal is the allowlist approval mode. The status label is `agent`.
- Plan mode sets the session to plan. The toast reads `Plan mode` and the status label is `plan`.
- Auto-review sets the auto-review approval mode. The toast reads `Auto-review`.
- Always-approve sets run-everything. The toast reads `Yolo` and the status label is `yolo`.

## How to get to it

Start from Normal. Press Shift+Tab once to reach Plan, again for Auto-review, again for Always-approve, and again to return to Normal. Each press replaces the status toast. The four toasts are `Plan mode`, `Auto-review`, `Yolo`, and `Normal`.

## Driving it with ca

The script is `scripts/mode-cycle.script`. `ca verify drive` runs it in an isolated in-process session against a marked temporary home. Pass a proof path outside that home. The script presses Shift+Tab and asserts each toast. `ca verify proof-check` confirms the transcript digest. `ca verify cleanup` deletes the home and leaves the proof.

## Gotchas

The default status line does not include the mode field. The driver inserts that field so the same frame can show `mode plan`. The script asserts the toast, not the status label. Always-approve's toast is `Yolo`. An open card swallows Shift+Tab; close it and drive again. The proof path must sit outside the disposable home, or the drive refuses to start. Doctor refuses a home that canonicalizes into `~/.config/ca` or `~/.local/share/ca`.
