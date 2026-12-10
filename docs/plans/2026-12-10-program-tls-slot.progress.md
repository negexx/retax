# Ledger: plan docs/plans/2026-12-10-program-tls-slot.md
Issue: #14

Ruling: the work stays on branch `claude/slice7-crash-1d01e1`, the linked worktree already in use — the execute skill uses an existing worktree — a different branch name than usual, nothing else.
Ruling: the plan's "run-child stays in retax.exe" and the name `retax_child.dll` stand — the user approved the plan that lists both — a later rename or removal.
Step 1: implementer sonnet — unsafe code (a no_std test program)
Ruling: Haiku subagents (implementer, reviewer) run at effort xhigh, not max, for this session — the user asked on 2026-12-10 — weaker results, caught by each step's check and review.
Step 1: complete (commits 045fbc4..97d59ee, check: cargo test -p retax --test host -> pass; review: no blockers or majors)
Step 1 minors: the test should use `run_title` (checks the program's folder and the temp folder), and the callback's length 9 should come from the text. Both go into step 5, which edits the same files. The sonnet override ran at effort high.
Step 2: ctx7 /rust-lang/rust, for `catch_unwind` and a panic leaving an `extern` function (it aborts, so the export catches it).
Step 2: complete (commits 5ab0c49..3d79349, check: cargo test -p retax after cargo clean -p retax -> pass; review: no blockers or majors)
Step 2 minors, folded into step 5: `tests/inspect.rs` should use `retax()`; `retax_child_main` should keep its `eprintln!` arms inside `catch_unwind`; `main.rs` should have `#![deny(unsafe_code)]`.
Step 3: implementer sonnet — unsafe code
