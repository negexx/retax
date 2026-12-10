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
Ruling: `test-titles/basic` may learn about the host: check 7 requires the preferred base there, and checks 14 and 22 look for `retax_child.dll` — the spec places the program at its preferred base, so the old check contradicts it — under `retax run` the program is no longer relocated; the loader's tests still cover relocation.
Ruling: `slot_zero.rs` starts its index non-zero and checks that it reads 0 — without that no test sees the loader write it — a departure from the plan's wording.
Step 5: noticed, not part of this slice: check 13 of `xmem_plain.exe` fails about 1 run in 25 under heavy parallel load, with or without the host.
Step 5: committed as fbc4575; for ADR 0008: the process runs from the run folder, so Windows' application folder for DLL searches is that temp folder.
Added at the user's request (2026-12-10): the fix for the race in check 13 of `xmem_plain` (commit 2ed820f, picked from `claude/xmem-two-thread-flake`). It was a race in the test program, not in the memory library: 0 failures in 1500 runs through the host, 32 at a time.
Step 5: complete (commits 72a9929..fbc4575, check: cargo test --workspace, the release line and basic clippy -> pass; review: no blockers or majors)
Step 5 red evidence: `slot_zero.exe` returned 1 on step 4's code; breaking the preferred base, the host's data, the index write and the no-helper rule each failed its test. `a_planted_dll_...` is a guard that also passes on the old path.
Step 5: ctx7 /websites/learn_microsoft_en-us_windows_win32_api for TrySubmitThreadpoolCallback, CreateEventW and SetEvent.
Step 5 minors, into the step 6 dispatch: report the parent's own read error; report why retax_child.dll cannot be used; use `run_title` assertions in the planted-DLL test; the unneeded `unsafe impl Sync` in slot_zero.rs; stale "helper DLL" comments in basic. The paths `cannot write the host program` and `cannot start the program` have no test (not required).
Step 6: complete (commits 38c4789..7379929, verify gate: check, test 885 passed 0 failed 1 ignored, clippy, fmt, test crates -> pass)
Branch review (gpt-6.2-sol, at 7379929): no blockers, three majors, three minors. Majors 1 (infallible 1 GiB allocation in the parent) and 2 (image base 0) are confirmed and fixed. The fix goes to a Haiku implementer.
Ruling: major 3 (the slot check's reads rest on the executable's headers) changes no API — Windows reads the TLS directory and writes the index to start the process, so both are mapped, and the block it makes is End - Start long; only unsafe code could change them afterwards — the SAFETY comments and the ADR say so — an unusual host could crash instead of being refused.
Branch minors: ADR 0008's two-read claim and order of check and index write are fixed with the majors. Left: slot_zero.rs does not check the slot array or block for null, and a loader unit test reads slot 0 before checking who owns it; no test covers an end callback that needs a DLL loaded after `retax_child.dll`.
Branch review majors: fixed in af0e661 (verify gate: check, test 889 passed 0 failed 1 ignored, clippy, fmt, roadmap check -> pass). Open: when the parent cannot prepare the program's data, the refusal names the wrong cause (ADR 0008).
Minors fixed at the user's request in 08e96f8 (verify gate: check, test 893 passed 0 failed 1 ignored, clippy, fmt, test crates -> pass): the parent reports its own read and allocation failures with the output unchanged; a relative DLL path is a refusal; slot_zero.rs checks for null; the slot-0 unit test asserts its own index first; the end call in exit_process uses a DLL loaded after `retax_child.dll`. ctx7 /websites/learn_microsoft_en-us_windows_win32_api for timeGetDevCaps.
Left on purpose: a DLL path over MAX_PATH; no test for the failures to write or start the host. If the run folder also cannot be removed after a parent refusal, only the refusal is printed.
