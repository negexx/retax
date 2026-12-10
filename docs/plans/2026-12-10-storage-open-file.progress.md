# Ledger: plan docs/plans/2026-12-10-storage-open-file.md
Issue: #19

Branch: `claude/slice10-open-file`, in a linked worktree. It starts from slice 9's branch and merges its later commits.
Step 1: implementer sonnet — unsafe code
Minor, step 1: the interface argument of a stop is tested only with the factory until step 2's file tests.
Step 1: complete (commits 8a6769a..ac6cfdd, check: cargo test -p retax-dstorage and -p retax --test dstorage -> pass)
