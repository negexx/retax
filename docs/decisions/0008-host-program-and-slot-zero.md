# 0008. Host program and slot zero

- Status: accepted
- Date: 2026-12-10

## Context

Windows gives each module's per-thread data a slot. An executable built to assume slot 0 reads its data there without looking at its index. Before this change, slot 0 belonged to `retax.exe`, and the program got a later slot from its helper DLL. Such a program read retax's data and crashed at random. The spec is `docs/specs/2026-12-10-program-tls-slot.md`, the plan is `docs/plans/2026-12-10-program-tls-slot.md`, and the ledger `docs/plans/2026-12-10-program-tls-slot.progress.md` holds the rulings made while building it.

## Decision

`retax run` starts a host program in place of a second copy of `retax.exe`. The host holds the program's per-thread data, so Windows gives it slot 0. The host loads retax's code from a DLL.

- **The host.** `retax-loader` writes `retax-host.exe` into the run folder (`host.rs`). It is an x64 console program with two sections. `.text` holds 73 bytes of code and its unwind data. `.data` holds the TLS directory, the index, one relocation block, the imports, the names, the DLL's full path and the program's per-thread data. It asks for the base `0x7_0000_0000`, and it has `DYNAMIC_BASE`, so Windows may move it. Its stack reserve is 1 MiB, the same as `retax.exe`'s.
- **Loading the DLL.** The host imports three functions from `KERNEL32.dll` and no others. Its code calls `LoadLibraryExW` with the full path of `retax_child.dll` and flags `0x900`. Those flags search only the DLL's own folder and System32. The code then calls `GetProcAddress` for `retax_child_main`, calls it, and exits with its result. If the DLL or the export is missing, the host exits with 5 (`HOST_LOAD_FAILED`). When that happens and the child wrote no `loaded` line, `retax run` reports `error: cannot load retax_child.dll`.
- **The DLL.** `retax_child.dll` is built beside `retax.exe` from the same crate, as the library target `retax_child`. `retax_child_main` reads the `run-child` arguments from the host's command line. It then does what the child did before.
- **A missing DLL.** `retax run` checks that `retax_child.dll` is a file beside `retax.exe`. It does this before it makes the run folder. If the file is missing, `retax run` prints `error: retax_child.dll is missing beside retax.exe` and exits 1.
- **The program's address.** The parent computes the program's per-thread data at the program's preferred base. The loader then reserves the program at that base first, before the stand-ins and the DLLs. If the base is zero, is not a multiple of 64 KiB, or the memory there is not free, the run is refused. The message names the address.
- **Slot zero.** For a program with per-thread data, the loader makes no helper DLL for it. `check_slot_zero` checks the host, before any program code runs, and only then does the loader write 0 into the program's index. The check refuses the run unless:
  - the host's headers can be read, and the host has a TLS directory;
  - the host's index is 0;
  - the host's zero fill is 0. A zero fill would make the block longer than the data that the check compares, so the check refuses such a host. retax writes no zero fill;
  - the host's data is as long as the program's data, and slot 0 on this thread holds the same bytes.
- **No per-thread data.** The host has no TLS directory. The program still runs at its preferred base.
- **Read errors and other errors.** The parent reads the program as the child does. A program that the parent cannot read, or whose image it cannot allocate, is not started. The parent prints the reason, then `error: program was not started`, and the run folder is removed. Every other error of the parse, the support checks, the layout, the relocation and the per-thread data is left to the child. The host then has no TLS directory, and the child reports the error as before, since it reads the same bytes.
- **Other DLLs.** DLLs beside the program keep their helper DLLs. `retax run-child` stays in `retax.exe` with the helper slot. Only the tests call it, and `retax run` never does.
- **ADR 0003.** Two things in it are replaced. The program's per-thread data comes from the host's slot 0, not from a helper DLL. The program is placed at its preferred base.
- **Thread routines.** retax's TLS callback in `retax-loader` (`threads.rs`, in `.CRT$XLB`) is unchanged. It now sits in the DLL, which links `retax-loader`.

Rejected:

- A separate crate for the DLL. A binary cannot depend on a cdylib on stable cargo.
- A library named `retax`. Its `.pdb` would collide with the one for `retax.exe`.
- A TLS-callback stub in the host that jumps into the DLL. It needs a patched callback and more unsafe code.
- A host with a fixed base and no relocations. It fails under a mandatory ASLR policy.
- The host reserving the program's address before it loads the DLL. It needs more machine code, and the refusal that names the address covers the case.

## Consequences

- **Search folders.** The host runs from the run folder. So Windows' application folder for DLL searches is that temp folder, not retax's folder. `retax_child.dll` is loaded by its full path with flags `0x900`. Neither the run folder, the current folder nor the program's folder is searched for it. The helper DLLs have an empty import directory, so they search for nothing. A planted `retax_child.dll` in the current or the program's folder is not loaded. A test checks this.
- **Long paths.** A DLL path over `MAX_PATH` (260 characters) may fail to load. The host has no long-path manifest. Then the run reports `cannot load retax_child.dll`. `host_exe` accepts paths of up to 32,767 UTF-16 units.
- **The run folder holds an executable.** The trust note of ADR 0003 extends to it. Unlike a helper DLL, the host is not held open and read back before it starts. Security software that blocks it makes the write or the start fail, and the run is refused with a message.
- **Two reads.** The parent and the child each read the program, and the host's data comes from the parent's read. The check runs only in the child, and only when the child's read has per-thread data. Then it refuses the run unless the host holds data of the same length and bytes. So a program that the child reads with per-thread data, and the parent read without any, is refused with `the host has no per-thread data`. A program that the parent read with per-thread data, and the child reads without any, is not checked: the child runs it, and the host's data is not that program's. A program whose data differs in length or bytes between the two reads is refused.
- **The reads in the slot check.** `check_slot_zero` reads the host's TLS directory and index, which Windows reads and writes when it starts the host, so those bytes are mapped. The block that Windows makes for each thread is End - Start plus the zero fill long, and the check requires a zero fill of 0, so its read stays inside that block; only unsafe code could change those pages afterwards.
- **Read errors in the parent.** A program that the parent cannot read, or cannot allocate, gets the same two lines as before: `cannot read the program: <e>` (or the size message), then `program was not started`. The parent prints them, so the child does not start for that program, and its `the host has no per-thread data` refusal is not reached for it. For a program whose error is left to the child, the parent still writes a host without per-thread data, and the child reports the error as before.
- **Detach order.** At `ExitProcess`, DLLs loaded after `retax_child.dll` may detach before retax forwards the end calls. An example is a system DLL that the program imports. Where Windows calls an executable's own TLS callback at exit is not documented. The `exit_process` program calls `timeGetDevCaps` from winmm.dll in its end call, which `retax.exe` and `retax_child.dll` do not import, and it writes its line only if the call succeeds. The `exit_process` test checks that line, so it covers a DLL loaded after `retax_child.dll`.
- **Rust start-up does not run in the DLL.** A panic in the DLL still exits with 101. Its message names the thread `<unnamed>`, though. A stack overflow prints no line. The exit code still shows a crash.
- **Relocation.** `retax run` always places the program at its preferred base. So `test-titles/basic` check 7 requires that base. The program's own relocation is now covered only by the loader's tests. DLLs beside the program are still relocated, and `basic` check 18 covers them. `basic` also knows about the host: checks 14 and 22 walk the stack back into `retax_child.dll`.
- **Stack and imports.** A test checks that `retax.exe` and `retax_child.dll` import only system DLLs. Another checks that `retax.exe` reserves the same stack as the host.
- **Tests build the DLL.** `cargo test` does not put `retax_child.dll` beside `retax.exe`. The test helper builds it in the same profile, next to `retax.exe`.
- **Assumption.** Windows gives an executable slot 0 when it has per-thread data. No public page says so. It was seen on Windows 11 build 26300. Each run with per-thread data checks it.
