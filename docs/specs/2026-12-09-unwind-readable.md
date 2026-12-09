# Spec: unwind records must stay readable

Goal: retax refuses a program or a DLL whose exception table points to unwind data that cannot be read after the page
protections are applied.

Why: the loader reads each unwind record while the image is still writable. `check_table_readable` looks only at the
table itself. A module whose records lie in memory that ends up unreadable passes every check and can then fault when
a stack walk reaches one of those records. The check should come before any code runs, like the other checks.

Non-goals:
- The exception handler's own data after the handler address stays unchecked, as today.
- The handler address is not checked to be executable, as today.
- The function's own instructions, which Windows also reads to find an epilogue, are only checked to lie in the image,
  as today.
- No change to which protections count as readable.

Constraints:
- Applies to the program and to every DLL beside it, with the DLL's name on the refusal, like the other checks
  (ADR 0004).
- The refusal comes before anything is protected, registered or run.
- `retax-pe` is not changed. No new crates.

Approach: during the walk that already checks the exception table, every part of each unwind record is also checked
against the module's protection plan: the header, the codes, the handler address or the chained entry that follows
them, and the same for every record further down a chain. The test for "readable" is the one `check_table_readable`
already uses: a range of the plan must cover the byte with a read right. A page that no section or header range covers
counts as unreadable, although it stays read-write once loaded.

Rejected: a second walk over the table after the first. It would repeat the chain rules and could drift from them.

Risks:
- A real program whose records sit in memory that does not count as readable is now refused instead of loaded. Some of
  those could have worked: execute-only pages are likely still readable on x64, and pages that no range covers are.
  Compilers do not lay records out that way, so the refusal is accepted. The test titles must still load.

Test seams: `exception_table` (or the function that `write_image` calls), and `load_with_libraries` with the hand-built
images in `crates/retax-loader/tests/common/`.

Acceptance criteria:
- [ ] A program whose unwind record lies in memory that cannot be read is refused before anything runs.
- [ ] The same for a DLL beside the program, and the refusal names the DLL.
- [ ] A record that starts in readable memory and runs into unreadable memory is refused.
- [ ] A chained record in unreadable memory is refused.
- [ ] Every image that loads today with readable records still loads.
- [ ] `cargo test --workspace`, clippy and format are clean.

Open questions: None.
