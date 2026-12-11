# Plan: console DirectStorage, open a file

Spec: `docs/specs/2026-12-10-storage-open-file.md`. Mode: critical, because it adds unsafe code and an object that the program frees.

Plan check: opus, one major fixed (step 3: tests that share a file); minor notes added to steps 1, 2 and 3. Fixes were not re-checked.

From Git Bash, put the MSVC linker folder first on `PATH` before every cargo command, as `.claude/CLAUDE.md` says. `$C` stands for that prefix.

Precondition of step 3's refusal test: before `retax_files::install`, every `G:` path is `Refused`, as slice 9's plan says. If slice 9 changes that, the test moves to a `G:` path that the rule refuses after `install`.

## Approach

`OpenFile` takes position 4 of the factory's table. It calls `retax_files::create_file_w` with `GENERIC_READ`, `FILE_SHARE_READ`, `OPEN_EXISTING` and `FILE_ATTRIBUTE_NORMAL`. It turns the result into an `OwnedHandle` through std's `HandleOrInvalid`, so `INVALID_HANDLE_VALUE` can never become an owned handle. It then boxes a `FileObject { table, refs: AtomicU32, handle: OwnedHandle }`. A failure gives `0x8007_0000 | (GetLastError & 0xFFFF)` and writes a null pointer. That formula gives `0x80070002` for a missing file and `E_ACCESSDENIED` (`0x80070005`) for a refused `G:` path without any special case.

**The two interfaces share one 64-entry table type, one `stops!` macro and one `stop_message`.** A marker trait carries the interface name:

- `trait Interface { const NAME: &'static str; }` is implemented by `Factory` and by `FileObject`.
- `stop_at` becomes generic: `stop_at::<T: Interface, const N: usize>`.
- `stops!` takes the object type: `stops!(Factory; [0] 1 2 4 8 16 32)`.

So the file table cannot pick up a stop that names the factory unless someone writes the wrong type. The table test checks every position of both tables against a list written out position by position.

**Reference count: `Box` with an `AtomicU32`, not `Arc`.** It is the shape `crates/retax-gpu/src/object.rs` already uses:

- `AddRef` uses the existing `counted_up`. A relaxed increment is enough, because the caller already holds a reference. The count saturates at `u32::MAX`.
- `Release` uses `try_update(Release, Relaxed, ...)`, where `u32::MAX` stays fixed, so a saturated object is leaked and never freed.
- On the step from 1 to 0, `fence(Acquire)`, then `drop(Box::from_raw)`, which closes the handle.

`Arc` is rejected for three reasons. `AddRef` and `Release` must return the new count, and `Arc` gives that only through a separate, racy `strong_count`. Its count is a `usize` that aborts on overflow instead of saturating. And it would be a second lifetime pattern in the repository.

**Tests and `install`.** The unit tests of `retax-dstorage` never call `retax_files::install`. That makes the "every `G:` path is refused" state deterministic in that process. One integration test binary, `crates/retax-dstorage/tests/open_file.rs`, runs as its own process. It calls `install` once, inside a `OnceLock` in its `title()` helper.

**Dependency.** `retax-dstorage` gains a dependency on `retax-files`, and on `windows-sys` for the constants. This is the right shape under ADR 0002:

- It points from the console-library layer down to the title-drive layer, and creates no cycle.
- `retax-files` depends only on `windows-sys`.
- The spec requires that a path means one file for the program and for storage. ADR 0009 rejected coupling to `retax-gpu` because that would share code for convenience. Here the shared rule is the reason for the dependency.

Rejected:

- **Inject the opener as a function pointer set in `child_steps`.** It adds a second `OnceLock` hook that every test must also set, only to avoid an acyclic dependency.
- **Share `retax-gpu`'s object code.** ADR 0009 already rejected this coupling.
- **Two copies of `stop_at`, `stops!` and the stop message.** A copy is the place where the wrong interface name gets in.

## Steps

### 1. Stops named by interface (refactor; behaviour unchanged)

- Files: Modify `crates/retax-dstorage/src/lib.rs`.
- Interface:
  - `trait Interface { const NAME: &'static str; }`, with `impl Interface for Factory { const NAME: &'static str = "IDStorageFactory"; }`.
  - `unsafe extern "system" fn stop_at<T: Interface, const N: usize>(_this: *const T) -> !`.
  - `fn stop_message(interface: &str, position: usize) -> String` gives `"{LIBRARY} {interface} method {position} is not answered"`.
  - `macro_rules! stops { ($object:ty; [..]) => ..; ($object:ty; [..] $step:literal $($rest:literal)*) => .. }`, and `const STOPS: [*const (); METHODS] = stops!(Factory; [0] 1 2 4 8 16 32);`.
- Tests first: in the table test, `stops_by_number!` becomes a helper `fn by_number<T: Interface>() -> [*const (); METHODS]` that writes out `stop_at::<T, 0>` to `stop_at::<T, 63>`, `pub(super)` in the `tests` module so that the tests of `file.rs` call it. The stop-message test calls `stop_message(Factory::NAME, 3)` and still expects the exact existing string.
- Reuse: everything in place. No new code paths.
- Blocked by: none.
- Check: `$C cargo test -p retax-dstorage && $C cargo test -p retax --test dstorage`. All pass, with the same message text as before.

### 2. The file object and its lifetime, test first

- Files: Create `crates/retax-dstorage/src/file.rs`. Modify `crates/retax-dstorage/src/lib.rs` (`mod file;` after `stops!`, and the crate doc).
- Interface (in `file.rs`; the parent's private items are visible to it):
  - `#[repr(C)] struct FileObject { table: &'static Table, refs: AtomicU32, handle: OwnedHandle }` and `impl Interface for FileObject { const NAME: &'static str = "IDStorageFile"; }`. If rustc reports `handle` as never read, add `#[expect(dead_code, reason = "held for its drop, which closes the file")]`.
  - `static FILE_TABLE: Table`: `stops!(FileObject; [0] 1 2 4 8 16 32)`, with 1 set to `add_ref` and 2 set to `release`.
  - `fn new_file_object(handle: OwnedHandle) -> *mut c_void`: `Box::into_raw` with `refs` set to 1.
  - `unsafe extern "system" fn add_ref(this: *const FileObject) -> u32`, which calls `counted_up` on the object's `refs`.
  - `unsafe extern "system" fn release(this: *mut FileObject) -> u32`, with the orderings described in Approach. The `# Safety` section says: `this` is a live object from `new_file_object`, and the caller gives up one reference it holds.
- Tests (unit, in `file.rs`):
  - Scratch files go in `env::temp_dir()` as `retax-dstorage-unit-{pid}-{name}.bin` and are removed at the end of each test.
  - Calls go through the object's table, as in the factory tests.
  - `AddRef` gives 2, then `Release` gives 1, then `Release` gives 0.
  - While the object is held, `OpenOptions::new().read(true).share_mode(0)` fails with OS error 32. After the last `Release` it succeeds.
  - 8 scoped threads each make 1,000 `AddRef`/`Release` pairs on one object that holds one reference. The pointer crosses threads in a test-local `Send` wrapper with a SAFETY comment. The final `Release` gives 0, and then the exclusive open succeeds.
  - A saturated count stays at `u32::MAX` on `Release`. Test this on a `FileObject` built directly, and free it at the end with `Box::from_raw`.
  - `the_file_table_answers_positions_1_and_2_and_stops_at_every_other` compares against `by_number::<FileObject>()`.
  - `stop_message(FileObject::NAME, 3)` is `"XCRDAPI.dll IDStorageFile method 3 is not answered"`.
- Compiling: `file.rs` imports `stop_at`, which `stops!` names where it is used. The thread test reads the pointer through a method of the `Send` wrapper, so that the closure captures the wrapper. The saturated-count test makes its handle with `OwnedHandle::from(File::create(..))` on a scratch file.
- Reuse: `Table`, `METHODS`, `stops!`, `stop_at`, `counted_up`, and the shape of `release` in `crates/retax-gpu/src/object.rs`. Do not share code with it.
- Blocked by: 1.
- Check: `$C cargo test -p retax-dstorage file::` passes. `$C cargo clippy -p retax-dstorage --all-targets -- -D warnings` is clean.

### 3. `OpenFile` at position 4, test first

- Files: Modify `crates/retax-dstorage/Cargo.toml` (add `retax-files = { path = "../retax-files" }` and `windows-sys = { workspace = true, features = ["Win32_Foundation", "Win32_Storage_FileSystem"] }`), `Cargo.lock`, `crates/retax-dstorage/src/lib.rs` (`methods[4] = file::open_file`) and `crates/retax-dstorage/src/file.rs` (its `cfg_attr` on `new_file_object` goes). Create `crates/retax-dstorage/tests/open_file.rs`.
- Interface:
  - `unsafe extern "system" fn open_file(_this: *const Factory, path: *const u16, _riid: *const c_void, file: *mut *mut c_void) -> i32`.
  - The order inside `open_file`:
    1. A null `file` gives `E_POINTER` and writes nothing.
    2. Write null to `file` (unaligned).
    3. A null `path` gives `E_POINTER`.
    4. Call `retax_files::create_file_w(path, GENERIC_READ, FILE_SHARE_READ, null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, null_mut())`.
    5. Read `io::Error::last_os_error()` immediately.
    6. `OwnedHandle::try_from(HandleOrInvalid::from_raw_handle(..))`. On `Err`, return `hresult_from_win32(code)`.
    7. Otherwise write `new_file_object(handle)` and return `S_OK`.
  - `fn hresult_from_win32(code: u32) -> i32`: `(0x8007_0000 | (code & 0xFFFF)).cast_signed()`. It is called only after a failure, which always sets a code other than 0.
- Tests first:
  - Unit tests, in a process with no `install`:
    - A null result pointer gets `E_POINTER`.
    - A null path gets `E_POINTER`, and a result pre-set to `ptr::dangling_mut()` is now null.
    - `G:\retax-dstorage-test-absent.bin` gets `0x8007_0005` and a null result.
    - `hresult_from_win32(2) == 0x8007_0002_u32.cast_signed()`.
    - The factory table test becomes "positions 1, 2, 4 and 8".
  - `tests/open_file.rs` (tests run in parallel, so no two tests open the same file):
    - `title()` builds `CARGO_TARGET_TMPDIR/retax-dstorage/open-file/title` once, inside a `OnceLock`: it writes `retax-dstorage-test-share.bin` and `retax-dstorage-test-folder.bin` into it, keeps a copy of their bytes, and calls `retax_files::install(&title)`. It writes `retax-dstorage-test-outside.bin` beside the folder.
    - Sharing, one test on `retax-dstorage-test-share.bin`: through the factory's table, its `G:` path gives `S_OK` and a non-null object. While that object is held, a second `OpenFile` of it succeeds, and `OpenOptions::new().write(true)` on the real path fails with OS error 32. After both objects are released (each `Release` gives 0), the write open succeeds, with no write made.
    - The folder, one test on `retax-dstorage-test-folder.bin`: its `G:` path opens and is released, and then its bytes and the folder's entries are those that `title()` kept.
    - `G:\retax-dstorage-test-absent.bin`, and an absent file outside `G:`, both give `0x8007_0002` and a null result.
    - `retax-dstorage-test-outside.bin`, by its path outside `G:`, opens.
- Reuse: `dstorage_get_factory`, the table-reading pattern of the existing tests, `retax_files::{install, create_file_w}`.
- New API: before coding, look up `HandleOrInvalid` and `OwnedHandle::try_from` in the Rust std documentation through ctx7.
- Blocked by: 2, and slice 9 step 2 (`install` and `create_file_w`) merged into this branch.
- Check: `$C cargo test -p retax-dstorage` passes, and so does `$C cargo test -p retax --test dstorage`. Position 4 was a stop before, and the current test program does not call it.

### 4. End to end through `retax run`, test first

- Files: Modify `test-titles/xmem/src/bin/dstorage.rs`, `crates/retax/tests/dstorage.rs`.
- Interface (program):
  - `fn wide(text: &[u8]) -> [u16; 64]`, in the pattern of `case_variable`. `case_variable` now calls it.
  - `type OpenFile = unsafe extern "system" fn(*mut c_void, *const u16, *const c_void, *mut *mut c_void) -> i32`, with `OPEN_FILE: usize = 4`.
  - `CHECKS` grows to 4 entries:
    - Check 5 opens `G:\retax-dstorage-test-data.bin`. It expects 0 and a non-null object, then `AddRef` 2, `Release` 1 and `Release` 0 on the file's own table.
    - Check 6 opens `G:\retax-dstorage-test-absent.bin`. It expects `0x8007_0002` and a null result.
  - A new case, `file-unanswered`, opens the data file and calls file method 3, then returns `NOT_STOPPED`.
  - Update the module doc (six checks, two cases).
- Interface (test):
  - `dstorage_title` also writes `retax-dstorage-test-data.bin` into `title`.
  - The new test is `a_file_method_retax_does_not_answer_stops_the_program`. It expects `["XCRDAPI.dll IDStorageFile method 3 is not answered"]`, then `program was stopped`, with exit code 1.
  - The existing `file_bytes` before and after check covers the "folder unchanged" criterion.
- Reuse: `call_plain`, `method`, `case_is`, `write_file`, `assert_errors_then`. CI already runs `--test dstorage` on the release build, so `ci.yml` does not change.
- Blocked by: 3, and slice 9 step 5 (`child_steps` calls `install` before `load_program`).
- Check: `$C cargo test -p retax --test dstorage` gives 3 passed, and so does `$C cargo test --locked --release -p retax --test dstorage`. `$C cargo clippy --locked --manifest-path test-titles/xmem/Cargo.toml --target-dir target/test-title-lint -- -D warnings` and `cargo fmt --manifest-path test-titles/xmem/Cargo.toml -- --check` are clean.

### 5. ADR, roadmap, spec status and the full gate

- Files: Create `docs/decisions/0011-storage-files-through-the-title-drive.md`. Modify `docs/roadmap.md`, `docs/specs/2026-12-10-storage-open-file.md` (status approved).
- ADR 0011, in the shape of ADR 0009: the dependency `retax-dstorage` -> `retax-files` and why it fits ADR 0002; the file is opened at `OpenFile`, read-only and shared for reading only; the file object trusts its pointer, as it keeps no live set; the heap object (`Box`, a saturating `AtomicU32`, Release and Acquire ordering, freed at the last `Release`); the `HRESULT` mapping of Windows errors; stops named per interface through the `Interface` trait; the rejected alternatives above.
- Roadmap: slice 10 under "Slices done"; stage 3 names the opening of files; "Next" also names a stop at an `IDStorageFile` method.
- Blocked by: 4, and slice 9 step 7 merged here, so that ADR 0010 and its roadmap lines are in place.
- Check: `$C cargo check --workspace --all-targets && $C cargo test --workspace && $C cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check` all pass. Then, by hand, `retax run --stop-on-missing` on a program that opens a file through the factory runs past that call.

## Risks

| Risk | How it shows | Back out |
|---|---|---|
| An early or double free in `Release` (a wrong ordering cannot show in a test on x86, so the orderings are argued by reading) | The thread test of step 2 crashes, or the exclusive open fails | Set position 4 back to a stop. The file object then cannot be reached |
| Slice 9 changes `create_file_w`'s signature, or its rule before `install` | Step 3 fails to compile, or the refusal test fails | Adjust the call or the test. The rule stays in `retax-files` |
| The share mode of a `G:` path is widened by the stand-in | The OS-error-32 test of step 3 | Fix in `retax-files` |
| The dependency on `retax-files` is wrong under ADR 0002 | ADR review | Swap it for a function pointer set in `child_steps`. Only `open_file`'s call changes |
| Position 4 is not `OpenFile` on the console | A program misbehaves after the call (accepted in the spec) | Set position 4 back to a stop |

## Review focus

1. `release` in `file.rs`: `Release` on the decrement, an `Acquire` fence before the free, `u32::MAX` fixed, and nothing reading `this` after the free.
2. `open_file`: the result pointer is nulled before any failure that comes after it; `GetLastError` is read before anything else runs; no handle leaks between `create_file_w` and `Box::into_raw`.
3. `FileObject` is `#[repr(C)]` with `table` first. The tables use the right `Interface` type at every position, as the by-number tests show.
4. The unit-test process must never call `install`. The integration binary calls it exactly once.
5. Nothing in the code, tests or docs names a real program or its files. The `G:` test files are `retax-dstorage-test-*`.
