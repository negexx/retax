# Plan: the program's per-thread data in slot 0, through a host program

Plan check: opus, 1 blocker and 3 majors fixed (steps 1, 2, 3 and 5 changed; the fixes were not checked again).

Spec: `docs/specs/2026-12-10-program-tls-slot.md`, approved 2026-12-10. Mode: critical (unsafe code, a generated executable, a process-model change). Ledger: `docs/plans/2026-12-10-program-tls-slot.progress.md`.

## Open questions

None block the plan. The spec leaves two choices open, and I made them here. Please confirm them at review:

- **The DLL's name.** It is `retax_child.dll`, so the lib target is `retax_child`. A lib named `retax` would give `retax.pdb` twice in the same folder, once for the exe and once for the DLL.
- **`retax run-child` stays in `retax.exe`.** It keeps the helper-DLL slot, as today. `crates/retax/tests/stop_on_missing.rs::a_stop_is_recorded_when_stderr_cannot_be_written` calls it directly, and the spec says existing tests keep their expected output. `retax run` never uses it, so the rule "every program runs through the host" still holds for `retax run`. ADR 0008 records it.

## Approach

- **Two halves.** `crates/retax` gets a lib target `retax_child` with `crate-type = ["cdylib", "rlib"]`. All of today's command code moves into it. `src/main.rs` becomes a thin wrapper over the rlib. The cdylib, `retax_child.dll`, exports one function, `retax_child_main`, which runs today's child steps.
- **The host.** `retax-loader` gets a forbid-unsafe module `host.rs` that writes the host exe, in the same style as `tls.rs` writes the helper DLL:
  - Two sections. `.text` holds about 70 bytes of fixed machine code. `.data` holds the TLS directory, the index, one relocation block, a kernel32-only import table, the export name, the DLL's full path and the program's template.
  - The code calls `LoadLibraryExW(<full path>, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)`, then `GetProcAddress(…, "retax_child_main")`, then calls it, then calls `ExitProcess` with its result. If either lookup fails it calls `ExitProcess(HOST_LOAD_FAILED)`.
- **What the parent does.** It computes the template from the program file at the program's preferred base (relocation delta 0), writes `retax-host.exe` into the run folder, and starts it with today's `run-child …` arguments. The DLL reads those arguments from the process command line with `std::env::args_os`.
- **What the loader does in the new mode.** A new `LoadOptions` field turns it on.
  1. It reserves the program at `ImageBase`, or refuses and names the address.
  2. It writes 0 into the program's index.
  3. It runs `check_slot_zero`: the exe's TLS index is 0, the exe's template length is right, and slot 0 on this thread holds the template.
  4. It makes no helper DLL for the program. DLLs beside the program keep theirs.
- **retax's TLS callback.** The `.CRT$XLB` callback in `retax-loader/src/threads.rs` goes into the DLL with no code change, because the DLL links `retax-loader`.

Rejected:
- **A separate workspace crate for the DLL.** A binary cannot depend on a cdylib on stable cargo, because artifact dependencies are unstable. So `cargo run -p retax` and `cargo test -p retax --release` would not build it.
- **A lib target named `retax`.** Same-stem `.pdb` collision with `retax.exe`.
- **A TLS-callback stub in the host that jumps into the DLL,** to keep the exe-owned timing. It needs a patched callback slot and a second copy of the callback switched off in `retax-loader`. That is more unsafe code to keep timing that Microsoft does not document either.
- **A host with a fixed base and no relocations.** It fails under a mandatory-ASLR policy. The helper DLL's pattern (`DYNAMIC_BASE`, 3 DIR64 fixups) is already proven.
- **Passing the folder and program as arguments in machine code.** The process command line already carries them.
- **The host reserving the program's address before it loads the DLL.** It is more machine code. A refusal that names the address is what the spec asks for.

## The five questions

1. **How cargo builds the DLL.**
   - ctx7 `/websites/doc_rust-lang_cargo` confirms the `[lib] crate-type` list (`cdylib`, `rlib` together). It also confirms that "all other targets have an implicit dependency on the library target", which covers bins and integration tests.
   - `cargo build` and `cargo run` put `retax_child.dll` beside `retax.exe`. `cargo test` does not: it leaves it in a
     hashed folder under `target/<profile>/build/`. Both were checked on a throwaway project with Cargo 1.100.1.
   - So the tests build it into place themselves. `common::retax()` runs `cargo build -p retax --lib` for the same
     target folder and profile once per test program, then gives the path of `retax.exe`. This was checked in debug and
     release. A stale DLL cannot be used by a test.
2. **How the host loads the DLL.**
   - The full path is embedded as NUL-terminated UTF-16. It comes from `env::current_exe()?.with_file_name("retax_child.dll")`, not canonicalized, so it has no `\\?\` prefix.
   - It is loaded with flags `0x900` (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`). The file is opened by path, and its dependencies are looked up only in retax's own folder and System32. The current folder, the program's folder and `PATH` are never searched.
   - The host imports only `KERNEL32.dll` (`LoadLibraryExW`, `GetProcAddress`, `ExitProcess`). It reaches retax's code only through `GetProcAddress`.
   - The parent checks that the file exists before it writes the host. A file that is there but cannot be loaded, or that lacks the export, gives the host exit code `HOST_LOAD_FAILED`, which the parent reports.
3. **Thread starts, exits and end calls.**
   - The callback moves into the DLL unchanged. Microsoft documents that TLS callbacks get the same reasons as `DllMain`. ADR 0004 recorded that on build 26300 Windows calls a DLL's TLS routine at process detach under `ExitProcess`.
   - The normal end is unchanged: `run_stop_routines` makes the end calls before the DLL returns, and the later process detach finds nothing stored.
   - What changes is the order at `ExitProcess`. Windows detaches modules in reverse load order. So system DLLs that were loaded for the program's imports, after `retax_child.dll`, detach before retax forwards the end calls. Where an exe's own callback falls is not documented. ADR 0008 records this.
   - The proof is step 1's `ExitProcess` test, written and passing before anything moves, plus every existing `retax run` test unchanged. `basic` checks thread attach and detach, and `graphics` and `xmem` are std programs.
4. **System-only imports.**
   - `.cargo/config.toml`'s `+crt-static` applies to every crate type on MSVC, the cdylib included.
   - `system_dlls.rs` checks both files with the same two tests. It also checks that the DLL exports `retax_loader::HOST_EXPORT`, and that `retax.exe`'s stack reserve equals the host's.
   - The host's own imports are checked in `host.rs` unit tests (kernel32 only).
5. **A program with no TLS directory.**
   - `program_tls` gives `None`. The host is written with no TLS directory, the base-relocation block holds only type-0 (skip) entries, and the program's directory entry 9 is zero.
   - The program is still placed at its preferred base, as the spec says. The loader has nothing to check.
   - If the parent cannot read or parse the program, it writes the host without TLS. The child then reports the same refusal as today, so the expected output of refused programs is unchanged.

## Rules for every step

- Write the test first.
- Prefix every cargo command with the MSVC `PATH` from `.claude/CLAUDE.md`.
- Every step ends with `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` passing. A step that touches `test-titles/basic` also runs that crate's fmt and clippy, as CI does.
- Each `unsafe {}` block holds one operation and has a `// SAFETY:` comment. `tls.rs` and the new `host.rs` keep `#![forbid(unsafe_code)]`.
- One commit per step. Record each ctx7 lookup in the ledger. Nothing about any real program goes in the repository.

## Steps

1. **Ledger, and a regression guard for end calls on `ExitProcess`**
   - Files:
     - Create `docs/plans/2026-12-10-program-tls-slot.progress.md`
     - Create `test-titles/basic/src/bin/exit_process.rs`
     - Create `crates/retax/tests/host.rs`
     - Modify `.github/workflows/ci.yml`
   - Interface:
     - `exit_process.exe` is `no_std`/`no_main` with entry `start`, like `basic`. It imports `ExitProcess`, `GetStdHandle` and `WriteFile` from kernel32 through raw-dylib.
     - It has its own `_tls_used` with 8 bytes of data and one callback. On reason 0 (`DLL_PROCESS_DETACH`) the callback writes `end call\n` to `GetStdHandle(-11)`.
     - `start` calls `ExitProcess(7)`.
     - The new test is `the_end_calls_run_when_the_program_calls_exit_process`. It copies `titles::built().join("exit_process.exe")` into a fresh title folder.
     - In CI, the release step gains `--test host`.
   - Reuse:
     - The `_tls_used` and `.CRT$XLB` pattern of `test-titles/basic/src/main.rs`.
     - `common::{fresh_dir, run, title_folder}` and `titles::built`. `basic/build.rs` already passes `/ENTRY:start` to every bin.
   - Blocked by: none.
   - Unsafe: no new unsafe code in the workspace crates.
   - Check: `cargo test -p retax --test host` passes on today's code with stdout exactly `end call\nprogram ended itself with code 5\n` and exit 0. `cargo clippy --manifest-path test-titles/basic/Cargo.toml --target-dir target/test-title-lint -- -D warnings` is clean.

2. **retax's code becomes a lib that also builds `retax_child.dll`**
   - Files:
     - Modify `crates/retax/Cargo.toml`: `[lib] name = "retax_child"`, `path = "src/lib.rs"`, `crate-type = ["cdylib", "rlib"]`
     - Create `crates/retax/src/lib.rs`
     - Modify `crates/retax/src/main.rs`
     - Modify `crates/retax/src/run.rs`
     - Modify `crates/retax/tests/system_dlls.rs`
     - Modify `crates/retax/tests/common/mod.rs`
     - Modify `crates/retax/tests/graphics.rs`
     - Modify `crates/retax/tests/run.rs`
     - Modify `crates/retax/tests/stop_on_missing.rs`
     - Modify `crates/retax/tests/xmem.rs`
     - Modify `.github/workflows/ci.yml`
   - Interface:
     - `common::retax() -> &'static Path`: in a `OnceLock`, runs `env!("CARGO")` with `build --locked -p retax --lib`,
       `--target-dir <the parent of retax.exe's folder>`, and `--release` if that folder is named `release`, from
       `CARGO_MANIFEST_DIR`. It asserts success and that `retax_child.dll` is beside `retax.exe`. Every place in these
       tests that starts `retax` or reads the DLL goes through it instead of `env!("CARGO_BIN_EXE_retax")`.
     - `lib.rs` takes `#![deny(unsafe_code)]`, the `mod` lines, `USAGE`, `RunOptions`, `Command`, the `parse_*` functions and their unit tests from `main.rs`.
     - `pub const CHILD_DLL: &str = "retax_child.dll";`
     - `pub fn command(args: &[OsString]) -> ExitCode` is today's `main` match.
     - `pub fn child_exit(run: impl FnOnce() -> u8 + std::panic::UnwindSafe) -> u32` gives `u32::from(run())`, or 101 if `run` panics (`catch_unwind`).
     - The export is `#[allow(unsafe_code, reason = "the host program calls this export by name")] #[unsafe(no_mangle)] pub extern "system" fn retax_child_main() -> u32`. It reads `std::env::args_os().skip(1)`. For `Command::RunChild` it calls `child_exit(|| run::run_child(..))`. Anything else prints `error: …` and returns 2.
     - `run::run_child` now returns `u8`, not `ExitCode`.
     - `main.rs` becomes `fn main() -> ExitCode { retax_child::command(&args) }`.
     - `system_dlls.rs` loops both tests over `[retax.exe, retax_child.dll]`. The DLL path is `Path::new(env!("CARGO_BIN_EXE_retax")).with_file_name("retax_child.dll")`. A new test, `retax_child_dll_is_beside_retax_exe_and_exports_the_host_entry`, asserts the file exists and that `parse(..).exports` names `retax_child_main`.
     - In CI, the release step gains `--test system_dlls`.
   - Reuse: `parse_command` and `run_child` as they are. `retax_pe::parse` reads exports.
   - Blocked by: none.
   - Unsafe: only the `no_mangle` attribute.
   - Checks:
     - `cargo build -p retax` prints no "output filename collision".
     - After `cargo clean`, `cargo test -p retax --test system_dlls` passes.
     - `cargo test -p retax --test system_dlls` gives 3 passed.
     - `cargo test --release -p retax --test system_dlls` gives 3 passed.
     - A new lib unit test, `child_exit_turns_a_panic_into_101`, passes.

3. **Loader: the program at its preferred base, index 0, and the slot-0 check**
   - Files:
     - Modify `crates/retax-loader/src/memory.rs`
     - Modify `crates/retax-loader/src/threads.rs`
     - Modify `crates/retax-loader/src/missing.rs`
     - Modify `crates/retax-loader/src/process.rs`
     - Modify `crates/retax-loader/src/lib.rs`
     - Modify `crates/retax/src/run.rs`
     - Create `crates/retax-loader/tests/slot_zero_refusals.rs`
     - Create `crates/retax-loader/tests/slot_zero_load.rs`
     - Modify `crates/retax-loader/tests/missing_stop.rs` (its `LoadOptions` literal gets `..LoadOptions::default()`)
   - Interface:
     - `Reservation::at(address: usize, len: usize) -> Result<Self, LoadError>`:
       - Calls `VirtualAlloc(address, len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE)`.
       - Gives `Refused(format!("the program's address {address:#x} is not free"))` on null, or when Windows gave a different address. In that case it releases first.
     - Prefactor: the body of `HelperTls::data_on_this_thread` becomes `unsafe fn slot_data(slot: u32, len: usize) -> Option<Vec<u8>>`, and the method calls it.
     - `pub fn check_slot_zero(template: &[u8]) -> Result<(), LoadError>`, in `threads.rs`, reads the exe through `GetModuleHandleW(null)`:
       1. Read `e_lfanew` at +0x3C. It must be ≤ 0x1000 − 0x108.
       2. Check Magic `0x20B` and `NumberOfRvaAndSizes` ≥ 10.
       3. The TLS directory entry is at `nt + 0xD0`. If it is 0, refuse with `"the host has no per-thread data"`.
       4. `rva + 40` must be ≤ `SizeOfImage`. Read Start, End, AddressOfIndex and ZeroFill.
       5. The index address must lie inside the image. If `*AddressOfIndex != 0`, refuse with
          `"Windows did not give the host slot 0"`. This comes before slot 0 is read, so that the read cannot run over
          another module's block.
       6. If `End − Start + ZeroFill != template.len()`, or `slot_data(0, len) != Some(template)`, refuse with
          `"slot 0 does not hold the program's per-thread data"`.

       All refusals are `LoadError::Refused`.
     - `LoadOptions` gains `pub program_in_slot_zero: bool` (default false).
     - In `load_with_options`, when it is set, the last module is reserved with `Reservation::at(image_base, size)`.
     - `write_image(.., slot_zero: bool)` takes the flag, true for the program only. With TLS and `slot_zero`, it calls `check_slot_zero(&tls.template)?` and then `write_u32(image, tls.index_rva, 0)`, with no `load_helper`. The `shares_a_slot` and routine checks stay.
     - In `run.rs`, `LoadOptions { stop_on_missing, program_in_slot_zero: false }` for now.
   - Reuse: `Reservation::new`'s error path, `data_on_this_thread`, `write_u32`, the claim, and `common/program.rs`'s programs (ImageBase `0x1_4000_0000`, with and without TLS).
   - Blocked by: none.
   - Unsafe: yes.
   - Tests:
     - `memory.rs` unit tests:
       - `at` on an address that another `Reservation` holds is refused with that address in the text.
       - `at` on the address of a dropped reservation succeeds with `address()` equal.
       - `at(0x1_4000_8000, ..)` (not 64 KiB aligned) is refused.
     - `slot_zero_refusals.rs`, with tests serialized by a static `Mutex` (each refusal gives the claim back):
       - While the test holds `0x1_4000_0000` reserved, a no-TLS program in slot-zero mode gives `Refused("the program's address 0x140000000 is not free")`.
       - A TLS program gives `Refused("slot 0 does not hold the program's per-thread data")`, because the test exe owns slot 0.
     - `slot_zero_load.rs`:
       - A no-TLS program in slot-zero mode loads, and `module_bases().last()` is `0x1_4000_0000`.
   - Check: `cargo test -p retax-loader --lib memory`, `--test slot_zero_refusals` and `--test slot_zero_load` all pass. The full workspace passes, with existing loader tests in helper mode unchanged.

4. **Loader: the host writer and the template from the file**
   - Files:
     - Create `crates/retax-loader/src/host.rs`
     - Modify `crates/retax-loader/src/tls.rs` (`put` and `align_up` become `pub(crate)`)
     - Modify `crates/retax-loader/src/lib.rs`
     - Create `crates/retax-loader/tests/host.rs`
     - Modify `crates/retax/tests/system_dlls.rs`
   - Interface:
     - Constants:
       - `pub const HOST_IMAGE_BASE: u64 = 0x7_0000_0000;` Windows moves the host under ASLR anyway. This base is not x64's default `0x1_4000_0000`, so a PC with ASLR off still leaves the usual program address free.
       - `pub const HOST_EXPORT: &str = "retax_child_main";`
       - `pub const HOST_LOAD_FAILED: u32 = 5;`
       - `pub const HOST_STACK_RESERVE: u64 = 0x10_0000;`
     - `pub fn program_tls(program: &[u8]) -> Result<Option<TlsPlan>, LoadError>`:
       - `parse` and `check_supported`.
       - No TLS gives `Ok(None)`.
       - Otherwise `vec![0; size_of_image]`, then `layout`, then `relocate(&pe, &mut image, pe.image_base)`, then `tls_plan`.
     - `pub fn host_exe(tls: Option<&TlsPlan>, dll: &Path) -> Result<Vec<u8>, LoadError>`:
       - `Helper("the DLL path is not absolute")` for a relative path.
       - `Refused` for a template over `MAX_TLS_TEMPLATE`, or a path over 32,767 UTF-16 units.
     - Headers, written as `tls.rs` writes the helper's:
       - Characteristics `0x0022`, 2 sections, entry `0x1000`.
       - Subsystem 3 (console, as `retax.exe`).
       - DllCharacteristics `0x0160`.
       - Stack reserve `HOST_STACK_RESERVE`, commit `0x1000`.
       - Directories: import `(0x2080, 40)`, base relocation `(0x2030, 16)` always, TLS `(0x2000, 40)` only with TLS, IAT `(0x2040, 32)`.
       - `.text` at RVA `0x1000`, virtual size `0x60`, file offset `0x200`, raw size `0x200`, characteristics `0x6000_0020`.
       - `.data` at RVA `0x2000`, file offset `0x400`, characteristics `0xC000_0040`.
     - `.data` layout:

       | RVA | Contents |
       |---|---|
       | `0x2000` | TLS directory: Start/End VAs of the template, `AddressOfIndex = base + 0x2028`, callbacks 0, zero fill 0, `characteristics` |
       | `0x2028` | index `0xFFFF_FFFF` |
       | `0x2030` | relocation block: page `0x2000`, size 16, entries `A000 A008 A010 0000` with TLS, `0000 ×4` without |
       | `0x2040` | IAT: `LoadLibraryExW`, `GetProcAddress`, `ExitProcess`, 0 |
       | `0x2060` | ILT, the same |
       | `0x2080` | the kernel32 import descriptor, then a zero descriptor |
       | from `0x20A8` | 2-aligned, in order: three hint/name entries with hint 0, `KERNEL32.dll\0`, `retax_child_main\0`, the path in UTF-16 with NUL |
       | then | 16-aligned: the template |

     - `.text`, 73 bytes at `0x1000`. Each `d32` is the target RVA minus the RVA of the next instruction.

       ```
       00  48 83 EC 28             sub rsp, 0x28
       04  48 8D 0D d32            lea rcx, [path]
       0B  33 D2                   xor edx, edx
       0D  41 B8 00 09 00 00       mov r8d, 0x900
       13  FF 15 d32               call [IAT LoadLibraryExW]
       19  48 85 C0                test rax, rax
       1C  74 1F                   jz fail
       1E  48 89 C1                mov rcx, rax
       21  48 8D 15 d32            lea rdx, [export name]
       28  FF 15 d32               call [IAT GetProcAddress]
       2E  48 85 C0                test rax, rax
       31  74 0A                   jz fail
       33  FF D0                   call rax
       35  89 C1                   mov ecx, eax
       37  FF 15 d32               call [IAT ExitProcess]
       3D  B9 05 00 00 00          fail: mov ecx, HOST_LOAD_FAILED
       42  FF 15 d32               call [IAT ExitProcess]
       48  CC                      int3
       ```

     - Unwind data, so that a crash or a stack walk under the program can pass the host's frame (x64 needs it for any
       function that moves `rsp`). In `.text`, after the code:
       - `0x104C`: one `RUNTIME_FUNCTION`: begin `0x1000`, end `0x1049`, unwind info `0x1058`.
       - `0x1058`: `UNWIND_INFO` bytes `01 04 01 00 04 42 00 00` (version 1, prolog 4, one code: allocate `0x28`).
       - Directory 3 (exception) is `(0x104C, 12)`.

   - Reuse:
     - `tls.rs`'s `put`, `align_up` and header pattern.
     - `layout`, `relocate`, `tls_plan` and `check_supported`.
     - `windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32}`, already enabled.
     - `tests/common/library.rs` `ExportSpec::Returns`.
   - Blocked by: none.
   - Unsafe: no.
   - Unit tests in `host.rs`:
     - `retax_pe::parse` reads the result.
     - Its only import is `KERNEL32.dll` with the three names.
     - TLS Start, End and index VAs are as above, and the template bytes follow at the 16-aligned offset.
     - With no TLS, directory 9 is zero.
     - The code bytes and the displacements are checked against the table.
     - Directory 3 and the unwind bytes are as above.
     - `0x900 == LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`.
     - A relative path is refused.
   - Integration tests in `tests/host.rs`:
     - `program_tls` on `common/program.rs`'s TLS program gives its template; the no-TLS program gives `None`.
     - A hand DLL exporting `retax_child_main` that returns `0x2A`, in a folder named `dll-ü`, gives a host exit code of `0x2A`. This holds with and without a 64-byte template.
     - A missing path gives `HOST_LOAD_FAILED`.
     - A DLL without the export gives `HOST_LOAD_FAILED`.
   - In `system_dlls.rs`: `retax.exe`'s `SizeOfStackReserve` (u64 at `nt + 0x60`) equals `HOST_STACK_RESERVE`.
   - Check: `cargo test -p retax-loader --lib host` and `cargo test -p retax-loader --test host` pass. `cargo test -p retax --test system_dlls` gives 4 passed.

5. **`retax run` starts the host, and the program gets slot 0**
   - Files:
     - Create `test-titles/basic/src/bin/slot_zero.rs`
     - Modify `crates/retax/tests/host.rs`
     - Modify `crates/retax/src/run.rs`
     - Modify `crates/retax/src/lib.rs`
   - Tests first. They fail on step 4's code.
     - `slot_zero.exe`:
       - `.tls` data holds `TLS_VALUE: u64 = 0x0123_4567_89AB_CDEF`, `TLS_ZERO: u64 = 0` and `TLS_POINTER = &TARGET`. The directory's `zero_fill` is 32. `TLS_INDEX` is declared and never read.
       - `check(block)` reads `block` from `(*gs:[0x58])[0]` and compares the three values and the 32 bytes after `TLS_END − TLS_START`.
       - On the main thread, it checks, then writes `TLS_VALUE` to a new value.
       - It then checks on a `CreateThread` thread and on a `TrySubmitThreadpoolCallback` thread. Each signals an event, and the main thread waits 10 s for it.
       - It returns `0x5107` if all pass, or the failing check's number otherwise.
     - New tests in `tests/host.rs`:
       - `a_program_finds_its_data_in_slot_zero_on_every_kind_of_thread`: stdout is `program returned 20743\n`.
       - `a_missing_dll_is_reported_and_planted_copies_are_not_loaded`: copy only `retax.exe` to `root/bin/`. Put `not a dll` files named `retax_child.dll` in the current folder and the program's folder. Expect stderr `error: retax_child.dll is missing beside retax.exe\n`, exit 1, and the temp folder empty.
       - `a_planted_dll_in_the_current_or_program_folder_is_not_loaded`: copy `retax.exe` and `retax_child.dll` to `root/bin/`, plant the same two files, and run `basic.exe`. Stdout equals what `the_test_program_returns_its_result_and_its_folder_is_not_written` expects.
       - `a_dll_that_cannot_be_loaded_is_reported`: a garbage `retax_child.dll` beside a copied `retax.exe` gives stderr `error: cannot load retax_child.dll\n` and exit 1.
   - Interface:
     - `run_child(folder, program, options, in_slot_zero: bool) -> u8` passes the flag into `LoadOptions`. `command` passes `false` for `run-child`, and `retax_child_main` passes `true`.
     - In `run_parent`, after the temp-folder check: `let dll = env::current_exe()?.with_file_name(CHILD_DLL)`. If it is not a file, give `error: retax_child.dll is missing beside retax.exe` and exit 1. No folder is created.
     - In `run_in_folder`:
       1. Read the program with `read_limited(file, 0, MAX_FILE_LEN, "program")`. Then `program_tls(&bytes)`. A read or plan error gives `None`.
       2. `host_exe(plan.as_ref(), &dll)`, written with `File::create_new(folder.join("retax-host.exe"))`. A failure gives `Err("cannot write the host program: …")`.
       3. `quiet_crash_dialogs()`, which the host inherits, so that a DLL that is not a program raises no box. Then
          `Command::new(host).args(child_args(..))`.
       4. If the status has no `loaded` line and the code is `Some(HOST_LOAD_FAILED)`, give `Err("cannot load retax_child.dll")`.
   - Reuse: `child_args`, `classify`, `remove_run_folder` (its retries cover the host image still being mapped), `read_limited`, `titles::copy_title`.
   - Blocked by: 1, 2, 3, 4.
   - Unsafe: no new unsafe code.
   - Checks:
     - `cargo test -p retax` passes, with every existing `run`, `graphics`, `xmem`, `stop_on_missing` and `test_dlls` expectation unchanged.
     - `cargo test --locked --release -p retax --test run --test graphics --test xmem --test stop_on_missing --test host --test system_dlls` passes.
     - fmt and clippy pass for `test-titles/basic`.

6. **ADR 0008 and the roadmap**
   - Files:
     - Create `docs/decisions/0008-host-program-and-slot-zero.md`
     - Modify `docs/decisions/0003-child-process-and-helper-dll.md` (one status line: "Partly superseded by 0008: the child and the program's per-thread data")
     - Modify `docs/roadmap.md`
   - Interface: the ADR content listed below. The roadmap marks slice 7 done and says the next step is the owner's `--stop-on-missing` run.
   - Reuse: `docs/decisions/0001-template.md`.
   - Blocked by: 5.
   - Check:
     - `bash .github/scripts/test-check-roadmap.sh` passes.
     - The owner runs their own program with `retax run --stop-on-missing` and confirms it gets past start-up. Nothing from that run is written down.

## Failure modes no step's main test covers (each has a test in its owning step)

1. **The host's stack is smaller than today's child stack,** so a deep program overflows. Step 4 compares `retax.exe`'s `SizeOfStackReserve` with `HOST_STACK_RESERVE`.
2. **A panic in the DLL becomes a fail-fast `0xC0000409`** instead of today's exit 101. Step 2's `child_exit_turns_a_panic_into_101` covers it.
3. **An `ImageBase` that is not 64 KiB aligned** gets rounded down by `VirtualAlloc`, so the program would sit at the wrong address. Step 3's unaligned `at` test covers it.
4. **A non-ASCII install path is encoded wrongly** in the host. Step 4's `dll-ü` folder test covers it.
5. **An old or foreign `retax_child.dll` without the export** gets called anyway. Step 4 tests the missing export, and step 5 tests a garbage DLL. Both give `HOST_LOAD_FAILED` and a message.

## Self-check against the acceptance criteria

| Criterion | Where |
|---|---|
| test, clippy, fmt, the test crates, CI | every step's gates; CI release line in steps 1, 2 and 5 |
| slot 0 on the main thread, a started thread and a pool thread, with zeroed values and a pointer into the program | step 5, `slot_zero.exe` |
| a program with no per-thread data runs | step 3's `slot_zero_load`; step 5 keeps `a_program_that_returns_has_its_result_reported_and_its_folder_is_not_written` (a hand-made program with no TLS) |
| a DLL beside the program finds its data through its index | step 5 keeps `basic`'s lower-DLL checks (`the_test_program_returns_its_result…`) |
| existing `retax run` tests pass with the same output | step 5 check |
| end calls on `ExitProcess` | step 1, re-run in step 5 |
| `retax.exe` and the DLL import only system DLLs | step 2's `system_dlls`; the host's imports in step 4 |
| DLL missing gives a message and exit 1; planted files are not loaded | step 5 |
| ADR 0008, ADR 0003 note, roadmap | step 6 |
| owner's run | step 6 |

## Main risks

- **Cargo does not put the cdylib beside the exe** for some command. Step 2's existence test runs in both debug and release CI. Back out by reverting step 2; nothing uses the DLL before step 5.
- **The order of the callback at `ExitProcess` changes.** Step 1's guard is written before the move. The existing thread-event tests stay unchanged. ADR 0008 records the new detach order. Back out by reverting step 5, which restores the old child path whole, because steps 2 to 4 only add code.
- **The preferred address is taken in the host,** for example by ASLR placing the host or the DLL there. The run is refused and names the address. This is tested in step 3. The owner's run shows whether it happens in practice.
- **Security software blocks `retax-host.exe` in the temp folder.** The write or start fails, and the run is refused with a message. This is accepted, as for helper DLLs.
- **A mistake in the generated exe or in `check_slot_zero`.**
  - The code bytes are pinned by a unit test, and step 4 runs the real host.
  - Every read in `check_slot_zero` is bounds-checked against the header page and `SizeOfImage`.
  - A template that differs is refused before any program code runs. That includes TLS data that overlaps an import slot.

## Decisions for an ADR (`docs/decisions/0008`)

- The host program replaces the second copy of `retax.exe` under `retax run`. Its layout, base, subsystem and imports are as in step 4.
- `retax_child.dll` sits beside `retax.exe` and exports `retax_child_main`. It is loaded by full path with flags `0x900`. `HOST_LOAD_FAILED` (exit code 5) is reported when it cannot be loaded.
- In ADR 0003, two things are replaced: the program's per-thread data now comes from the host's slot 0, not a helper DLL, and the program is placed at its preferred base. Helper DLLs remain for DLLs beside the program and for `run-child`.
- `run-child` stays as an internal command in `retax.exe` with the helper slot. Only tests use it.
- retax's TLS callback now lives in a dynamically loaded DLL. At `ExitProcess`, DLLs loaded after it detach first. Windows' check that the exe gets slot 0 runs on every run.
- The run folder now also holds an executable, and the trust note of ADR 0003 extends to it. Unlike a helper DLL, it is
not held open and read back before it starts.
- Rust's own start-up does not run in the DLL: a panic names the thread `<unnamed>`, and a stack overflow prints no
line. The exit code still shows a crash.
- `cargo test` does not put the DLL beside `retax.exe`; the tests build it there.

ctx7: I queried `/websites/doc_rust-lang_cargo` twice. It confirmed the `crate-type` list and that all other targets depend implicitly on the lib target. It did not answer whether cargo copies the cdylib into `target/<profile>/` for each command, or anything about filename collisions. Step 2's checks prove those two instead.
