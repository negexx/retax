# Plan: console DirectStorage factory

Plan check: claude-opus-5-5, one blocker fixed (the reference count tests, steps 1 and 3).

Spec: `docs/specs/2026-12-10-storage-factory.md`. Mode: critical. Issue 16.

Cargo from Git Bash needs the MSVC linker folder first on `PATH` (`.claude/CLAUDE.md`).

## Approach

A new crate, `crates/retax-dstorage` (ADR 0002). The factory is one `static` that holds a pointer to a `static` method
table of 64 `*const ()` entries, with `unsafe impl Sync` on the table type, as `retax_gpu::object::Table` has. The
reference count is a separate `static AtomicU32`. Position 1 is `AddRef`, 2 is `Release`, 8 is `SetStagingBufferSize`.
Every other position, 0 included, is `stop_at::<N>`, which stops with
`XCRDAPI.dll IDStorageFactory method N is not answered`. `retax-gpu` is not a dependency: only the shape of its table is
repeated, in code written for this crate.

Decisions the spec leaves open, settled here:

- The table has 64 positions. The console factory has far fewer methods, and a call past the end would crash without a
  name.
- The crate has no dependencies. `S_OK` and `E_POINTER` (`0x8000_4003_u32 as i32`) are local constants.
- Stops reach the child's handler through `set_stop_hook`, where the first call wins, as `retax_gpu` does. With no hook
  set, a stop prints `error: {message}` and calls `std::process::abort()`. Only unit tests reach that.
- The count saturates at both ends: `Release` at 0 stays 0, and `AddRef` at `u32::MAX` stays there.
- The test program is a new bin, `dstorage`, in `test-titles/xmem`, as `gpu_memory` is. CI and `copy_xmem_title` cover
  that crate already.

## Steps

### 1. The crate, with the factory, unit-tested

Test first, in `crates/retax-dstorage/src/lib.rs`:

- `a_null_result_pointer_gets_e_pointer`
- `the_factory_comes_back_and_holds_a_reference`: not null, `S_OK`, and `REFS` is then at least 1
- `references_count_up_and_down`, `a_release_at_zero_stays_at_zero` and `a_reference_at_the_largest_count_stays_there`,
  each on a counter of its own
- `the_staging_buffer_size_is_taken`: position 8, called through the object's table with `0x0200_0000`, gives `S_OK`
- `a_stop_names_the_library_and_the_position`: `stop_message(3)` is
  `XCRDAPI.dll IDStorageFactory method 3 is not answered`
- `the_table_answers_positions_1_2_and_8_and_stops_at_every_other`

`REFS` is one for the process and tests run in parallel. So the counting is two plain functions over a `&AtomicU32`,
tested on local counters, and the one test that reads `REFS` asserts only a lower bound. Step 3 checks the exact counts.

Files:

- Create `crates/retax-dstorage/Cargo.toml` (`[lints] workspace = true`, no dependencies)
- Create `crates/retax-dstorage/src/lib.rs`
- Modify `Cargo.toml` (workspace member)
- Modify `Cargo.lock`

Interface:

- `pub const LIBRARY: &str = "XCRDAPI.dll"`
- `pub unsafe extern "system" fn dstorage_get_factory(riid: *const c_void, factory: *mut *mut c_void) -> i32`: null
  `factory` gives `E_POINTER`; otherwise it writes the pointer, adds a reference and returns `S_OK`. `riid` is not read.
- `pub fn set_stop_hook(hook: fn(&str) -> !)`
- Private: `METHODS`, `struct Table([*const (); METHODS])`, `TABLE`, `#[repr(C)] struct Factory { table: &'static Table }`,
  `FACTORY`, `REFS`, `add_ref(this) -> u32`, `release(this) -> u32`, `set_staging_buffer_size(this, size: u32) -> i32`,
  `stop_at::<const N: usize>(this) -> !`, all `unsafe extern "system"`; `counted_up(&AtomicU32) -> u32`,
  `counted_down(&AtomicU32) -> u32` (both give the new count), `stop_message(position) -> String`,
  `stop(message) -> !`
- Crate attributes: `#![warn(clippy::undocumented_unsafe_blocks, clippy::multiple_unsafe_ops_per_block)]`

Reuse: `retax_gpu::object` (table, `stops!`, saturating `add_ref`) and `retax_gpu::stop` (hook). Both are private to a
crate this one does not depend on. Its live set, header and free functions are not needed for one static object.

Blocked by: none.

Check: `cargo test -p retax-dstorage` passes 8 tests; `cargo clippy -p retax-dstorage --all-targets -- -D warnings` is
clean.

### 2. Answer the import in `retax run`

Test first, in `crates/retax/src/stand_ins.rs`:

- `the_storage_factory_function_is_answered_from_the_console_library`: the `DStorageGetFactory` row has the library
  `XCRDAPI.dll` and the address of `dstorage_get_factory`
- the new row in `expected` of `the_table_gives_each_import_its_own_stand_in`

Files:

- Modify `crates/retax/Cargo.toml` (`retax-dstorage = { path = "../retax-dstorage" }`)
- Modify `crates/retax/src/stand_ins.rs` (one row after the two `VirtualFree` rows; the module doc says where it comes
  from)
- Modify `crates/retax/src/run.rs` (`retax_dstorage::set_stop_hook(stop_program)` beside the graphics hook)
- Modify `Cargo.lock`

Interface: `StandIn { library: retax_dstorage::LIBRARY, symbol: Symbol::Name("DStorageGetFactory"), address:
retax_dstorage::dstorage_get_factory as *const () as usize }`

Reuse: the rows of the same table; there is no helper for one row.

Blocked by: 1.

Check: `cargo test -p retax --lib stand_ins` passes.

### 3. Test program and end-to-end tests

Test first, `crates/retax/tests/dstorage.rs`:

- `the_factory_program_passes_its_checks`: stdout `program returned 24589`, stderr empty, exit code 0
- `a_method_retax_does_not_answer_stops_the_program`: with `RETAX_TEST_XMEM_CASE=unanswered`,
  `assert_errors_then(&output, &["XCRDAPI.dll IDStorageFactory method 3 is not answered"], "program was stopped")`

Files:

- Create `test-titles/xmem/src/bin/dstorage.rs`
- Create `crates/retax/tests/dstorage.rs`
- Modify `.github/workflows/ci.yml` (`--test dstorage` on the release test line)

Interface: `#[link(name = "XCRDAPI", kind = "raw-dylib")] fn DStorageGetFactory(riid: *const c_void, factory: *mut *mut
c_void) -> i32`. The checks, each returning its own number on failure:

1. a null `factory` gives a result below 0
2. the call gives 0 and a pointer that is not null
3. `AddRef` returns 2 and `Release` then returns 1, so the call added one reference
4. `SetStagingBufferSize` with `0x0200_0000` returns 0

All passing returns `PASS`. The case `unanswered` calls position 3 and returns `NOT_STOPPED` if it comes back. Another
case returns `UNKNOWN_CASE`. Methods are read from the table with pointer reads, not indexing.

Reuse: `common::{fresh_dir, temp_folder, title_folder, run_title, assert_errors_then, stderr, retax}`,
`titles::copy_xmem_title`, the case pattern of `tests/xmem.rs` and `gpu_memory.rs`. The case helpers are per program
there, so this program has its own small copy.

Blocked by: 2.

Check: `cargo test -p retax --test dstorage` passes 2 tests. `cargo fmt --manifest-path test-titles/xmem/Cargo.toml --
--check` and `cargo clippy --locked --manifest-path test-titles/xmem/Cargo.toml --target-dir target/test-title-lint --
-D warnings` are clean.

### 4. Decision record, roadmap, full gate

Files:

- Create `docs/decisions/0009-console-storage-objects.md` (template of `0001`): retax makes its own console DirectStorage
  objects at the console's method positions, in `retax-dstorage`; stops go through the child's one handler (ADR 0006);
  rejected: handing calls to DirectStorage for Windows; left open: what sits behind the objects; assumptions: position 8,
  and the interface id is not checked.
- Modify `docs/roadmap.md`: stage 3 names `XCRDAPI.dll`'s factory; add slice 8 with issue 16 (the pull request number follows in a commit once it is
  open); "Next" says that a stop
  that names an `IDStorageFactory` method makes that method the next slice.

Reuse: `docs/decisions/0001-template.md`; `.github/scripts/check-roadmap.sh`.

Blocked by: 3.

Check: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings` and
`cargo test --workspace` pass. `bash .github/scripts/check-roadmap.sh origin/main HEAD` passes. By hand, with
`--stop-on-missing`, a program that imports `DStorageGetFactory` runs past that call; nothing about that program goes
into the repository.

## Acceptance criteria

| Criterion | Step |
|---|---|
| Test program gets the factory, counts references, sets the size, returns its pass code | 3 |
| A method not answered stops the run, names library and position, exit code 1 | 3 |
| A null result pointer returns a failure and does not crash | 1, 3 |
| Test, clippy and format commands pass | 4 |
| By hand, a program that imports the function runs past the call | 4 |
| Roadmap marks the slice done and says what comes next | 4 |
