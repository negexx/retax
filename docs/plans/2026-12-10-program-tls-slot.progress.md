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
Ruling: `check_slot_zero` refuses a host whose zero fill is not 0 — the host retax writes folds the fill into the data, so every byte read is then data Windows copied — a host with a fill would be refused, and retax writes none.
Ruling: the program's address is reserved before the stub block and the DLLs — retax's own allocations cannot then take it — none known.
Step 3: review found two majors (untested refusals; untested success path); the fix goes to a Haiku implementer.
Step 3: complete (commits 22fa031..2508003, check: cargo test -p retax-loader and workspace clippy -> pass; review: no blockers, both majors answered)
Step 3 M2 deferred to step 5: no test process can pass the slot-0 comparison, because a Rust program's own per-thread data changes as it runs. The host runs no code that uses slot 0. Step 5 proves the success branch end to end under `retax run`, and its implementer must break the branch once to see that test fail.
Step 4: complete (commits fc395fe..8c64e78, check: loader tests, system_dlls, clippy -> pass; review: no blockers or majors)
Step 4 minors: `host_exe` should refuse a path with a NUL and its limit message should say UTF-16 units (into step 5); a DLL path over MAX_PATH may fail to load (note in ADR 0008); a relative path is reported as "per-thread data: ..." (accepted, the command never passes one); ctx7 /microsoft/windows-rs gave no load-flag values, which a test pins.
Step 5: implementer sonnet — unsafe code (the slot_zero test program)
