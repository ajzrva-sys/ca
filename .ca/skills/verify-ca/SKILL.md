---
name: verify-ca
description: Drive an isolated in-process ca through one feature script and leave a proof that cleanup does not delete.
---

# verify-ca

Use this skill to prove a feature can be driven again. The driver is in-process. It does not spawn the installed binary, and it does not read or write the user config or share trees.

1. Pick a feature page under `references/features/`.
2. Run the matching file under `scripts/` with `ca verify drive` against a fresh home and a proof path outside that home.
3. Check the proof with `ca verify proof-check`. Cleanup may delete the home. The proof file must still be readable.

The first feature is the mode cycle. Shift+Tab walks Normal, Plan, Auto-review, and Always-approve. The Always-approve toast reads `Yolo`.
