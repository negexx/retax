# Ledger: plan docs/plans/2026-12-10-gpu-memory-setup.md

Issue: #12

Plan approved by the owner on 2026-12-10.

Step 1 (the new values in `checks.rs`): `lib.rs` has a temporary arm, `Request::Large { .. } => Err(Failed::Refused)`, marked `// step 2`. Step 2 replaces it with large-page memory. Until then a large-page request (the large page bit with reserve and commit) gives null with `ERROR_INVALID_PARAMETER`; before this step it stopped the program.
Step 1: complete (commits 20a2f04..74602ca, check: cargo test -p retax-xmem --lib checks, workspace test, clippy, fmt -> pass; review: no blockers or majors).
Step 1: minor (kept): doc sentences in lib.rs updated beyond "only so that it builds", because the old text became false.
Step 1: minor (kept): extra test the_graphics_access_bits_are_0x7f800 pins ruling 3's value.
Step 1: minor: the 64 KB page size of the new page flags is the spec's statement, from observation; no public source.
Step 1: minor, to step 2: large-page requests with each graphics bit get a test, and the temporary arm is replaced.
Step 2: implementer sonnet — unsafe code
