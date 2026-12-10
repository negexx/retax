# Ledger: plan docs/plans/2026-12-10-gpu-memory-setup.md

Issue: #12

Plan approved by the owner on 2026-12-10.

Step 1 (the new values in `checks.rs`): `lib.rs` has a temporary arm, `Request::Large { .. } => Err(Failed::Refused)`, marked `// step 2`. Step 2 replaces it with large-page memory. Until then a large-page request (the large page bit with reserve and commit) gives null with `ERROR_INVALID_PARAMETER`; before this step it stopped the program.
Step 1: complete (commits e4bba2c..780e6bd, check: cargo test -p retax-xmem --lib checks, workspace test, clippy, fmt -> pass; review: no blockers or majors).
Step 1: minor (kept): doc sentences in lib.rs updated beyond "only so that it builds", because the old text became false.
Step 1: minor (kept): extra test the_graphics_access_bits_are_0x7f800 pins ruling 3's value.
Step 1: minor: the 64 KB page size of the new page flags is the spec's statement, from observation; no public source.
Step 1: minor, to step 2: large-page requests with each graphics bit get a test, and the temporary arm is replaced.
Step 2: implementer sonnet — unsafe code
Step 2 ctx7 (Win32 API, learn.microsoft.com, `VirtualAlloc2` and `MEM_ADDRESS_REQUIREMENTS`): `Alignment` is a power of two, 0 or at least the allocation granularity. With a non-null base address the requirements must be all zeroes and the address a multiple of the allocation granularity, so retax passes an alignment only with a null base; a request at an address on the 2 MB boundary goes to `VirtualAlloc`. The size "must always be a multiple of the page size"; on this PC sizes 1, 0x1001 and 0x200001 were accepted all the same, and 0 was refused with error 87.
Step 2 ctx7 (`windows-rs`): it did not return the extended parameter structures. They were read in the `windows-sys` 0.101 source instead: `MEM_EXTENDED_PARAMETER` needs `Win32_Foundation`, its type is in `_bitfield: u64`, and `MemExtendedParameterAddressRequirements` is 1. No new feature.
Step 2: the temporary `Request::Large` arm of step 1 is replaced.
Step 2: minor (kept): an extra `child` case, `large-inside`, covers the stop for a large-page request inside a mappable reservation (review focus 1).
Ruling: one extra step after step 9 and before the pull request adds docs/roadmap.md, a rule in .claude/CLAUDE.md that each slice's pull request updates it, and a CI check for that — the owner asked for it on this branch and approved the rule and the check on 2026-12-10 — cost if wrong: one commit to revert.
Step 2: implementer effort was high.
Ruling: a large-page commit inside a mappable reservation stops the program whatever its alignment; only outside one is an off-boundary address refused — the shim's contract is that such a commit stops, and plan ruling 2 did not say which check comes first — cost if wrong: an error code in place of a stop message.
Step 2: minor, to step 9: ADR 0007 records that an off-boundary address with the large page bit is refused with ERROR_INVALID_PARAMETER.
Step 2: complete (commits b420afb..4d56e10, check: cargo test -p retax-xmem, workspace test, clippy, fmt -> pass; re-review: no blockers or majors). 26d5f75 between them is a ledger commit.
Step 2: the VirtualAlloc2 size is rounded up to 4 KB, as Microsoft's page asks; on this PC an unrounded size is accepted too, so the rounding changes nothing observed here.
Step 2: minor, to step 9: ADR 0007 records that a commit inside a mappable reservation stops before the alignment is looked at (this differs from the wording of plan ruling 2).
Step 3: implementer sonnet at effort high — unsafe code.
Step 3: complete (commits 4d56e10..6d78d62, check: cargo test -p retax-gpu, workspace test, clippy, fmt -> pass; review: no blockers or majors).
Step 3: minor: no test shows that the call leaves the 32 bytes unchanged.
Step 3: minor (kept): style only, `crate::stop::stop` spelled out and two expected messages with a literal line break.
Step 4: implementer Haiku — the plan says unsafe: none in retax; the test program's FFI blocks carry SAFETY comments.
Step 4: complete (commit 12c8b35, check: cargo test -p retax --test xmem in debug and release, workspace test, clippy, fmt, title fmt and clippy -> pass; review: no blockers or majors).
Step 4: minor: the stand-in table test had no failing run, since step 3 already registered the name.
Step 4: minor: nothing checks that the setup call leaves the structure unchanged; the program's poke/peek helpers are safe fns over raw addresses (as in xmem_plain.rs); the 32 for the case buffer is written twice; the CASE_VARIABLE doc names only xmem_plain.
Step 5: implementer sonnet at effort high — unsafe test code.
Step 5: ctx7 (learn.microsoft.com Win32): CheckFeatureSupport and D3D12_FEATURE_DATA_EXISTING_HEAPS found (the page says such heaps are meant for diagnostics); MEMORYSTATUSEX needs dwLength set; IDXGIAdapter::CheckInterfaceSupport gave only a summary and GetPerformanceInfo no text, so the driver version split and CommitTotal-in-pages follow the plan. Signatures read in the windows 0.101 source.
Ruling: the card test uses the first AMD adapter that is not a software one — the plan says so and the header names it, so a wrong one shows — cost if wrong: one rerun.
Step 5: complete (commits 12c8b35..42c1ac2, check: cargo test -p retax-gpu --test existing_heaps, the feature case, workspace test, clippy, fmt -> pass; re-review: no blockers or majors).
Step 5: to fix with the next card test fix: after a successful kill, wait a bounded time for the child to be gone before the next case; on a failed state read, try the kill too.
Step 6: implementer sonnet at effort high — unsafe test code.
Step 6: ctx7 (learn.microsoft.com Win32): OpenExistingHeapFromAddress makes a diagnostic heap in system memory over the whole VirtualAlloc region; nothing on whether the address must start the allocation; buffers are promoted from COMMON and decay after each submission. windows-rs: signatures read in the 0.101 source.
Step 6: minor, to step 9: the 64 KB speeds measure submission latency, not bandwidth, and are not compared with the 256 MB ones.
Step 6: complete (commits 42c1ac2..397c00a, check: the four ordinary cases, workspace test, clippy, fmt -> pass; review: no blockers or majors).
Step 6: to fix before the final run: a store fence after writes to write-combined memory; a device line after the memory is freed; a correct SAFETY text for the null read range; a recorded source for the null-event wait.
Step 7: implementer sonnet at effort high — unsafe test code. ctx7 found nothing on OpenExistingHeapFromAddress1 beyond the method list; signature read in the windows 0.101 source.
Step 8: implementer sonnet at effort high — unsafe test code. ctx7: GetCompletedValue and CommandQueue::Wait found; the value read after device removal is not stated there.
Ruling: the readback buffer is filled with pattern C before each copy after an unmap, with an extra verdict "unwritten" — otherwise a copy that wrote nothing reads as "same" — cost if wrong: none to the product, test code only.
Ruling: pages-row gets a control run of OpenExistingHeapFromAddress1 on one plain VirtualAlloc block of the same size — a failure with nothing showing the call can succeed cannot decide an ADR — cost if wrong: a few lines of test code.
Step 8: review found 2 blockers and 3 majors; the risky case is not run until they are fixed.
Ruling: in page-unmap-open, when the copy has not finished, the heap, buffers, queue and device are kept (not released) and "released" is not printed — releasing what the card may still use is wrong; this changes item 5 of plan step 8 — cost if wrong: memory held until the child exits.
Ruling: page-unmap-open does not write back through the card — the approved plan asks only for copies out, and a card write into an unmapped page risks more than the result is worth; ADR 0007 states this exception to the spec's "bytes out and back for each case" and the pull request asks the owner to confirm it — cost if wrong: one more case run later.
Step 8: re-review of the fixes: both blockers fixed; two majors left (a map call after the unmap can panic; the keep-or-release decisions have no test). Second fix round before the risky case runs.
Ruling: the pages-row output names the call in each line, one more control opens a single page of the row, and copy_polled returns a Result — these differ from the wording of plan steps 7 and 8; the reviews asked for them — cost if wrong: labels only.
Step 8: recorded beyond the plan: an "unmap" line and a skipped second pass in page-remap, store fences after every CPU write the card then reads, a device line in pages-row.
Step 8: minor, to step 9: ADR 0007 notes that releasing after "device removed" assumes the card has stopped using the objects.
Found, not from this branch: a_program_without_hooks_passes_all_its_checks sometimes returns 13 (the two-thread check) when its test group runs in parallel — 12 of 300 group runs on main at 0b5c9eb, 20 of 300 here (more tests in the group). Proposed as its own task.
Step 8: complete (commits 532f8da..60a98ec with the card test fixes, check: workspace test, clippy, fmt, pages-row and page-remap -> pass; page-unmap-open not run before step 9).
Step 8: the last fix (30 lines, 60a98ec) was re-reviewed by the orchestrator reading the diff, not by the reviewer agent.
Steps 7 and 8: complete.
Step 9: the card test was run whole on 2026-12-10, with the owner's go-ahead; every case exited 0, no driver reset. Output kept outside the repository.
Step 9: ruling 8 gives "copy": pages-row did not pass either way. ADR 0007 is proposed until the owner approves it in the pull request.
Step 9: in page-unmap-open Windows refused the unmap while the heap was open (error 87), so the card never read an unmapped page. No extra run was added: page-remap makes the same steps with the heap released first and unmaps.
Step 9: review skipped — documents only; the branch review reads them.
Step 9: the owner check is closed; nothing about it is recorded here.
Extra step: complete (commits 3ef74ba and 5a2e9d5, check: bash .github/scripts/test-check-roadmap.sh -> 12 cases pass). Review: no blockers; two majors. No committed test for the check: fixed in 5a2e9d5 and re-reviewed. Slice 6 listed as done: ruled below.
Ruling: the roadmap lists slice 6 as done before it merges — the slice's own pull request is what marks it done, and the number is added once the pull request exists — if wrong, one line changes.
Extra step: ci.yml was not parsed by a YAML tool and has not run; the first run on the pull request is its first check.
Extra step: minor, no case pins the three-dot range (a spec removed on the base after the branch point). Minor, the roadmap commit mixed a docs and a CI change: split by type.
Branch review (gpt-6.2-sol, base 0b5c9eb, head 5af1bdc): one blocker, three majors. Blocker, slices over several page views: fixed in efa31f5. Major, the parent went on past a child that may still run: fixed in b14e0ed. Major, a failed fence released buffers the card may use: fixed in 400700c and 37f85fb. Major, three opened heaps without the full byte checks: stated in ADR 0007, for the owner to accept in the pull request. Its minor on a deleted roadmap was also fixed, in 5a2e9d5.
Re-review of the fixes: closed except one major, the keep path ended its child with 0: fixed in eba16a1, and a panic on a write error in a53068d. The orchestrator read that last diff; check: cargo test --workspace -> 835 passed, 1 ignored; clippy and fmt pass.
Ruling: the card run behind ADR 0007 was not repeated after these fixes — they change how the test checks pages and stops, not what it measures, and pages-row was run again with the same results — if wrong, one hand run.
Minor, not fixed: no test of the no-write promise for the settings; a rename within docs/specs counts as a new spec (intended); the safety comments of the settings read and the test program's address helpers; map_again could panic while a copy may be in use; copy() ends the run also on errors before any list is queued; a gated test would wait for ever if Signal failed; each_piece does not state that memory is on a 64 KB boundary; a test name says "one run"; fill_memory misses a swap of pages 251 apart.
Minor, on main before this branch: crates/retax-xmem/tests/shims.rs writes over 4 mapped pages in one call.
History: rebuilt before the first push, with the owner's approval; the tree was identical before and after, and the commit ids above are the new ones.
Minor items fixed before the pull request, at the owner's request: the settings stay unchanged, tested (777e9c0); the safety comment of the settings read gives the caller's promise (fa02ee3); a case pins the three-dot range (712d084); the xmem shim tests write one page at a time (53653ce, d8185ba). These replace the matching items in the lines above.
Minor items review: no blockers; one major, the split test did not call fill: fixed in d8185ba. The orchestrator read that diff; check: cargo test --workspace -> 837 passed, 1 ignored; clippy and fmt pass.
Seen again: a_program_without_hooks_passes_all_its_checks returned 13 once in one full run, as on main.
Step 9: at the owner's request, ADR 0007 gained the cost of finding the program's writes and a note to revisit the choice.
Step 9: the owner approved ADR 0007 on 2026-12-10; it is accepted.
Branch review major, three opened heaps without the full byte checks: the owner left the choice to the orchestrator, which accepted the gap, because none of the checks can change the choice and the card test's last case would have to run again.
