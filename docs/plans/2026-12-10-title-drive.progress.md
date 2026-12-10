# Ledger: plan docs/plans/2026-12-10-title-drive.md
Issue: #18

Branch: `claude/slice9-game-drive`, in a linked worktree. Slice 8 is merged, so the branch holds `origin/main`.
Step 1: implementer sonnet — unsafe code
Ruling: the `G:` prefix also covers `\\.\` and `\??\`, and either separator, not only `\\?\` — a write through those spellings would reach a real `G:` drive — a path of those forms that a title meant for the device now reads the program's folder.
Ruling: device names other than `NUL` are not refused (review of step 1 asked for it) — probed on Windows build 26300: they are ordinary files in the folder, and only `NUL` is a device, which the rule refuses — on a Windows where more names are devices, `GetFullPathNameW` turns them into `\\.\` forms, which the rule refuses too.
Minor, left: the test of the six-unit bound cannot see an over-read; `G:a` follows the current folder of a real `G:` drive.
ctx7, step 1: `GetFullPathNameW` looked up; no signature found, so it was read in the `windows-sys` 0.101.0 source.
Step 1: complete (commits 92c8186..b090331, check: cargo test -p retax-files -> pass)
Step 2: implementer sonnet — unsafe code
