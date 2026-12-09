# Ledger: plan docs/plans/2026-12-09-unwind-readable.md
Issue: #8
Approved: the user approved the spec ("Approve", added to the DLL slice's branch) and the plan ("Approve and build").
Step 1 implemented (commit b26e03f, Sonnet at high effort; check re-run by the orchestrator: workspace tests 521/0, release run test, clippy, fmt -> pass). Two straddling tests added beyond the plan so that the range-crossing loop is exercised; mutations of each readability call failed tests.
Step 1 review (Haiku): 0 blockers, 2 majors (S1, Q1), minors S2 to S4, Q2, Q3. Verdict FAIL.
Checked: true. `Reservation::new` commits the whole image read-write and `protect` changes only the plan's ranges, so a page that no section covers is readable at run time, while the check refuses a record there.
Ruling: S1/Q1 — keep the approved rule (a byte that no section's range covers counts as unreadable, as `check_table_readable` already does) and make the comments and tests say that, not that Windows could not read it — the spec the user approved says to use that rule, and changing the protection of uncovered pages is a separate runtime change that needs its own decision — the cost: a hand-built image with a record in an uncovered page is refused although it would unwind; compilers do not produce such gaps.
Ruling: S2 (check the codes up to the tail, padding included), S3 and S4 and Q3 (say so in the docs), Q2 (a chained entry that straddles), and the stale test comment are fixed in one pass.
Step 1: complete (commits b35d794..3bd1428, check: cargo test --workspace -> pass, 523/0). Review findings fixed in 3bd1428.
Verify at 3bd1428: cargo check, test (523/0), clippy, fmt, release run test (28/0), test-title fmt and clippy -> pass.
Ruling: the branch review covers 4f467b9..HEAD — the branch up to 4f467b9 already had its branch review and fixes — a defect in how the new check meets the older code is covered by asking the reviewer to read both.
Branch review: GPT-6.2 Sol (codex) did not run. OpenAI refused the request as flagged for possible cybersecurity risk, once through ultraflow and once directly. No verdict from it.
Ruling: a fresh Claude reviewer (Opus) does the branch review of 4f467b9..HEAD in its place — the provider's refusal is not something to word around — it is a same-vendor review, so it is weaker as a second opinion, and the pull request must say so.
