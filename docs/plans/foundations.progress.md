# Ledger: plan docs/plans/2026-12-08-foundations.md
Issue: #1
Step 1: complete (commits 9b3fa2b..8164371, check: cargo check/test/clippy/fmt -> pass; review: no blockers or majors)
Minor (step 1): CI runs cargo without --locked.
Minor (step 1): checkout keeps persist-credentials at its default (token is read-only).
Minor (step 1): no ADR for the crate layout yet; the spec records it.
Ruling: step commits carry the implementer's own co-author line (Haiku), not the Sonnet line I gave for step 1 — it names the model that wrote the code — costs one inconsistent trailer on 8164371.
Ruling: an RVA below SizeOfHeaders must have its whole range inside the headers (stricter than the plan text) — the gap after the headers is not mapped — a file reading across that boundary would be rejected.
Ruling: with overlapping sections, the first section that contains the RVA decides; no fall-through to a later one — matches the plan wording — a file relying on a later section would be rejected.
Minor (step 2): name_at has three unreachable fallbacks that would hide the real error if its clamp changed.
Minor (step 2): parse() is long and repetitive.
Step 2: complete (commits 8164371..00f419e, check: cargo test/clippy/fmt -> pass; review: 1 major fixed in 00f419e, fix re-read by orchestrator)
Ruling: a zero library-name RVA or zero delay name-table RVA is Malformed — otherwise header bytes are read as a name — a file that relies on it would be rejected.
Ruling: the name budget counts the bytes of the stored String, not the raw bytes (lossy UTF-8 can triple them); no name cache — the cap must bound memory — a file with many invalid-UTF-8 names hits the limit sooner.
Step 3: complete (commits 00f419e..51a1e67, check: cargo test/clippy/fmt -> pass; review: 1 major fixed in 51a1e67, fix re-read by orchestrator)
Ruling: in the export directory, a zero name RVA or a zero table RVA with a non-zero count is Malformed — same reason as for imports — a nameless export directory would be rejected.
Note: after this slice, trim ultraflow (user agreed): skip review for steps with no logic; reviewer does not re-run test, clippy and fmt. superpowers disabled for this project (user request).
Note: implementer briefs now repeat the ctx7 rule; I check the report names what was looked up.
Minor (step 4): a second name for one exported function is dropped silently and no test pins it.
Ruling: RVAs that are non-zero but inside the headers stay readable (the zero-RVA rule does not extend to them) — such an RVA is legal PE — a corrupt name RVA below SizeOfHeaders yields header bytes as a name.
Step 4: complete (commits 51a1e67..d8a6f49, check: cargo test/clippy/fmt -> pass; review: 1 major fixed in d8a6f49, fix re-read by orchestrator)
Minor (step 5): no test reaches the overflow guard on the TLS callback RVA.
Minor (step 5): the doc on image_with_callbacks says there is no terminator; there is one.
Step 5: complete (commits d8a6f49..6263575, check: cargo test/clippy/fmt -> pass; review: no blockers or majors)
Note: a reviewer once built a scratch copy into this worktree's target/; re-verified after cargo clean. Scratch builds must use their own target dir.
Ruling: the test program's dev profile gets opt-level = 3, because unoptimised builds need CRT symbols the no-CRT link does not have — optimising adds no code to the repo — if a newer rustc emits those calls even when optimised, step 10's CI run fails and we revisit.
Minor (step 7): the workspace fmt and clippy checks do not cover test-titles/basic.
Step 7: complete (commits 2957694..232ace9, check: dev and release builds, link -dump -> pass; review: blocker and comment fixed in 232ace9, fix re-read by orchestrator)
Ruling: relocation blocks that keep no fixups are not stored — an empty block does nothing, and this bounds the block count by MAX_RELOCATIONS without a new constant — a later user who needs the raw block list would not see empty blocks.
Evidence (step 6 review): 4,418 x64 files in System32 parsed with 0 panics; counts of 14 matched dumpbin.
Step 6: complete (commits 232ace9..d80737c, includes step commit 2957694 and its fix; check: cargo test --workspace, clippy -D warnings, fmt --check -> pass; review: 1 major + 1 minor, both fixed in d80737c, fix diff read by orchestrator)
Ruling: an unreadable subfolder aborts the inspect run (plan: collect returns io::Result); "other files still reported" covers files that fail to parse or read — a user with one locked subfolder gets no report.
Ruling: step 8's extra messages and usage reasons are accepted as written — the plan did not fix them and none contains a path — wording churn only.
Ruling: the report is written to a new temporary file beside --out and renamed over it, never written through --out — closes the hard-link and dangling-link overwrites of inspected files while still allowing an old report to be replaced — if --out is a link, the link is replaced instead of its target.
Ruling: if the folder or --out is on a network (UNC) path, both must have the same server and share, else refuse — std cannot tell that two roots name one directory — a report for a local folder cannot be written straight to a network share.
Ruling: files over 1 GiB are not read; they get their own error entry — bounds the memory one file can take — a real binary above 1 GiB would not be analysed until the cap is raised.
Minor (step 8 review): a file named exactly ".dll", or ending in a dot or space, is skipped.
Minor (step 8 review): check_out_path treats every canonicalize error as "does not exist".
Minor (step 8 review): no test for skipping links and junctions.
Found by orchestrator reading 9f818d6: --out that is a symlink inside the folder pointing outside passes the check, then the temp file and rename write inside the folder. Fix: also check canonical parent + file name.
Minor (step 8 fix): the size check reads metadata first, so a file that grows between the check and the read is read in full.
Step 8: complete (commits d80737c..261d349; check: cargo test --workspace, clippy -D warnings, fmt --check -> pass; review: 1 blocker + 3 majors fixed in 9f818d6; one hole opened by that fix found by orchestrator and fixed in 261d349; fix diffs read by orchestrator, not re-reviewed by the reviewer agent)
Blocker (step 10): CI run 48192513782 on ab3f270 never started: GitHub reports failed payments or a spending limit on the account. Needs the user. Checks pass locally; verification and branch review continue.
Step 9: complete (commits 261d349..0d4782d, check: cargo test --workspace, clippy -D warnings, fmt --check -> pass; review: no blockers or majors)
Minor (step 9 review): the end-to-end path-leak needles weaken if the target dir is spelled with forward slashes; one needle can never match; the variable "folder" holds the fixture root.
Minor (step 9 review): the folder-unchanged check compares names and lengths, not bytes; basic.exe contents are not checked for leaking.
Minor (step 9 review): the test hard-codes release/basic.exe and fails when CARGO_BUILD_TARGET is set.
Note: repository made public on the user's instruction on 2026-12-09 so that CI could run.
Ruling: the spec's "known kinds of corruption return errors" rests on the per-check tests of steps 2-6; the step 10 sweep only requires that corrupted inputs return, as the plan says — a corruption kind with no per-check test would go unnoticed.
Step 10: sweep committed ab3f270, plus lint fix 8a2f628 for CI's newer Rust (check: cargo test --workspace, clippy -D warnings, fmt --check on 1.100.1 -> pass; review: no blockers or majors). CI result pending.
Minor (step 10 review): truncations only reach the header and section-data checks, never a directory reader; an abort (stack overflow) fails the sweep without naming the input; one-byte changes cannot reach values near 2^32.
Note: local Rust updated to 1.100.1 on the user's instruction; the repository pins no toolchain, so CI's lints can drift ahead of this PC again.
Step 10: complete (CI run 48193681533 on 8a2f628 -> success on windows-latest)
Branch review (gpt-6.2-sol, 8a2f628): 4 findings, static. Fixing two: the --out check can go stale during the scan; a truncated optional header passes when there are no sections.
Ruling (branch review): import and delay-import tables are read to their null descriptor, not bounded by the declared directory size, as plan step 3 says — a file whose declared size is too small is reported rather than rejected. Export and TLS directories declaring under 40 bytes are accepted: minor, open.
Ruling (branch review): library and symbol names are reported exactly as stored in the file, even if one holds a path; "no absolute paths" means paths on this machine — a title whose import name embeds a build path would show it in the report.
Branch review fixes: 96b7fe6 (check: cargo check, test (117 tests), clippy -D warnings, fmt --check -> pass; fix diff read by orchestrator, not sent back to the branch reviewer).
Minor (branch review fix): a junction swapped in between the second --out check and the rename could still send the report into the folder.
Note: the user asked to add all four lint rule sets (pedantic; unwrap/expect/indexing/panic; arithmetic_side_effects; allow_attributes_without_reason) before the PR. Done after the parallel minor fixes are merged, to avoid conflicts.
Ruling: Export keeps every name that selects a function (names: Vec<String>) instead of the first one — a loader must resolve each — the parser's public type changed.
Minors fixed (user request): parser d03223f..0729488 merged in 05bf717; command 623bd6e..4f7b581; lint rules 36e510c, f033a33 (check: test (140), clippy -D warnings, fmt, test-program fmt and clippy -> pass).
Still open, noticed while fixing and not changed: a name whose function has RVA 0 is dropped; forwarder exports are returned as plain RVAs; SizeOfHeaders is not checked against the input length; a data directory with size 0 and a non-zero RVA counts as absent; the explicit symlink skip in collect is redundant on Windows; the "output path changed during the run" branch has no test.
Command minors review: 2 majors (the folder hold needs list permission; nothing tests the guard where it is used) and 3 minors, all being fixed.
Command review findings fixed: 986c49e, 4c679d8, ea8ebb3, 4422643 (check: test (145), clippy -D warnings, fmt -> pass). Minor left: two tests expect a Vec capacity of exactly 4, which the pinned toolchain gives.
Parser minors review: pass. Its coverage major is closed by the separate command review. Its minors are accepted as designed.
Found by that review, from the slice itself: 196 of 4,453 binaries under Program Files are rejected for their exception directory. All are .NET images whose table ends with a 4-byte 0xFFFFFFFF terminator.
Ruling: accept a size of 12n+4 only when those 4 bytes are 0xFFFFFFFF; other remainders stay Malformed — it covers every real case seen and keeps corruption detection — a file with another kind of padding would still be rejected.
Lint review: pass. Minors accepted: test files also allow arithmetic_side_effects, each with a reason; the lint table is repeated in test-titles/basic, which is its own workspace.
Open for the owner: the enabled rules do not catch assert!, unreachable!, todo!, split_at, shifts, pow or string slicing. No library or command code has such a panic today.
Exception terminator fixed: 7fa65c3 (check: test, clippy -D warnings, fmt -> pass). Each Program Files folder inspected: 4,507 files, no exception directory errors.
Noticed, not changed: one subfolder that cannot be read stops the whole inspection with no report; a UPX-packed program is reported as "export directory RVA is outside the image" although the RVA only lacks file data.
Exception fix review: pass. Its spec and plan point and its three test points are done (bbb9599).
Folder guard re-review: no blockers. Ruling: the write-only-folder case (add files allowed, attributes not) is minor, not major — it needs a hand-built permission list and fails with an error, as before — fixed by naming the failing step and stating the requirement. Its two test points are fixed. Left: a folder without SYNCHRONIZE is refused before the scan, as before.
