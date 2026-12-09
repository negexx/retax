# Loader: DLLs that sit beside the program

Status: approved on 2026-12-09.

## Goal

`retax run <program>` loads the DLLs that the program imports from the program's own folder, with the same loader as the program, and answers the program's imports from them.

## Why

Real programs ship with DLLs in their own folder, and those DLLs import each other. The loader slice refuses to use them, so no such program can get past loading. This is the third slice toward running a title on Windows; console libraries and graphics build on it.

## Non-goals

- Graphics, and real console library behaviour. Stand-ins keep returning fixed values.
- Running a game or any game code. A real program that imports libraries that exist nowhere on a PC is still refused with a list of them.
- A program that loads a DLL itself later (`LoadLibrary`, `GetModuleHandle`), and DLLs that no import names, such as plug-ins.
- DLLs from anywhere but the program's own folder: no sub-folders, no `PATH`, no paths in import names.
- Delay-loaded imports, loops of DLLs that import each other, and a forwarded export that something imports. All are refused with a reason.
- Telling Windows about the DLLs (its module list). The limits that ADR 0003 records for the program, such as the stack capture call, apply to DLL code too.
- Unloading a DLL. Loaded DLLs stay until the process ends.
- Making the process look like the program's own (module handle, path, command line).
- Sandboxing. The program and its DLLs run with the user's full rights.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No decryption, copy-protection bypass, keys, SDK headers or game data in the repository.
- One library per layer (`docs/decisions/0002-one-library-per-layer.md`). `retax-pe` keeps `#![forbid(unsafe_code)]`; unsafe code stays in `retax-loader`.
- The program's folder is never written to, and each DLL file is read once, at most 1 GiB, and loaded from the bytes that were read.
- Windows x64, stable Rust pinned in `rust-toolchain.toml`, MSVC linker.
- Models: ultraflow's defaults.

## Approach

**Retax loads each DLL itself, like the program.** The caller gives the loader a way to find a library's bytes by name. The `retax` command's version looks in the program's folder. In the loader, the steps are:

1. **Find.** For each import library name of the program that is a plain file name (no `\`, `/`, `:` or NUL, at most 255 UTF-16 units), look for a regular file of that name in the program's folder, ignoring ASCII case. More than one match is refused. A name that is the program's own file is refused as a loop. A file that is found is read, parsed and checked, and its own imports are looked up the same way. At most 256 modules.
2. **Order.** DLLs are put in dependency order: every DLL comes after the DLLs it imports. A loop is refused, naming the DLLs in it.
3. **Check.** Each DLL gets the program's checks (relocations, sizes, sections, tables, no delay imports), except that it must be a DLL. Its entry point, if it has one, must lie in executable memory. Every problem of every module is collected.
4. **Resolve.** Each module's imports are answered in this order: the DLL beside the program, then the stand-ins, then the Windows system folder. **A library that is found beside the program answers every import from that library, and nothing else does.** An import that it does not export (by name or by ordinal), or that is a forwarded export, is missing; it is not passed on to a stand-in or to Windows. Every missing import of every module is listed with the module that imports it. Nothing is mapped until all checks and all resolving have succeeded.
5. **Map.** All modules are reserved first, so each one's address is known. Then each is laid out, relocated and given its import addresses, its per-thread data (below), its page protections and its exception table.
6. **Start.** Nothing from the program or a DLL runs before this step. The start routines of the DLLs run in dependency order. For each DLL its thread routines (TLS callbacks) and its entry point get the process-start call, in the order Windows uses, with the arguments Windows gives a DLL that a program imports. Then come the program's thread routines and entry point, as today. If a DLL's entry point reports failure, the end calls run for the DLLs that already started, in reverse order, the program is not run and the run is reported as not started, naming the DLL.
7. **Thread events.** Thread starts and exits reach every module's routines, in the order Windows uses. They open once all process-start calls have returned, as today.
8. **Stop.** When the program's entry point returns, the end calls run in the order Windows uses: the DLLs' in reverse start order, then the program's routines.

**Per-thread data for DLLs.** A DLL with per-thread data gets its own helper DLL, generated and loaded the way the program's is, so Windows sets up its data on every thread. Each helper DLL goes in the run folder under the user's temp folder, which is removed after the child ends. The forwarder that holds one program's thread routines holds a list of modules instead.

**One set per process.** A process still takes one claim: one program with its DLLs. A second load in the same process is refused.

**Why retax loads the DLLs and not Windows.** The DLLs' own imports have to be answered by stand-ins and by other DLLs beside the program, and a refusal has to come before any code runs. Windows' loader would run each DLL's start routine as it goes and cannot be given stand-ins.
Rejected: `LoadLibraryEx` with the program's folder as a search path, for that reason. Rejected: loading a DLL only when its first function is called, because the rule that no code runs before every check has passed would no longer hold. Rejected: merging the DLLs into one image, because it changes the DLLs.

**Order of lookup.** Decided with the owner: the program's folder, then stand-ins, then Windows, as Windows searches. A broken DLL refuses the whole run. Decided with the owner: DLLs with per-thread data are supported now.

**Records.** ADR 0004 records the lookup order, loading DLLs in retax and the module list. ADR 0003's "one program per process" line is replaced, and its search-scope line is updated. `2026-12-09-loader.md` gets a note that this spec replaces its non-goal and the criterion "A DLL beside the program is never loaded".

**Test program.** `test-titles` gains DLL crates, built like `basic` (no C runtime), and `basic` gains imports from them. The DLLs have start routines that print a line, imports from each other, exports by name and by ordinal, per-thread data and a function with an exception table entry. The program returns one agreed number only if every check passes.

## Risks

| Risk | Mitigation |
|---|---|
| More unsafe code, and more modules, make a memory mistake more likely | Unsafe code stays in `retax-loader`, each block states why it is sound, every address from a file is checked per module, test first, GPT-6.2 Sol reviews the branch |
| An import name reaches a file outside the folder | Plain names only, no sub-folders, a test with names that hold separators and `..` |
| A DLL file changes between checking and loading | Each file is read once, and everything after that works on the bytes |
| A DLL beside the program is hostile, or shadows a Windows DLL by name | It runs with the user's rights, like the program; not a sandbox, and the help says so. A shadowing DLL is wanted: it is the program's own copy |
| Two copies of a library, one beside the program and one that Windows DLLs load | Same as on Windows with an app-local copy; accepted |
| A refusal by Windows itself part-way through mapping leaves earlier modules mapped | Everything retax can check comes before any mapping. The process then stops (the child exits). Accepted, recorded in ADR 0003 |
| Thread events during start routines are dropped | Already accepted in ADR 0003; with DLLs a DLL that starts a thread at start-up misses its attach event |
| A DLL calls `GetModuleHandle` or `LoadLibrary` on a DLL of the folder | Out of scope; fails the way it does for the program today |
| Many modules use many TLS slots, files or temp files | At most 256 modules, one file each, all removed with the run folder |
| Windows has unstated requirements for several helper DLLs | A two-DLL, two-thread test early, here and in CI |
| Haiku 5.5 implements and reviews unsafe code | Test first; the orchestrator checks each result; the branch review by GPT-6.2 Sol; a step Haiku fails twice goes to Sonnet |

## Test seams

- The `retax run` command, against the built test program with its DLLs, and against altered copies and hand-made files.
- `retax_loader`'s public functions: finding, ordering and resolving on byte buffers built in the tests with a test library finder, and the load of a built test program and DLLs in a process of its own.

## Acceptance criteria

- [ ] `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` pass, the test crates pass fmt and clippy, and CI passes on Windows.
- [ ] `retax run` on the test program with its DLLs beside it reports the agreed number and exits 0. To return it, the program has confirmed that:
  - an import by name and an import by ordinal from a DLL beside the program each reached the DLL's own function;
  - a DLL that imports another DLL beside the program reached it, and the program also got stand-ins and Windows imports in the same run;
  - each DLL's start routine ran once before the program's, and a DLL after the ones it imports;
  - a DLL's per-thread data starts with the right values on the first and a second thread, and the two threads do not share it;
  - thread starts and exits of a second thread reached the DLLs' routines;
  - a DLL's stored pointers work at an address other than its preferred one;
  - Windows' stack walk from inside the program passes through a DLL's functions and back.
- [ ] The end calls run when the program returns: the DLLs' lines appear in reverse start order in the command's output.
- [ ] A library beside the program wins over a stand-in of the same name, and over a Windows library of the same name. Libraries that are not beside the program are still answered by stand-ins and then Windows.
- [ ] A broken DLL is never replaced: a missing file for an import, a file that is not a DLL, not x64, without relocation information, with delay imports, or with an unsupported relocation, an import it does not export (by name and by ordinal), a forwarded export that is imported, and a loop of DLLs each stop the run before any code runs. retax lists every problem of every module with the module's name, exits non-zero, and no start routine's line appears.
- [ ] A DLL whose start routine fails: the DLLs already started get their end calls in reverse order, the program does not run, the report names the DLL, and retax exits non-zero.
- [ ] An import name with a path separator, `..`, a colon or NUL never opens a file. More than 256 modules, and a DLL file over 1 GiB, are refused.
- [ ] An export, table, per-thread address, thread routine or entry point of a DLL outside its memory is refused.
- [ ] A crash inside a DLL is reported as a crash with Windows' code.
- [ ] No helper DLL or temp folder is left behind after a normal run, a refusal or a crash, and the program's folder is not written to.
- [ ] ADR 0004 exists, ADR 0003 and the loader spec are updated as above.

## Open questions

None.
