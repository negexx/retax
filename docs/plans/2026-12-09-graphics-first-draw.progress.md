# Ledger: plan docs/plans/2026-12-09-graphics-first-draw.md
Issue: #7
Plan approved by the owner on 2026-12-09, after reading the game's device setup ("Yes, read then build").
Ruling: the implementer is Haiku, and Sonnet at effort high only for a step that changes unsafe code or after Haiku fails a step's check once; review fixes always go to Haiku. — The owner's rule, newer than the spec's risk line "a step Haiku fails twice moves to Sonnet". — If wrong: unsafe code is written by a different model than the spec says.
Ruling: the spec's source table now says disassembly may not enter the repository, not that it is no source. — That is what the owner agreed to. — If wrong: the observed list has to be dropped and the plan's assumptions restored.
Step 1: complete (commits 80859e7..e17834b, check: cargo test -p retax-gpu, clippy, fmt -> pass; review: no findings)
Step 2: implementer sonnet — unsafe code
Step 2: complete (commits 08d7048..a4c3df6, check: cargo test -p retax-gpu, clippy, fmt -> pass; review: 2 majors, AMD tests fixed in a4c3df6 with breakage proofs, the ADR one goes to step 7)
Ruling: a null result pointer returns S_FALSE and creates nothing. — The PC does so and the plan was silent. — If wrong: a title that probes with null sees another code.
Ruling: the review's ADR finding is fixed in step 7 (ADR 0005 names the windows crate, ADR 0003's windows-sys bullet is narrowed). — Step 7 writes the decision records. — If wrong: the branch review sees the gap.
Minor (open): five device creation tests still call create_device in-process, so a broken interface check would end their test binary instead of failing one test.
Step 3: complete (commits 0f3a3f6..50f5a3c, check: cargo test -p retax, clippy, fmt -> pass; review: 1 major and minors fixed in 50f5a3c)
Ruling: run-child accepts --software-device anywhere, run only before the program. — run-child is started only by run, which puts it last. — If wrong: two grammars to read in review.
Ruling: "the program does not continue" means the process is ended; other program threads may run until it has. — The plan stops with ExitProcess so DLL end calls run. — If wrong: the stop must kill the process without end calls.
Minor (open): the abort branch of stop_program has no test in the repo; the branch review reads it.
Step 4: implementer sonnet — unsafe code
Step 4: complete (commits 6d600ad..2442700, check: cargo test -p retax --test graphics, clippy, fmt, title clippy and fmt -> pass; review: no blockers or majors, minors fixed in 2442700)
Step 4: the draw itself ran only against PC Direct3D 12 outside the repository (15634 on WARP and the RX 6650 XT); under retax it stops at the first method step 5 adds.
Step 5: implementer sonnet — unsafe code
Step 5: complete (commits 3166db3..fac5466, check: cargo test -p retax-gpu, clippy, fmt -> pass; review: 1 major and minors fixed in fac5466; implementer reports the clear and stop tests failed before the code)
Ruling: a null result pointer passes the PC's answer through, which is S_FALSE or E_UNEXPECTED by method. — Step 5 measured it on the software device. — If wrong: a title that probes with null sees another code.
Ruling: a barrier of an unknown type, a null array with a count, or a count above 65536 stops the run. — The PC would crash or retax could not swap the pointers. — If wrong: a title with a huge list stops.
Minor (open): no positive swap test for aliasing barriers; the PC rejects them on committed resources and retax has no placed ones.
Step 6: implementer sonnet — unsafe code
Step 6: complete (commits 927920f..20ddac2, check: cargo test -p retax-gpu and -p retax, clippy, fmt -> pass; retax run on the graphics program prints "program returned 15634" with and without --software-device on the RX 6650 XT; review: 1 major, test added in 20ddac2 with a breakage proof)
Ruling: the null-array and count-limit stops apply to arrays retax copies, not to arrays it passes straight to the PC. — retax never reads the passed ones. — If wrong: a bad title crashes in Direct3D instead of stopping with a message.
Step 6: the pull request cites the adapter LUID tests for "never a non-AMD device", not check (d), which cannot tell WARP from the card.
Step 7: complete (commits f676cd5..09e6afd, check: cargo test --workspace (580 passed), clippy, fmt -> pass)
Step 7: review skipped — documentation only
Verify: on 09e6afd, cargo test --workspace (580 passed, 0 failed), clippy, fmt, the four test titles' fmt and clippy, and the release run of the run and graphics tests -> pass. CI has not run: nothing is pushed.
