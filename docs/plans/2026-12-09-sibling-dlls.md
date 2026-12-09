# Plan: DLLs beside the program (`retax run` slice 3)

Spec: `docs/specs/2026-12-09-sibling-dlls.md`, approved 2026-12-09. Issue #5. Mode: critical (unsafe loader code). Branch `ultraflow/sibling-dlls`.
Status: approved by the owner on 2026-12-09.
Plan check: opus, 4 blockers and 3 majors fixed after approval (steps 3, 4, 7, 9, 10, 11, 12; minors in 6, 8, 13 to 16); see the ledger rulings. Written by the planner (Opus 5.5); the orchestrator amended step 5 and step 9 to check every export of a DLL (spec criterion), and marked the two places where the plan reads the spec more narrowly (see "Notes").

## Open questions

None block the start. Step 1 settles four facts about Windows before any code relies on them. Each has a default below. If step 1 or step 4 finds a different answer, the orchestrator changes the order function in step 11 and the run in step 12, and records the change in the ledger and in ADR 0004.

## Approach

retax maps every DLL itself, the way it maps the program. A new public `load_with_libraries` takes the program's bytes and a library finder supplied by the caller. Five phases:

1. Discover the modules and put them in dependency order (`modules.rs`).
2. Check every module.
3. Resolve every import to a symbolic target, an address or (module, RVA), before anything is reserved.
4. Reserve every module, write every image, protect every image, register every exception table.
5. `Loaded::run` gives the start calls in dependency order, opens thread events, runs the program, and gives the end calls in reverse order.

The thread-event forwarder keeps a list of modules and a count of how many have started. Process detach (from `run` or from `ExitProcess`) goes only to the modules that have started. The existing `load` and `forward_thread_events` stay as one-module wrappers, so the roughly 30 call sites and tests that use them do not change.

Rejected: changing `load`'s signature everywhere (touches every loader test, adds nothing); having the loader read files (spec: it works on bytes, and tests stay on byte maps); merging DLL routines into the program's routine list (order, start failure and the started count cannot be expressed); a `retax-pe` change for forwarders (a forwarder is visible because its RVA lies inside export directory 0); using Windows' loader for the order probe as a design (kept only as a test that pins Windows' behaviour, step 4).

## Decisions the plan makes (none reopens the spec)

- **Finder:** `pub type FindLibrary<'a> = dyn FnMut(&str) -> Result<Option<Vec<u8>>, String> + 'a;`. `Ok(None)` means not beside the program; `Err(reason)` means the library is refused. Called only with plain names (`is_plain_library_name`, which now also rejects `.` and `..`), at most once per name, ignoring ASCII case.
- **The command's finder (step 13):** lists the program's folder once; matches ASCII-case-insensitively; skips non-UTF-8 names; more than one match is refused; a match that is the program's own file is refused as a loop (the loader has no file names, so this check lives in the finder); a match that is not a regular file is refused, not skipped, so it never falls back to a stand-in or Windows; checks size from metadata (over 1 GiB refused), then reads at most 1 GiB with `read_limited`.
- **256 modules** counts the program: the program plus 255 DLLs.
- **Errors:** new `LoadError` variants `InModule { module, error }` (every line of the inner error prefixed `{module}: `), `Several(Vec<LoadError>)` (one error per line), `StartFailed(String)` ("the start routine of {module} reported failure"). The program's own problems print as today, with no prefix. Module names are import names, escaped with the existing `escape_control`. One problem returns the bare error, so every current test keeps its text.
- **"Every problem"** means each module's first structural refusal (`check_library`, the entry, the plan and the table checks) plus every missing import of every module. A broken module is not also listed as missing in the modules that import it.
- **Exports:** `check_library` refuses a DLL with any export whose RVA lies outside `SizeOfImage` (forwarder RVAs, which lie inside the export directory, are exempt).
- **Start failure status:** a start failure happens after the child has written `loaded`. The child writes a `not started` status line and exits with 3; `classify` reads a complete `not started` line as `NotLoaded`.
- **Reserved argument (step 1 confirmed non-null for imported DLLs):** a DLL's entry point gets a pointer to a zeroed, 16-byte-aligned block of 1232 bytes (x64 `CONTEXT` size), leaked per run, at process attach and at the process detach that ends the run. Thread events get null. TLS callbacks always get null (Microsoft: "should be set to zero"), and so do the program's own routines, as today.
- **Test DLLs:** `test-titles/lower` builds `retax_test_lower.dll`; `test-titles/upper` builds `retax_test_upper.dll`. Each is its own workspace, no C runtime, `opt-level = 3`, `panic = "abort"`, `cdylib`, `/ENTRY:dll_start`. `PASS` stays `0x600D` (24589).

## Rules for every step

- Test first: write the failing test, run it, see it fail, then write the code.
- In Git Bash use the MSVC `PATH` prefix from `.claude/CLAUDE.md`.
- Every step ends with `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` passing.
- Steps that touch `test-titles/*` also run `cargo fmt --manifest-path test-titles/<crate>/Cargo.toml -- --check` and `cargo clippy --locked --manifest-path test-titles/<crate>/Cargo.toml --target-dir target/test-title-lint -- -D warnings` for every test crate.
- One commit per step. Commit every `Cargo.lock` that changes (CI uses `--locked`).
- Workspace lints apply: no `unwrap`, `expect`, indexing or unchecked arithmetic outside tests. In `retax-loader`, each `unsafe {}` block holds one operation with a `// SAFETY:` comment, and each `unsafe fn` has `# Safety`. Messages contain no paths or file contents.
- Written from scratch. No game data and no real game file names; synthetic names only.
- A successful load claims the process: every test that loads successfully is the only successful load in its test file.
- Routing: implementer Haiku 5.5 (Sonnet after two failures). Steps marked **(logic)** get a Haiku 5.5 review. GPT-6.2 Sol reviews the branch.

## Steps

1. **Settle the Windows facts (research only, no code).**
   - Files: none. Record answers in the ledger (`docs/plans/2026-12-09-sibling-dlls.progress.md`) and amend this plan's defaults.
   - Ask the researcher agent, or run ctx7 (`npx ctx7@latest library`, then `docs`), on Microsoft Learn's "DllMain callback function", "Dynamic-Link Library Entry-Point Function" and the PE format page's TLS callback section. One concept per query, no project names.
   - Q1: the reserved argument at process attach for a static import (default non-null), and what TLS callbacks receive.
   - Q2: order of TLS callbacks and the entry point (default: TLS callbacks first, at attach and at detach).
   - Q3: thread attach and detach order across DLLs and the program (default: attach in start order, program last; detach in reverse).
   - Q4: a failed process attach (default: the failing DLL gets no detach; the already started DLLs get a detach in reverse order with a non-null reserved argument; the reserved argument at detach at process end is non-null).
   - Also confirm that windows-sys 0.101 has `LOAD_WITH_ALTERED_SEARCH_PATH` in `Win32_System_LibraryLoader` (step 4). (Plan check: it exists, `LibraryLoader/mod.rs:137`.)
   - Blocked by: none.
   - Check: the ledger has one line per question naming its source, or "not stated; step 4 probes it".

2. **Two helper DLLs on two threads (early check of the spec's risk).**
   - Files: Modify `crates/retax-loader/tests/helper_load.rs`.
   - The test loads two helpers with different templates in one process and checks that the slots differ, that each template is right on the loading thread and on a new thread, and that the two do not share data.
   - Reuse: `load_helper`, `HelperTls::data_on_this_thread`, the file's folder helpers.
   - Blocked by: none. May run in parallel with step 3.
   - Check: `cargo test -p retax-loader --test helper_load` passes. If it fails, stop: the per-DLL helper approach does not hold.

3. **Test DLL crates, a shared build helper, and CI.** (no loader logic)
   - Files: Create `test-titles/lower/{Cargo.toml,Cargo.lock,build.rs,src/lib.rs}`; Create `test-titles/upper/{Cargo.toml,Cargo.lock,build.rs,src/lib.rs}`; Create `crates/retax-loader/tests/common/titles.rs`; Modify `crates/retax-loader/tests/common/mod.rs` (`pub mod titles;`); Modify `crates/retax/tests/common/mod.rs` (`test_program()` returns `titles::built().join("basic.exe")`; includes `titles.rs` with `#[path]`); Create `crates/retax/tests/test_dlls.rs`; Modify `.github/workflows/ci.yml` (fmt and clippy steps for `lower` and `upper`).
   - Interface: `pub fn built() -> &'static Path` builds `basic`, `lower` and `upper` once (`--release --locked --target x86_64-pc-windows-msvc`, same `--target-dir`) and returns the shared release folder. `pub fn copy_title(dest: &Path)` copies `basic.exe`, `retax_test_lower.dll`, `retax_test_upper.dll`.
   - `lower`: imports `GetStdHandle`, `WriteFile`, `GetCurrentThreadId` from kernel32 (raw-dylib). At process attach its entry prints `retax_test_lower: start` and takes sequence number 1 from its own `lower_next_sequence`; at process detach it prints `retax_test_lower: stop`. Its TLS callback prints `retax_test_lower: tls start` and `retax_test_lower: tls stop` at process attach and detach. The entry and the TLS callback each append `(thread id, routine id, reason)` to one 64-entry atomic log on every thread attach and detach, through `lower_log_push` (routine ids: 1 = lower's TLS callback, 2 = lower's entry, 3 = upper's entry, 99 = the test binary's own callback in step 4); the position in the log is the order. Per-thread data as in `basic` (`.tls` sections, `_tls_used`, value `0x7E57_DA7A_0000_0001`, a stored pointer). Exports by name: `lower_value() -> u32` (0x10E5), `lower_next_sequence() -> u32`, `lower_tls_address() -> usize`, `lower_tls_value() -> u64`, `lower_relocated() -> u32` (1 if the stored pointer reads right and the DLL is not at its preferred base), `lower_log(out: *mut [u32; 3], max: u32) -> u32`, `lower_log_push(thread_id: u32, routine: u32, reason: u32)`.
   - `upper`: imports `lower_value`, `lower_next_sequence` and `lower_log_push`; its entry appends its thread events (routine id 3) to the shared log through `lower_log_push`. Its entry prints `retax_test_upper: start` and `retax_test_upper: stop`, and takes a sequence number from `lower_next_sequence` at attach. Exports `upper_named() -> u32` (`lower_value() + 1`); ordinal 2 with no name, `upper_by_ordinal() -> u32` (0x0D02), via an MSVC `/EXPORT:sym,@2,NONAME` link argument in `build.rs` (if `link.exe` keeps the name too, the check below fails and the implementer reports before trying another mechanism); `upper_sequence() -> u32`; `upper_call(f: extern "system" fn() -> u32) -> u32`, which calls `f` and keeps its own frame.
   - Reuse: `test-titles/basic/{Cargo.toml,build.rs}` lint and profile blocks (the DLL crates use `cargo:rustc-link-arg-cdylib`, where `basic` uses `-bins`); `basic`'s `tls()` and printing pattern; `test_program()`'s build command (its return type becomes `PathBuf`; the callers accept either). Before writing the link arguments, look up the MSVC `/EXPORT` option with `NONAME` and rustc's `cdylib` link-arg handling with ctx7 and name what was checked (CLAUDE.md).
   - Blocked by: none.
   - Check: `cargo test -p retax --test test_dlls` passes. The test parses both DLLs with `retax_pe` and asserts: DLL flag set and relocations present; `lower` has a TLS directory with one callback; `upper` imports `retax_test_lower.dll`; `upper` exports `upper_named` and `upper_call` by name and ordinal 2 with empty `names`. Test-crate fmt and clippy pass.

4. **Pin Windows' own order with the test DLLs.** (logic)
   - Files: Create `crates/retax-loader/tests/windows_order.rs`.
   - The test reruns its own binary as a child (`--exact child --nocapture`, with an env var). The test binary carries its own `.CRT$XLB` callback (routine id 99) that, once the child has stored `lower_log_push`'s address in an atomic, calls it for thread attach and detach. The child loads `upper` from `built()` with `LoadLibraryExW(path, null, LOAD_WITH_ALTERED_SEARCH_PATH)`, starts and joins one `std::thread`, reads `lower_log` through `GetProcAddress` filtered to that thread's id, prints the log, and calls `std::process::exit(0)`. The parent asserts the stdout line order for Q2 (TLS against entry at attach and at process-exit detach), for Q3 between the two DLLs, and for the program's place among them (the test binary's callback, id 99, stands for the program). Lines printed at process start and exit show the process-level order.
   - Reuse: `titles::built`; windows-sys items the crate already enables.
   - Blocked by: 1, 3.
   - Check: `cargo test -p retax-loader --test windows_order` passes. Its asserted order is the one steps 11 and 12 implement. If it differs from step 1's default, the orchestrator amends those steps before step 11.

5. **`check_library`.** (logic)
   - Files: Modify `crates/retax-loader/src/checks.rs`; Modify `crates/retax-loader/src/lib.rs`; Modify `crates/retax-loader/tests/checks.rs`.
   - Interface: `pub fn check_library(pe: &PeFile) -> Result<(), LoadError>` runs checks 2 to 10 of `check_supported`; in place of check 1 it requires `IMAGE_FILE_DLL` ("the file is not a DLL"); it also refuses an export whose RVA is at or past `SizeOfImage` unless the RVA lies inside the export directory (a forwarder), as `OutOfBounds("export")`. `pub fn library_entry_rva(pe: &PeFile) -> Result<Option<u32>, LoadError>`: RVA 0 gives `None`; an RVA at or past `SizeOfImage` gives `OutOfBounds("entry point")`. `check_supported` keeps its behaviour and order; shared checks move into a private helper.
   - Reuse: `check_supported`, `entry_rva`.
   - Blocked by: none. May run in parallel with steps 2, 3 and 7.
   - Check: `cargo test -p retax-loader --test checks` passes, with new tests: a DLL accepted; a program refused as not a DLL; a DLL without relocations, with delay imports, with relocation type 3, or not x64 (the parse error) each refused; an export outside the image refused; a forwarder export accepted; entry 0 giving `None`.

6. **New `LoadError` variants.**
   - Files: Modify `crates/retax-loader/src/error.rs`; Modify `crates/retax-loader/src/imports.rs` (`escape_control` becomes `pub(crate)`).
   - Module names are escaped once, by the code that builds `InModule` (`modules.rs`, step 8); `Display` prints them as given.
   - Interface: `InModule { module: String, error: Box<LoadError> }`, `Several(Vec<LoadError>)`, `StartFailed(String)`, Display as decided above. `pub(crate) fn combine(errors: Vec<LoadError>) -> Result<(), LoadError>`: empty gives `Ok`, one returns that error, more give `Several`.
   - Reuse: the existing `messages_are_the_planned_text` table.
   - Blocked by: none (different file from step 5; merge after it).
   - Check: new rows pass. `InModule` wrapping a two-line `MissingImports` prints `a.dll: missing import k.dll F` then `a.dll: missing import k.dll ordinal 3`.

7. **Hand-made DLL builder (test code only).**
   - Files: Create `crates/retax-loader/tests/common/library.rs`; Modify `crates/retax-loader/tests/common/mod.rs`; Modify `crates/retax/tests/common/mod.rs` (`#[path]` include, as for `titles.rs`).
   - Interface: `pub struct LibrarySpec { pub exports: Vec<ExportSpec>, pub imports: Vec<(String, Vec<ImportSpec>)>, pub entry: EntrySpec }`. `ExportSpec::{Returns { name: Option<String>, ordinal: u16, value: u32 }, Faults { name: String, ordinal: u16 }, Forwarder { name: String, ordinal: u16, target: String }, CallsImport { name: String, ordinal: u16, import: usize }}` (`CallsImport` is a `jmp [slot]` through the import with that index, so a call to it returns the imported function's value). `ImportSpec::{Name(String), Ordinal(u16)}`. `EntrySpec::{None, ReturnsZero, JumpsToImport(usize)}` (`JumpsToImport` is a `jmp [slot]` that keeps rcx, rdx and r8, so a stand-in receives the entry's arguments). `pub fn library(spec: &LibrarySpec) -> Vec<u8>` builds an x64 DLL (`.text` stubs `mov eax, imm32; ret` or `ud2`; `.rdata` with import and export tables; one DIR64 relocation on a stored pointer; `IMAGE_FILE_DLL`). `pub fn offsets(spec) -> LibraryOffsets` gives the field offsets tests patch (machine, characteristics, relocation entry, directory 13, entry point).
   - Reuse: byte layout and `put` helpers in `tests/common/program.rs` (rewritten here, not imported, so `#[path]` works).
   - Files also: Modify `crates/retax-loader/tests/common/program.rs` (`put_section` becomes `pub`, so the builder reuses `put`, `put_directory` and `put_section` instead of a third copy); Modify `crates/retax-loader/tests/checks.rs`.
   - Blocked by: 5.
   - Check: the builder's own test in `crates/retax-loader/tests/checks.rs` parses `library(...)` with `retax_pe`, finds the exports, imports and forwarder RVA, and `check_library` accepts it.

7b. **Builder: per-thread data, thread routines, an exception table.** (test code only)
   - Files: Modify `crates/retax-loader/tests/common/library.rs`; Modify `crates/retax-loader/tests/checks.rs`.
   - Interface: `LibrarySpec` gains `pub tls: Option<TlsSpec>` and `pub exceptions: bool`. `pub struct TlsSpec { pub template: Vec<u8>, pub callbacks: Vec<EntrySpec> }` (each callback is a `ReturnsZero` or `JumpsToImport` stub, with its own import, so a test records callbacks apart from the entry). `exceptions: true` adds one `RUNTIME_FUNCTION` covering a stub, with a minimal unwind info. `LibraryOffsets` gains the offsets a test patches: the TLS directory fields (index, callbacks pointer, template range), a callback pointer, and the exception directory RVA and size.
   - Reuse: the TLS and exception layouts that `retax-pe` tests already build (search `crates/retax-pe/tests/tls.rs`).
   - Blocked by: 7.
   - Check: `cargo test -p retax-loader --test checks`: `retax_pe` parses a built DLL's TLS directory with the template and callbacks, and its exception entry; `check_library` accepts it.

8. **Find and order the modules.** (logic)
   - Files: Create `crates/retax-loader/src/modules.rs` (`#![forbid(unsafe_code)]`); Modify `crates/retax-loader/src/lib.rs`; Modify `crates/retax-loader/src/imports.rs` (`is_plain_library_name` becomes `pub(crate)` and rejects `.`, `..` and the empty name); Create `crates/retax-loader/tests/modules.rs`.
   - Interface: `pub type FindLibrary<'a>`; `pub const MAX_MODULES: usize = 256;` `pub(crate) struct Module<'a> { name: String, bytes: Cow<'a, [u8]>, pe: PeFile }` (the program's name is `""`); `pub(crate) enum Library { Beside(usize), Broken, Elsewhere }`; `pub(crate) struct ModuleSet<'a> { modules: Vec<Module<'a>>, libraries: HashMap<String /*lowercase*/, Library>, problems: Vec<LoadError>, discovery: Vec<usize> }` with `modules` in start order, program last, and `discovery` the indices into `modules` of the DLLs in the order they were found (breadth-first from the program: the order Windows maps them, per step 4); `pub(crate) fn find_modules<'a>(program: &'a [u8], program_pe: PeFile, find: &mut FindLibrary<'_>) -> ModuleSet<'a>`; `pub fn module_names(program: &[u8], find: &mut FindLibrary<'_>) -> Result<Vec<String>, LoadError>` (public for tests; DLL names in start order, or the combined problems).
   - Algorithm (discovery breadth-first; order from a depth-first walk):
     ```text
     discover: queue = [program]; for each import name of each dequeued module:
       skip if not plain (resolve lists it as missing); key = lowercase
       if libraries has key: record edge if Beside; continue
       match find(name): Ok(None) -> Elsewhere | Err(r) -> Broken + InModule(name, Refused(r))
         Ok(bytes): if modules.len() == MAX_MODULES -> Broken + Refused("more than 256 modules") (reported once; every later new name is Broken without asking)
                    parse + check_library; Err(e) -> Broken + InModule(name, e); Ok -> Beside(new index), enqueue
     order: colour = White for all; stack = []
       visit(m): colour[m] = Grey; push m
         for d in edges[m] in import order: Grey -> loop error naming stack[from d..] + d, joined " -> "; White -> visit(d)
         pop; colour[m] = Black; out.push(m)
       visit(program); out ends with the program; reindex Beside(i) to positions in out
     ```
     Each loop is reported once.
   - Reuse: `retax_pe::parse`, `check_library`, `is_plain_library_name`.
   - Blocked by: 5, 6, 7.
   - Check: `cargo test -p retax-loader --test modules` passes. Tests use a `HashMap` finder that counts calls: chain order (program imports `b`, `b` imports `a`, gives `["a", "b"]`); one DLL imported as `A.dll` and `a.DLL` is found once; a 2-loop and a self-import refused, naming the loop; a finder `Err` listed with its name; 256 modules accepted and 257 refused; names `..\x.dll`, `a/b.dll`, `c:x.dll` and `..` in a built DLL's import table never reach the finder (call count 0); `x\0.dll`, the empty name and over-long names are tested on `is_plain_library_name` itself, because a PE name ends at the NUL; the program is checked by `check_supported` first, before any library is asked for; two broken DLLs both appear in the error.

9. **Resolve across modules.** (logic)
   - Files: Modify `crates/retax-loader/src/imports.rs`; Modify `crates/retax-loader/tests/imports.rs`.
   - Interface: `pub(crate) enum Target { Address(u64), Export { module: usize, rva: u32 } }`; `pub(crate) struct PendingSlot { rva: u32, target: Target }`; `pub(crate) fn resolve_module(pe: &PeFile, set: &ModuleSet<'_>, stand_ins: &[StandIn], system: &mut impl FnMut(&str, &ImportEntry) -> Option<u64>) -> Result<Vec<PendingSlot>, LoadError>` resolving in this order: `Beside` (only that module; no fallback); `Broken` (skipped, not listed); then a stand-in; then `system`. `pub(crate) enum ExportTarget { Found(u32), Forwarded, Absent }` and `pub(crate) fn export_target(exports: &PeFile, entry: &ImportEntry) -> ExportTarget`: a name matches exactly against `names`, an ordinal matches `ordinal`; an RVA inside directory 0 is a forwarder and gives a missing line with the suffix ` (forwarded export)`. `resolve_imports` keeps its signature and calls the shared code with an empty set. **Public test seam:** `pub fn resolve_libraries(program: &[u8], stand_ins: &[StandIn], find: &mut FindLibrary<'_>, system: impl FnMut(&str, &ImportEntry) -> Option<u64>) -> Result<(), LoadError>` runs finding, ordering, `check_library` and resolving, maps nothing, and returns `Ok(())` or the combined problems; `load_with_libraries` uses the same internal path with the real `system_resolver()`.
   - Reuse: `slot_rva`, `stand_in_address`, `missing_line`.
   - Blocked by: 8.
   - Check: `cargo test -p retax-loader` passes. New tests in `tests/imports.rs` through `resolve_libraries` on bytes from `common::library`: a beside DLL named like a stand-in wins; its missing name or ordinal is listed and not answered by the stand-in or by `system` (the `system` closure counts 0 calls); a forwarder is listed; an import from a `Broken` library adds no line.

10. **Map the module set.** (logic)
    - Files: Modify `crates/retax-loader/src/process.rs`; Modify `crates/retax-loader/src/lib.rs`; Create `crates/retax-loader/tests/load_set.rs`; Modify `crates/retax-loader/tests/load.rs`.
    - Interface: `pub fn load_with_libraries(program: &[u8], stand_ins: &[StandIn], find: &mut FindLibrary<'_>, helper_folder: &Path) -> Result<Loaded, LoadError>`. `load(program, stand_ins, helper_folder)` becomes `load_with_libraries(program, stand_ins, &mut |_| Ok(None), helper_folder)`. `Loaded { modules: Vec<LoadedModule> }` with `struct LoadedModule { name: String, base: usize, entry_rva: Option<u32>, routines: Vec<u32> }` in start order; the program is last and its `entry_rva` is always `Some`. `Loaded` also keeps `attach_order: Vec<usize>` (the DLL indices in discovery order), which `run` hands to `forward_modules`. `pub fn module_bases(&self) -> Vec<(String, usize)>` gives each module's name and base in start order (a test seam; the program's name is `""`). `write_image` takes resolved `&[Slot]` instead of resolving.
    - Order inside `load_with_libraries`: (1) claim; (2) `find_modules`; (3) check every module (`protection_plan`, entry, `check_executable`, `check_table_readable`); (4) `resolve_module` for each; (5) `combine` all problems, return if any; (6) `Reservation::new` for each module; (7) turn `Target`s into `Slot`s with the bases (each target's RVA is re-checked against its module's `SizeOfImage`), then `write_image` for each module: layout, relocations, slots, per-thread data and helper DLL, thread-routine and exception-table checks. These checks need the laid-out image, so they run here; their problems are collected across modules and wrapped with the module's name. If any exists, return them all: nothing has been protected, registered or run, and dropping the reservations and helper DLLs gives everything back. (Ruling: the spec's "nothing is mapped" reads as "nothing is protected, registered or run".) (8) `protect` each, then `register_exception_table` each; (9) `finish`, keep the helpers.
    - Reuse: today's `load` body, `Reservation`, `Written`.
    - Files also: Modify `crates/retax-loader/tests/common/library.rs` only if a helper is missing.
    - Blocked by: 9, 7b.
    - Check: `cargo test -p retax-loader` passes. `load_set.rs` (one success per process): the program imports `two.dll` `F`, and `two.dll` imports `one.dll` `G`; discovery order is not dependency order; neither DLL has an entry; `run()` returns the value from `one.dll` (built with `CallsImport`); each base from `module_bases` differs from the preferred base in the DLL's header. Further refusals through `common::library` (7b): a thread routine, TLS index, template or exception table of a DLL outside its image, each reported with that DLL's name. In `load.rs`, refusal tests with a map finder (failed loads give the claim back): a DLL whose entry point is outside executable memory; a thread routine, TLS index or exception table outside a DLL's image (built with 7b and patched through `LibraryOffsets`), reported with the DLL's name; two broken DLLs listed in one error; the stand-in's call count stays 0 for each refusal.

11. **Forwarder holds a module list.** (logic)
    - Files: Modify `crates/retax-loader/src/threads.rs`; Modify `crates/retax-loader/src/lib.rs`.
    - Interface: `pub type DllEntry = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> i32;` `pub(crate) struct ModuleRoutines { pub(crate) module: usize, pub(crate) tls: Vec<TlsRoutine>, pub(crate) entry: Option<DllEntry> }`; `pub(crate) unsafe fn forward_modules(modules: Vec<ModuleRoutines>, attach_order: Vec<usize>, detach_reserved: usize) -> Result<(), LoadError>` (same safety contract as today; closed; `started = 0`; `detach_reserved` is the address that DLL entry points get as the reserved argument at process detach, 0 for none); `pub(crate) fn mark_started(count: usize)` (only `run` may call it); `forward_thread_events(module, routines)` becomes a wrapper (one module, no entry, `started = 1`); `Routines` replaces `module` and `callbacks` with `modules: Vec<ModuleRoutines>` and gains `started: AtomicUsize` and `detach_reserved`; process detach (from `stop_forwarding` or the callback) goes only to `modules[..started]`.
    - The order is one pure function that allocates nothing, because it runs inside the TLS callback under the loader lock. Step 4 pinned what Windows does (build 26300, two DLLs): process attach in dependency order (so retax's `run` does it, not this function); a new thread's attach in the order Windows mapped the DLLs (discovery order), then the program; a thread's detach and the process detach in reverse start order, then the program; within a module the TLS routines first, then the entry point, in all four events. The program is last in every sequence. The mapping-order rule is the simplest one that fits two scenarios; it is not proven for a larger graph (ADR 0004):
      ```text
      enum Call { Tls(module, index), Entry(module) }
      fn for_each_call(tls_counts: &[usize], has_entry: &[bool], attach_order: &[usize], started: usize, reason, visit: impl FnMut(Call))
        // modules = DLLs in start order, program last (index n-1); `started` counts modules that finished their process attach (the program counts when all do)
        thread attach:                 DLLs in attach_order (skipping indices >= started), then the program if started == n; per module Tls(0..k) then Entry
        thread detach, process detach: DLLs i = min(started, n-1)-1 down to 0, then the program if started == n; per module Tls(0..k) then Entry
      ```
      `call_all` calls `for_each_call` with a closure that makes the routine call. TLS routines always get a null reserved argument. Entry points get null for thread events and `detach_reserved` for process detach (both `run_stop_routines` and the `ExitProcess` path through the callback). The one-module `forward_thread_events` wrapper passes 0.
    - Reuse: `call_all`, `FORWARD`, `on_thread_event`.
    - Blocked by: 4, 10.
    - Check: `cargo test -p retax-loader` passes: unit tests of `for_each_call` (collecting into a Vec in the test) for 4 modules (3 DLLs and the program) where `attach_order` differs from start order, with `started` 0, 2 and 4, for each reason, matching the step 4 table; the existing `callback_tests`, `tests/thread_events.rs` and `run_events.rs` stay green unchanged; a mutation that ignores `started` fails a test.

12. **Start and stop the DLLs in `run`.** (logic)
    - Files: Modify `crates/retax-loader/src/process.rs`; Modify `crates/retax-loader/tests/common/library.rs` only if a helper is missing; Create `crates/retax-loader/tests/start_order.rs`; Create `crates/retax-loader/tests/start_failure.rs`.
    - Sequence:
      ```text
      ctx = leaked zeroed 16-aligned 1232-byte block
      forward_modules(all modules, program last, program entry None, detach_reserved = ctx)
      for (i, dll) in DLLs:
          dll.tls each (base, PROCESS_ATTACH, null)
          if let Some(e) = dll.entry && e(base, PROCESS_ATTACH, ctx) == 0:
              run_stop_routines()   // detaches modules[..i] in reverse, entry reserved = ctx
              return Err(StartFailed(dll.name))
          mark_started(i + 1)
      mark_started(all)   // before the program's attach calls, as today: a routine that calls ExitProcess still gets its detach
      program.tls each (base, PROCESS_ATTACH, null)
      thread_events_open(); result = program entry(); run_stop_routines(); Ok(result)
      ```
      Step 1 found that Windows (for `LoadLibrary`) also detaches the failing DLL; the ledger rules that retax does not (the failing DLL's `i` is not counted as started).
    - Reuse: `Loaded::pointers` (extend to every module), `run_stop_routines`.
    - Blocked by: 11, 7b.
    - Check: `cargo test -p retax-loader` passes. `start_order.rs`: DLLs `a` and `b` (`b` imports `a`) have `JumpsToImport` entries into recording stand-ins, and `a` has one TLS routine (a `TlsSpec` callback with its own recording stand-in); the log reads `a` TLS attach, `a` entry attach (reserved non-null), `b` entry attach, the program, then on stop `b` detach and `a` detach; no thread event arrives before the opening. `start_failure.rs` (reserved argument non-null at attach and at the detach after a failure): `c` (`ReturnsZero`) imports `b`, which imports `a`; `run()` returns `Err(StartFailed("c"))`; the log reads `a` attach, `b` attach, `b` detach, `a` detach; the program's stand-in count is 0.

13. **The command: finder and the `not started` status.** (logic)
    - Files: Modify `crates/retax/src/run.rs`.
    - Interface: `fn pick(entries: &[(String, bool /*regular file*/)], program: &str, name: &str) -> Result<Option<usize>, String>` (pure); `fn find_beside(folder: &Path, program: &str, entries: &[(String, bool)], name: &str) -> Result<Option<Vec<u8>>, String>` (checks metadata length first, over 1 GiB gives `TOO_LARGE`, then `read_limited(file, MAX_FILE_LEN)`); `load_program` lists the folder once and calls `load_with_libraries`; `child_steps` writes `not started` on `StartFailed` and exits with 3; `classify` reads a complete `not started` line, with no `returned` line and with exit code 3 only (the program can write the status file, as it can for `returned`), as `NotLoaded`. The finder lists the folder lazily on its first call (a bare program name has the folder `.`, as in `in_temp_folder`); a listing failure makes that call return `Err("cannot list the program's folder")`, so a program with no DLLs is unaffected. It opens the file, then checks type and size on the opened handle, not by path. `read_limited` gains a `what: &str` parameter for its message ("cannot read the {what}"), and its callers and tests are updated.
    - Reuse: `read_limited`, `MAX_FILE_LEN`/`TOO_LARGE`, `classify`.
    - Blocked by: 12.
    - Check: `cargo test -p retax` passes. New unit tests: `pick` (case-insensitive match, two matches refused, the program's own name refused as a loop, a non-file refused, no match gives `None`); `classify("loaded\nnot started\n", Some(3)) == NotLoaded`; `find_beside` on a file of length 2^30 + 1 (`set_len`) refused without reading.

14. **The test program uses the DLLs; happy path end to end.**
    - Files: Modify `test-titles/basic/src/main.rs`; Modify `test-titles/basic/Cargo.lock` only if it changes; Modify `crates/retax/tests/run.rs`.
    - New checks in `basic`, after check 14 (the first failure returns its code):

      | Code | Check |
      |---|---|
      | 15 | `upper_named()` is not 0x10E6 (the name import reached `upper`, and `upper` reached `lower`) |
      | 16 | ordinal 2 of `upper` is not 0x0D02 |
      | 17 | sequences: `lower` 1, `upper` 2, the program's TLS attach 3 (each DLL started once, before the program, `lower` first) |
      | 18 | `lower_relocated()` is not 1 |
      | 19 | `lower_tls_value()` on the main thread is wrong |
      | 20 | on the second thread: `lower`'s value does not start right, or its address equals the main thread's |
      | 21 | `lower_log` lacks a thread attach and a detach for the second thread's id |
      | 22 | a new walk (`walk_through_dll`, beside `walk_inner`, which stops at the first frame outside the program) started inside a function that `upper_call` calls finds a frame in `upper`, then program frames, then retax |

    - `run.rs`: tests that run `basic.exe` use `copy_title`. `the_test_program_returns_its_result…` expects stdout (order of tls and entry lines per step 4):
      ```text
      retax_test_lower: tls start
      retax_test_lower: start
      retax_test_upper: start
      retax_test_upper: stop
      retax_test_lower: tls stop
      retax_test_lower: stop
      program returned 24589
      ```
      Rewrite `missing_imports_are_listed_and_a_dll_beside_the_program_is_not_loaded` as `missing_imports_are_listed_for_libraries_that_are_not_beside_the_program`, dropping the planted system-DLL copy (the spec replaces that criterion; do not "fix" the loader to keep the old test passing).
    - Reuse: `basic`'s `tls()`, `walk_*`, `second_thread`.
    - Blocked by: 3, 13.
    - Check: `cargo test -p retax --test run` passes, and so does the same command with `--release`. Test-program fmt and clippy pass.

15. **End-to-end refusals and edges.**
    - Files: Modify `crates/retax/tests/run.rs`.
    - Tests use `common::library` and `run.rs`'s `program()`:
      1. A DLL beside the program with the name of a Windows library (a builder DLL named `winmm.dll` exporting `timeGetTime` returning 0x5151) gives "program returned 20817". A DLL named `retax_synthetic_ordinals.dll` beside the program (ordinals 1 and 7 returning 9) beats the stand-in: a program that calls ordinal 1 returns 9.
      2. Broken DLLs listed together (a good `lower` and `upper` also sit beside the program, and one broken DLL imports them, so a start line would show if a start routine ran; a builder "hub" DLL brings in the several broken DLLs), no start line in stdout, exit 1, in three cases: missing file plus not-a-DLL plus wrong machine; no relocations plus delay imports plus relocation type 3; a missing name plus a missing ordinal plus a forwarded export plus a 2-loop.
      3. Start failure: `fail.dll` (`ReturnsZero`) imports the built `upper`. stdout has the start and stop lines of `lower` and `upper` in reverse; stderr has `error: the start routine of fail.dll reported failure` and `error: program was not started`; exit 1.
      4. A `Faults` export called by the program reports `error: program crashed with exception 0xc000001d`.
      5. Import names `..\x.dll`, `sub/x.dll` and `c:x.dll`, with such files planted one level up and in a sub-folder, report missing and are never opened (the planted files stay unchanged).
      6. A DLL file over 1 GiB (`set_len`) is refused.
      7. After each case: `entries(&tmp) == 0` and `file_bytes(&title) == before`.
    - Reuse: `fresh_dir`, `temp_folder`, `run`, `entries`, `file_bytes`, `patched`.
    - Blocked by: 14.
    - Check: `cargo test -p retax --test run` passes, also with `--release`. After pushing, CI is green on Windows.

16. **Docs.** (no logic)
    - Files: Create `docs/decisions/0004-dlls-beside-the-program.md` (lookup order with no fallback; retax loads the DLLs, not Windows, with the rejected options from the spec; DLLs are not in Windows' module list, so `GetModuleHandle`, `DisableThreadLibraryCalls` and stack capture do not know them; the facts from steps 1 and 4; the reserved block; `not started`); Modify `docs/decisions/0003-child-process-and-helper-dll.md` (replace the "One program per process" bullet with "One program and its DLLs per process"; update the search-scope sentence to say that retax reads DLLs from the program's folder and Windows never searches it; add the `not started` status line); Modify `docs/specs/2026-12-09-loader.md` (a note under Non-goals and next to the criterion "A DLL beside the program is never loaded" that `2026-12-09-sibling-dlls.md` replaces both).
    - Reuse: `docs/decisions/0001-template.md`.
    - Blocked by: 4. May run in parallel with steps 5 to 15 (docs only).
    - ADR 0003 lines about the one-program rule and the search scope (the "Revisit this when DLLs beside the program are loaded" sentence and the "program's own folder is not searched" sentence) are replaced, not just added to; ADR 0004 also records that the checks that need a laid-out image run after reservation and before protection, the program's place in thread events (step 4), and the start-failure ruling.
    - Check: the files exist; ADR 0004 has `Status: accepted` and `Date: 2026-12-09`; `grep -n "Revisit this when DLLs" docs/decisions/0003-child-process-and-helper-dll.md` finds nothing, and `grep -n "sibling-dlls" docs/specs/2026-12-09-loader.md` finds the note.

## Acceptance criteria to steps

| Criterion | Steps |
|---|---|
| test, clippy, fmt, test crates' fmt and clippy, CI | every step; 3 (CI lint steps); 15 (push) |
| Agreed number, exit 0 | 14 |
| name and ordinal import reached the DLL | 9, 14 (checks 15, 16) |
| DLL to DLL, plus stand-ins and Windows in the same run | 10, 14 (checks 1 to 5, 15) |
| each start ran once, before the program, in dependency order | 12, 14 (17) |
| DLL per-thread data on two threads, not shared | 2, 10, 14 (19, 20) |
| thread start and exit reached the DLLs | 11, 14 (21) |
| stored pointers at another address | 10, 14 (18) |
| stack walk through a DLL and back | 14 (22) |
| end calls in reverse order in the output | 12, 14 |
| beside wins over stand-in and Windows; others still answered | 9, 15.1, 14 |
| broken DLL list (each kind), no code runs | 5, 8, 9, 10, 15.2 |
| start failure: reverse end calls, not run, named, non-zero | 12, 13, 15.3 |
| path-like names never open a file; over 256 modules; over 1 GiB | 8, 13, 15.5, 15.6 |
| a DLL's export, table, per-thread address, thread routine or entry point outside its memory refused | 5, 7b, 9, 10 |
| crash inside a DLL reported with Windows' code | 15.4 |
| no helper or temp folder left; folder not written | 14, 15.7 |
| ADR 0004, ADR 0003 and the loader spec updated | 16 |

## Likely uncovered failure modes (each has a test in its owning step)

1. Export addresses use the wrong module's base when discovery order differs from start order: step 10 `load_set.rs` (the returned value proves `one.dll`'s code ran).
2. A DLL is loaded and started twice because import names differ in case: step 8 (`A.dll` and `a.DLL` reach the finder once); step 14 check 17.
3. A broken DLL named like a stand-in or a Windows DLL falls back to it, or floods the list: step 9 (call counts 0, no missing line); step 15.2 (exact stderr line count).
4. Detach reaches a DLL that never started, or reaches one twice (`ExitProcess` during a start, a failed start, process detach after `run`): step 11 (`for_each_call` with `started`, plus the mutation); step 12 (`start_failure.rs` log).
5. A DLL's helper slot is written into the wrong image's index: step 14 checks 19 and 20, with `basic`'s own checks 9 and 11 still passing in the same run.

## Risks

- Windows' order differs from what step 4 pinned on another build: `windows_order` fails there (CI runs it); amend `for_each_call` and ADR 0004.
- Several helper DLLs fail on some Windows build: step 2 fails early, here and in CI. Stop and return to the spec.
- `/EXPORT:...,NONAME` conflicts with rustc's generated `.def`: step 3's parse check fails; the implementer reports, and the orchestrator picks another mechanism after a ctx7 or documentation check.
- A late Windows refusal while protecting module k leaves modules 0..k mapped: accepted in ADR 0003; the child exits.
- Back out: revert the branch. `load` and `forward_thread_events` keep their signatures, so earlier callers are unaffected.

## Notes

- The plan reads "every problem of every module" as each module's first structural refusal plus every missing import (`check_supported` returns the first failure; listing all structural failures would mean rewriting the checks).
- The spec says a name equal to the program's own file is refused as a loop. The loader has only bytes, so that check lives in the command's finder (step 13); DLL-to-DLL loops are found in the loader.
- A start failure happens after the child has written `loaded`, so a `not started` status line is added; this changes ADR 0003's status protocol.
- `module_names` is public only because the spec names finding and ordering as a test seam. `.` and `..` join the non-plain names. A matching name that is not a regular file is refused, not skipped.
- `DisableThreadLibraryCalls` and `GetModuleHandle` on a DLL from the folder fail quietly, because Windows does not know the module (ADR 0004).
