# Ledger: plan docs/plans/2026-12-09-sibling-dlls.md
Issue: #5
Ruling: steps run one at a time on this worktree (they share tests/common and the loader crate, so no parallel worktrees) — the plan allows parallel steps only without shared files — a little slower.
Plan approved by the owner on 2026-12-09 after the spec; plan status line updated in the same commit as this ledger.
