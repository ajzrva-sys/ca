# Feature map

Slash commands are listed in [`src/tui/FEATURE_MAP.md`](../../src/tui/FEATURE_MAP.md). Reach a command with `/<name>`.

## Key bindings

| Key | Action |
|---|---|
| Ctrl+Z | Suspend ca on Unix: restore the terminal, stop the process group, and redraw after continue. Pending approvals, running jobs, and the agent turn stay as they were. Windows shows a status hint and leaves the session running. |
