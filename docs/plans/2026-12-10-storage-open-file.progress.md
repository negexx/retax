# Ledger: plan docs/plans/2026-12-10-storage-open-file.md
Issue: #19

Branch: `claude/slice10-open-file`, in a linked worktree. It starts from slice 9's branch and merges its later commits.
Step 1: implementer sonnet — unsafe code
Minor, step 1: the interface argument of a stop is tested only with the factory until step 2's file tests.
Step 1: complete (commits 8a6769a..ac6cfdd, check: cargo test -p retax-dstorage and -p retax --test dstorage -> pass)
Merge: slice 9's branch up to 71f0203 (install and the reading stand-ins), 154ce7c.
Step 2: implementer sonnet — unsafe code
Minor, step 2: no test can see a wrong ordering or a missing fence in `release`; the plan's risk row now says so. Test cleanup runs after the assertions. The file object trusts its pointer (ADR 0011 says so).
Step 2: complete (commits 154ce7c..8dcab55, check: cargo test -p retax-dstorage file:: and clippy -> pass)
Step 3: implementer sonnet — unsafe code
ctx7, step 3: std `HandleOrInvalid` and `TryFrom<HandleOrInvalid> for OwnedHandle` looked up (`/websites/doc_rust-lang_stable_std`). Both test binaries were seen failing before the code.
Minor, step 3: a failure without a Windows error code would give 0x80070000, which `last_os_error` cannot produce here.
Step 3: complete (commits 82d00f6..785827a, check: cargo test -p retax-dstorage and -p retax --test dstorage -> pass)
Merge: slice 9's branch up to 77cb932 (wiring) and then 410265b (ADR 0010 and roadmap).
Step 4: implementer sonnet — unsafe code (the test program)
Minor, step 4: the test program's panic handler loops, so the length assert in `wide` would hang rather than fail; its inputs are constants.
Step 4: complete (commits c713ba3..8197ba8, check: cargo test -p retax --test dstorage, debug and release -> pass)
