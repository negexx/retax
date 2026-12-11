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
Step 5: ADR 0011 and the roadmap written by the orchestrator; review skipped — documents only.
Step 5: complete (check: cargo check, test (985 passed, 1 ignored), clippy and fmt on the whole workspace -> pass; dstorage and title_drive tests in release -> pass)
Hand check, 2026-12-11: with `--stop-on-missing`, a program that opens a file through the factory runs past that call, shown against a control build that leaves position 4 as a stop. The program's folder was unchanged.
Branch review (gpt-6.2-sol): no blockers. Two majors.
Ruling: the first major, the gate and the hand check missing from this ledger, is met by the two lines above — both had run — nothing.
Ruling: the second major, a stop declared `-> !` called through a type that returns `u32`, is not changed — a program reaches every stop with the real method's own signature, which is how the stop table works since slice 8, and on x64 a call that never returns has no result to disagree about — if Rust ever treats this as unsound in practice, the stops of both interfaces need another shape.
Minor, branch review: check 5 of the test program calls `Release` again before it checks the first count, so a broken `AddRef` would read a freed object; `# Safety` of `add_ref` does not say that the caller holds its reference through the call; `# Safety` of `open_file` does not say that the result slot and the path do not overlap.
Minors fixed in f9904ba: check 5 compares each count before the next call; the `# Safety` texts of `add_ref` and `open_file`; a failure with no Windows error code gives `E_FAIL`; the unit tests remove their scratch files through a guard; a too long text in the test program no longer compiles. Step 1's minor was already met by step 2's tests.
Minors left: no test can see the orderings in `release`; the file object trusts its pointer.
Check after the fixes: gate on the whole workspace (986 passed, 1 ignored), `dstorage` and `title_drive` in release, and the hand check -> pass.
