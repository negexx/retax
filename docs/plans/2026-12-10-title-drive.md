# Plan: the title drive `G:`

Spec: `docs/specs/2026-12-10-title-drive.md`. Mode: critical (it guards the program's folder).

Plan check: claude-opus-5-5, 1 blocker fixed (handles opened on `G:` could lead to a write; steps 2, 4 and 6), and its minor findings taken into steps 1, 2, 4, 6 and 7.

From Git Bash, put the MSVC linker folder first on `PATH` before every cargo command, as `.claude/CLAUDE.md` says. `$C` stands for that prefix.

## Two choices that tighten the spec

Both are now in the spec; the ADR records them.

- `fopen` and `_wfopen` are answered only for a mode on an allow list (`r`, then only `b t c n N S R`, then an optional `,ccs=` part), not for every `r` mode without `+`. ucrt's `D` flag (`rD`) deletes the file when it is closed.
- A `G:` path that cannot be mapped is refused like a write (`ERROR_ACCESS_DENIED` or `EACCES`): a failed normalization, or a result no longer under `G:\`, such as a device name.

## Approach

The new crate `crates/retax-files` holds one `extern` stand-in for each covered function, with the real function's signature, a public path rule `route` and `install(folder)`. A stand-in reads at most six units of the path, without allocating, to decide whether it is on `G:`. If not, the real call is its last action and it returns that result, so no code runs between that call and the return, and `GetLastError` and `errno` stay as the real function left them.

On `G:`, a call that could write is refused before any path work. A read is mapped with `GetFullPathNameW` and then called on the program's folder. `GetLastError` is saved after the real call and set again after the buffers are dropped.

- Windows functions are called through `windows-sys`. The loader rewrites only the import slots of the program and of the DLLs beside it, so `retax_child.dll`'s own imports reach Windows.
- C runtime functions are called through pointers resolved once from the System32 `ucrtbase.dll` (`LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_SYSTEM32`, then `GetProcAddress`). The static C runtime in `retax_child.dll` is another runtime with its own `errno` and `FILE` objects.
- A refusal writes ucrtbase's `errno` through `_errno()`.
- `child_steps` calls `retax_files::install(program_folder(program))` before `load_program`. `install` makes the path absolute, stores it as UTF-16 in a `OnceLock` and resolves the ucrtbase pointers.

Rejected: normalizing by text in Rust (Windows' rules would be copied by hand); `raw-dylib` against `ucrtbase` (the names clash with the static `fopen`); calling the `A` function again with a narrow mapped path (the folder may not fit the ANSI code page, so narrow `G:` paths are widened and answered by the `W` function); a separate test program crate (a bin in `test-titles/xmem` needs no new CI format or lint steps).

## Steps

### 1. The crate and the path rule, test first

- Files: Modify `Cargo.toml` (member `crates/retax-files`). Create `crates/retax-files/Cargo.toml` (`windows-sys` features `Win32_Foundation`, `Win32_Storage_FileSystem`, `Win32_Security`, `Win32_System_LibraryLoader`, `Win32_Globalization`), `crates/retax-files/src/lib.rs`, `crates/retax-files/src/path.rs`, `crates/retax-files/tests/path.rs`.
- Interface:
  - `pub enum Route { Windows, Title(Vec<u16>), Refused }`
  - `pub fn route(path: &[u16], folder: &[u16]) -> Route`. `path` has no NUL; `folder` is absolute without a trailing `\`; `Title` is NUL-terminated. Drop one leading `\\?\`, `\\.\` or `\??\` (ledger ruling of step 1). If the next two units are not `G`/`g` and `:`, give `Windows`. Else call `GetFullPathNameW` on the rest (once for the size, once for the text). If the result starts with `G:\` in either case, give `folder` + `\` + what follows. Else, or if the call fails or the second call asks for a larger buffer, give `Refused`.
  - `pub(crate) unsafe fn on_title_drive(path: *const u16) -> bool`: null gives false; reads at most 6 units, stops at NUL, no allocation.
  - `pub(crate) unsafe fn on_title_drive_narrow(path: *const u8) -> bool`: the same on bytes.
- Reuse: none found after searching `GetFullPathNameW|path::absolute|encode_wide`. New API: look up `GetFullPathNameW` with ctx7.
- Blocked by: none.
- Check: `$C cargo test -p retax-files --test path`. `G:\a`, `g:/a`, `\\?\G:\a`, `\\.\G:\a`, `\??\G:\a`, `G:a` map under the folder; `G:\..\a` gives `folder\a`; `G:\` gives `folder\`; `C:\a`, `GG:\a`, the empty path and `G` give `Windows`. For each of these paths `on_title_drive` and `route` agree on whether it is on the drive.

### 2. `install` and the reading stand-ins of Windows, test first

- Files: Create `crates/retax-files/src/kernel.rs`, `crates/retax-files/tests/common/mod.rs`, `crates/retax-files/tests/read.rs`. Modify `crates/retax-files/src/lib.rs`.
- Interface:
  - `pub fn install(folder: &Path) -> Result<(), String>`; a second call gives `Err`. A trailing `\` of the absolute folder (a drive root) is removed.
  - `pub unsafe extern "system" fn` `create_file_w`, `find_first_file_w`, `get_disk_free_space_ex_w`, `get_file_attributes_a`, `get_file_attributes_w`, `get_file_attributes_ex_w`, each with the signature of the Windows function it answers.
  - `get_file_attributes_a`: a narrow `G:` path is widened with `MultiByteToWideChar` (`CP_ACP` if `AreFileApisANSI()`, else `CP_OEMCP`; `MB_ERR_INVALID_CHARS`), then answered by `GetFileAttributesW`. A failed conversion is refused.
  - `fn title_folder() -> Option<&'static [u16]>`; when unset, every `G:` path is `Refused`.
  - `fn call_mapped<T>(mapped: Vec<u16>, call: impl FnOnce(*const u16) -> T) -> T`: saves `GetLastError` after `call`, drops `mapped`, sets it again.
  - `fn refuse<T>(failure: T) -> T`: `SetLastError(ERROR_ACCESS_DENIED)`, then `failure`.
  - `create_file_w` answers a `G:` call only when `access & !READ_RIGHTS == 0` (`READ_RIGHTS` = `GENERIC_READ | FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_READ_EA | READ_CONTROL | SYNCHRONIZE`), `disposition == OPEN_EXISTING` and `flags & FILE_FLAG_DELETE_ON_CLOSE == 0`; else it refuses before mapping. A call that is answered keeps only `FILE_SHARE_READ` of its share mode and drops `FILE_FLAG_BACKUP_SEMANTICS` from its flags.
  - Test helpers: `fn title() -> &'static Path` builds once per process `root/title` with `retax-files-test-data.bin`, `sub/retax-files-test-inner.bin` and the empty folder `retax-files-test-empty`, puts a different `root/retax-files-test-data.bin` beside it and calls `install`. `fn snapshot(folder: &Path) -> BTreeMap<String, (u32, Option<Vec<u8>>)>` records every file and folder with its attributes and each file's bytes.
- Reuse: `std::path::absolute`; `SetLastError`/`GetLastError` as in `crates/retax-xmem/src/os.rs`. `file_bytes` in `crates/retax/tests/common` covers files only, so `snapshot` is new. New API: look up `MultiByteToWideChar` and `AreFileApisANSI` with ctx7.
- Blocked by: 1.
- Check: `$C cargo test -p retax-files --test read`. Each function reads `G:\` paths in both slash directions and letter cases, and `G:\..\retax-files-test-data.bin` gives the title's bytes. For an existing and a missing path outside `G:`, with `SetLastError(0xDEAD)` before each call, the stand-in and the real function give the same result and `GetLastError`. A null name passes through. For the two functions that return a handle, parity compares valid or not, the find data and `GetLastError`. On a handle from `G:`, `ReOpenFile` with `GENERIC_WRITE` fails, also when the open asked to share write and delete. Opening `G:\` and `G:\sub` with `FILE_FLAG_BACKUP_SEMANTICS` fails.

### 3. The writing stand-ins of Windows, test first

- Files: Modify `crates/retax-files/src/kernel.rs`. Create `crates/retax-files/tests/write.rs`.
- Interface: `pub unsafe extern "system" fn` `create_directory_w`, `delete_file_w`, `remove_directory_w`, `set_file_attributes_w`, `move_file_ex_w`, with the Windows signatures. `move_file_ex_w` is refused if either path is on `G:`; a null new name is not. A refusal gives `refuse(0)` (`refuse(INVALID_HANDLE_VALUE)` for `CreateFileW`) and never maps the path.
- Reuse: `refuse`, `on_title_drive`.
- Blocked by: 2.
- Check: `$C cargo test -p retax-files --test write`. Every case gives `ERROR_ACCESS_DENIED` with `snapshot(title())` unchanged:
  - `CreateFileW` with each of `GENERIC_WRITE`, `GENERIC_ALL`, `MAXIMUM_ALLOWED`, `DELETE`, `FILE_WRITE_ATTRIBUTES`, `WRITE_DAC`, `FILE_APPEND_DATA`; read rights with `OPEN_ALWAYS`, `CREATE_NEW`, `CREATE_ALWAYS`, `TRUNCATE_EXISTING`, or `FILE_FLAG_DELETE_ON_CLOSE`.
  - `DeleteFileW` and `SetFileAttributesW` on the data file, also as `\\?\g:/...` and `G:\..\...`.
  - `RemoveDirectoryW` on the empty folder; `CreateDirectoryW` of a new name.
  - `MoveFileExW` with `G:` as source, as destination, and with a null destination and `MOVEFILE_DELAY_UNTIL_REBOOT`.
  - Outside `G:`, in twin scratch folders, each writing function matches the real one (create twice, delete twice, move onto an existing name with and without `MOVEFILE_REPLACE_EXISTING`).
  - So that a broken refusal reaching a real `G:` drive harms nothing, every create targets `G:\retax-files-test-absent\<name>` and every delete, change or move names a `retax-files-test-` file.

### 4. The C runtime stand-ins, test first

- Files: Create `crates/retax-files/src/crt.rs`, `crates/retax-files/tests/crt.rs`. Modify `crates/retax-files/src/lib.rs`.
- Interface:
  - `struct Ucrt` of the ucrtbase pointers `fopen`, `wfopen`, `wfsopen`, `wstat64`, `remove`, `errno`, in a `static UCRT: OnceLock<Ucrt>` that `install` fills. A stand-in called before `install` writes one line to stderr and aborts.
  - `pub unsafe extern "C" fn fopen(name: *const c_char, mode: *const c_char) -> *mut c_void`: a narrow `G:` path is widened with `CP_ACP`, the mode as ASCII, then answered as `wfopen` answers it. A failed conversion is refused.
  - `pub unsafe extern "C" fn wfopen(name: *const u16, mode: *const u16) -> *mut c_void`: an answered `G:` open calls ucrt's `_wfsopen` with `_SH_DENYWR` (0x20), so the file is not shared for writing.
  - `pub unsafe extern "C" fn wstat64(name: *const u16, buffer: *mut c_void) -> i32`
  - `pub unsafe extern "C" fn remove(name: *const c_char) -> i32`, refused on `G:`.
  - `pub(crate) fn read_only_mode(mode: &[u16]) -> bool`: leading spaces, `r`, then only `b t c n N S R`, then optionally `,`, spaces and `ccs=` with ASCII letters, digits or `-`. A null mode on `G:` is refused.
  - A refusal writes `EACCES` (13) through `errno()` and returns null or -1. It does not touch `GetLastError`.
- Reuse: the `LOAD_LIBRARY_SEARCH_SYSTEM32` pattern of `load_system_library` in `crates/retax-loader/src/imports.rs` (private, so the pattern is repeated); `call_mapped`.
- Blocked by: 2.
- Check: `$C cargo test -p retax-files --test crt`. `fopen` and `_wfopen` with `rb` on `G:` paths read the title's bytes through ucrt's `fread`; `_wstat64` gives the file's size. `w`, `a`, `r+`, `rD`, `rT`, `wx`, ` w`, `r,ccs=UTF-8+`, a null mode and `remove` give `EACCES` with the snapshot unchanged. `ReOpenFile` with `GENERIC_WRITE` fails on the handle under a `FILE*` from `G:` (`_get_osfhandle`). Outside `G:`, with `errno` set to a sentinel, stand-in and ucrt function give the same result and `errno`; `remove` on twin scratch files.

### 5. The stand-in table and the folder in the child, test first

- Files: Modify `crates/retax-files/src/lib.rs`, `crates/retax/Cargo.toml`, `crates/retax/src/stand_ins.rs`, `crates/retax/src/run.rs`.
- Interface:
  - `pub fn functions() -> Vec<(&'static str, &'static str, usize)>`, (library, name, address): 26 rows, the 10 `file-l1-1-0` functions and `MoveFileExW`, each under its `api-ms-win-core-*` name and under `kernel32.dll`, and the 4 C runtime functions under their `api-ms-win-crt-*` names.
  - `stand_ins::table()` extends with `files()`, shaped as `graphics()`. Update the module doc, which lists the exceptions.
  - `child_steps` calls `retax_files::install(program_folder(program))` after the stop hooks and before `load_program`; an error gives `Stop { code: 3, text: format!("cannot set up the title drive: {err}") }`.
- Reuse: `graphics()`, `program_folder`.
- Blocked by: 3, 4.
- Check: `$C cargo test -p retax --lib stand_ins`, with the new test `every_covered_file_function_is_answered_by_retax_files`: each of the 26 pairs appears exactly once with the address from `retax_files`.

### 6. The end-to-end test program and test, test first

- Files: Create `test-titles/xmem/src/bin/title_drive.rs`, `crates/retax/tests/title_drive.rs`. Modify `.github/workflows/ci.yml` (add `--test title_drive` to the release end-to-end step), and `test-titles/xmem/Cargo.lock` only if cargo changes it.
- Interface:
  - `no_std`/`no_main` as `dstorage.rs`, importing through `raw-dylib`: from `api-ms-win-core-file-l1-1-0` the ten functions and `ReadFile`, `FindNextFileW`, `FindClose`, `CloseHandle`; `MoveFileExW` from `l2-1-0`; `fopen`, `_wfopen`, `fread`, `fclose` from `api-ms-win-crt-stdio-l1-1-0`; `_errno` from `api-ms-win-crt-runtime-l1-1-0`; `_wstat64`, `remove` from `api-ms-win-crt-filesystem-l1-1-0`; `GetLastError` from `kernel32`.
  - Returns `PASS` (0x600D) or the number of the first failed check: each reading function on `G:\`, `g:/`, `\\?\G:\`; `G:\..\` + the data file name gives the title's bytes; each writing function refused; `GetFileAttributesW` of a missing relative name gives `ERROR_FILE_NOT_FOUND`. It keeps a `static CHECKS` read by a volatile load, as `dstorage.rs`, so the image has base relocations.
  - The test builds `root/title` with the program (`copy_xmem_title`) and the files of step 2 (it includes `crates/retax-files/tests/common/mod.rs` through `#[path]`), puts a different data file in `root`, runs `retax run`, and asserts `program returned 24589`, empty stderr, no run folder left and an unchanged snapshot.
- Reuse: `fresh_dir`, `temp_folder`, `title_folder`, `copy_xmem_title`, `entries`; `test-titles/xmem/src/common.rs`.
- Blocked by: 5.
- Check: `$C cargo test -p retax --test title_drive` gives 1 passed; `$C cargo clippy --locked --manifest-path test-titles/xmem/Cargo.toml --target-dir target/test-title-lint -- -D warnings` and `cargo fmt --manifest-path test-titles/xmem/Cargo.toml -- --check` pass.

### 7. ADR, roadmap and the full gate

- Files: Create `docs/decisions/0010-title-drive-through-stand-ins.md`. Modify `docs/roadmap.md`, `docs/specs/2026-12-10-title-drive.md` (status approved).
- ADR 0010, in the shape of ADR 0009: stand-ins on imports with exact pass-through; `G:` read-only and mapped to the program's folder; the mode allow list and the unmappable-path refusal; no write sharing and no folder handle on `G:`; the code pages of narrow paths (`GetFileAttributesA` uses the file functions' page, `fopen` uses `CP_ACP`); a DLL beside the program with a covered library's name is not covered; the storage factory slice reuses `route`.
- Roadmap: slice 9 under "Slices done"; stage 3 gains the title drive; next is files opened through the storage factory of `XCRDAPI.dll`, with the same path rule.
- Blocked by: 6.
- Check: `$C cargo check --workspace --all-targets && $C cargo test --workspace && $C cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --all -- --check`, then `$C cargo test --locked --release -p retax --test title_drive`.

## Risks

| Risk | How it shows | Back out |
|---|---|---|
| A stand-in changes a call that is not on `G:` | The parity tests of steps 2 to 4 and the existing end-to-end tests | Drop `files()` from `table()`: every import reaches Windows again |
| A refusal bug sends a write to a real `G:` drive | The write tests see another error than `ERROR_ACCESS_DENIED`; they name only test files and missing parents | The same |
| The loader does not resolve `fread`, `fclose` or `_errno` from the `api-ms-win-crt-*` names | The step 6 run fails with a missing import | Import them from `ucrtbase` in the test program |
| ucrtbase's stdio is not ready for a program without its own C runtime | A crash or null `FILE*` in step 6 | The same |

## Review focus

1. A narrow `G:` path under a UTF-8 C locale is widened with `CP_ACP`, so a non-ASCII name could map wrong. Reads only.
2. `\\.\G:\`, `\??\G:\` and `\\localhost\G$\` pass through to a real `G:` drive.
3. Device names such as `G:\NUL` are refused or mapped, depending on the Windows version. Reads only.
4. Reading may update last-access times, which the snapshot does not compare.
5. A mapped path over 260 characters fails, as the spec accepts. No test pins the error.

ctx7 lookups for the implementer: `GetFullPathNameW`, `MultiByteToWideChar`, `AreFileApisANSI`, and the mode characters of ucrt's `_wfopen`.
