# Ledger: plan docs/plans/2026-12-10-storage-factory.md

Issue: #16

Ruling: work stays on branch `claude/slice8-dstorage` in the session's worktree, not a new `ultraflow/` branch — the session already runs in a linked worktree on a branch cut from `origin/main` — nothing if wrong.
Step 1: implementer sonnet — unsafe code
Step 1: review pass once its major (no test called AddRef through the table) is fixed. Implementer sonnet ran at effort high.
Step 1 minors, not fixed: the table's 64 entries are a choice, not the console's count (goes into ADR 0009); the null path adding no reference, the stop naming position 3 and Release are checked by step 3; only positions 0, 3 and 63 of the stops are asserted by number; the macro and hook repeat retax-gpu's shape (one crate per layer, ADR 0002).
Step 1: complete (commits d218a20..0b6fbcf, check: cargo test, clippy, fmt on retax-dstorage -> pass, 9 tests)
Ruling: step 3 starts while the review of step 2 runs — step 2 is committed and passes its check, and the two share no files — a review finding in step 2 could need step 3's tests run again.
Step 3: implementer sonnet — unsafe code (the test program calls through the table)
Step 3: check cargo test -p retax --test dstorage -> pass (2 tests), review pending
Ruling: the orchestrator wrote step 4's two documents itself — they are short and hold no logic — nothing if wrong.
Step 4: review skipped — documents only. check-roadmap.sh origin/main HEAD -> pass; the full gate runs after the step reviews.
Step 2: complete (commits 0b6fbcf..f4ce604, check: cargo test -p retax --lib stand_ins -> pass). Review major (no test failed without the stop hook) is closed by step 3's stop test: with the hook line removed, that test fails; restored.
Step 3: complete (commits f4ce604..24869b9, check: cargo test -p retax --test dstorage -> pass, 2 tests). Review pass; minors not fixed: the pass test inherits RETAX_TEST_XMEM_CASE from the shell, as tests/xmem.rs does; tests of steps 1-3 share commits with their code.
Verify gate on 5768bcb: fmt, clippy (workspace and test programs), cargo test --workspace (905 passed, 1 ignored), release end-to-end (71 passed), check-roadmap -> all pass.
Step 4: complete (commits 24869b9..5768bcb).
By-hand acceptance check on 5768bcb, with --stop-on-missing: met.
Branch review (gpt-6.2-sol): no blockers. Major, not changed: the test calls a stop method through a pointer type that returns u32 while the method never returns. Every console caller calls these methods with the console's own signature, the x64 convention lets a callee ignore it, and a diverging type in the test would remove its check that the call stopped.
Branch review minors: the by-hand check is now recorded above; the pass test inheriting RETAX_TEST_XMEM_CASE stays as listed under step 3.
Ruling: the orchestrator fixed the minors itself — two small test edits — nothing if wrong.
Minors fixed at the user's request: all 64 stops are now asserted by position (a swapped macro step fails the test), and the pass test removes RETAX_TEST_XMEM_CASE (it failed with the variable set, and passes now).
Minors left as they are: the table's 64 entries (a choice, recorded in ADR 0009), the repeated shape of retax-gpu's macro and hook (ADR 0009 rejects sharing it), and tests sharing commits with their code (history is not rewritten).
