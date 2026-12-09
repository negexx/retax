# Plan: unwind records must stay readable

Spec: `docs/specs/2026-12-09-unwind-readable.md`. Issue: #8. Same branch as the DLL slice (`ultraflow/sibling-dlls`).
Mode: critical. No new crates or APIs, no ADR change.

## Approach

The walk that already checks the exception table also gets the module's protection plan. Each range Windows reads is
checked for bounds (as today) and then for readability, before its bytes are used: the 4-byte header, the codes, the
chained entry (12 bytes) or handler address (4 bytes), and the same for every record down a chain.

- Rule: every byte lies in a plan range with a readable protection. Crossing from one readable range into another is
  fine. A byte in a gap that no range covers is unreadable.
- Refusal: `LoadError::Refused("an unwind info is in memory that cannot be read")`. A DLL's name is added by the
  existing wrapping.
- It fires in `write_image` at the existing `exception_table` call: before anything is protected, registered or run.

## Interfaces (`crates/retax-loader/src/image.rs`)

- `pub fn exception_table(pe: &PeFile, image: &[u8], plan: &[Protection]) -> Result<Option<(u32, u32)>, LoadError>`
  (the signature changes; the only callers are `write_image` and the tests).
- `check_chain(image, size, plan, function)` and `check_unwind_info(image, size, plan, rva)` take the plan.
- New private `fn is_readable(plan: &[Protection], start: u64, end: u64) -> bool`: true when every byte of
  `[start, end)` is in a readable range; an empty range is true. `check_table_readable` uses it in place of its own loop
  and keeps its signature, clipping and message.

## Steps

1. **Refuse unreadable unwind records.** (logic)
   - Files: Modify `crates/retax-loader/src/image.rs`, `src/process.rs` (one call, one doc line), `tests/protect.rs`,
     `tests/load.rs`, `tests/checks.rs` (call sites).
   - Tests first. In `load.rs` (red before the change, with the version refusal, and never loading):
     - `an_unwind_info_in_execute_only_memory_is_refused`: `program()` with `.text` execute-only (`0x2000_0020` at file
       offset 0x16C), a table at 0x2094 whose entry points at 0x1018. Two loads give the same refusal; the stand-in is
       not called.
     - `a_dll_unwind_info_in_memory_that_cannot_be_read_is_refused_with_its_name`: `patched_full`, `SizeOfImage` grown
       by a page, the unwind info moved into that page.
   - In `protect.rs`, through `exception_table` with its own plans:
     - header in execute-only, no-access and uncovered memory is refused; the same image is accepted with the fixture
       plan;
     - codes, and a handler address, that run from readable into unreadable memory are refused;
     - a chained record and a chained entry in unreadable memory are refused;
     - a record across two readable ranges is accepted.
     - A local wrapper `exception_table(pe, image)` passes `fixture_plan()`, so the existing calls stay and show that
       readable records still pass.
   - Check: `cargo test --workspace` (the real test titles load), clippy with `-D warnings`, `cargo fmt --all --
     --check`.

## Acceptance criteria

| Criterion | Test |
|---|---|
| Program refused | `an_unwind_info_in_execute_only_memory_is_refused`, protect unit tests |
| DLL refused with its name | `a_dll_unwind_info_...` |
| Straddling record refused | protect: codes and handler cases |
| Chained record refused | protect: chain cases |
| Readable images still load | the existing protect tests, the across-two-ranges test, the end-to-end tests |
| Tests, clippy, format clean | the step's check |

## Risks

- A real image that loads today could be refused. The built test titles keep their unwind records in read-only
  `.rdata`, so they keep loading; compilers put them in readable sections.
- A part of a record that is aligned and inside the image, but both unreadable and malformed, now reports the
  readability refusal. The alignment and image bounds refusals still come first.
