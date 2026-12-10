# Ledger: plan docs/plans/2026-12-10-gpu-memory-setup.md

Issue: #12

Plan approved by the owner on 2026-12-10.

Step 1 (the new values in `checks.rs`): `lib.rs` has a temporary arm, `Request::Large { .. } => Err(Failed::Refused)`, marked `// step 2`. Step 2 replaces it with large-page memory. Until then a large-page request (the large page bit with reserve and commit) gives null with `ERROR_INVALID_PARAMETER`; before this step it stopped the program.
