# Ledger: plan docs/plans/2026-12-11-heap-properties.md
Issue: #22
Ruling: the branch is `claude/slice11-heap-properties` in `.claude/worktrees/slice11`, as earlier slices named theirs — the skill's `ultraflow/` name differs only in name — nothing.
Ruling: steps 1 to 3 go to one implementer and one commit, and the orchestrator commits after the verify gate — they are one test-first change, and a commit of failing tests would break the branch — a coarser review.
Steps 1-3: implementer sonnet — unsafe code
Steps 1-3: complete (commits 798602d..7a0bed9, check: cargo check, test, clippy and fmt on the workspace -> pass)
Steps 1-3: review pass, no blockers or majors.
Step 4: review skipped — records only.
Ruling: the batching rule for later slices goes into the roadmap's "Next" in this pull request — the owner asked for it — nothing.
Hand check: with `--stop-on-missing`, a program that calls the method runs past that call. The program's folder was unchanged.
ctx7: `library` and `docs` were run for Direct3D 12 and windows-rs. Neither gave the method's table shape, so it comes from the `windows` 0.101.0 source.
Branch review (gpt-6.2-sol, repository code only): no blockers, one major, three minors.
Ruling: no live-set check before the device check, against the review's major — with the arguments in the other order the run still stops by name, because retax only reads and compares the first word of memory the program gave to be written, as every object argument is checked, and the order is observed — if the order were wrong and that word held a device's table address, retax would treat the buffer as a device. A stop test covers the other order.
Minors fixed: ADR 0005's null result pointers, the method's safety and source notes. Accepted: node mask 0 cannot be told from 1 on one adapter, and a null device takes the same check as every method.
