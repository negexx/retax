# 0004. DLLs beside the program

- Status: accepted
- Date: 2026-12-09

## Context

A program can import DLLs that sit in its own folder. Windows would load them itself, but it would run their start code as it goes, and it cannot answer their imports with retax's stand-ins. So retax maps each DLL itself, and it checks every module before any code runs.

## Decision

The spec is `docs/specs/2026-12-09-sibling-dlls.md`. The plan and its ledger, `docs/plans/2026-12-09-sibling-dlls.progress.md`, hold the rulings behind the details.

### Lookup

- Each import library is answered in this order: the DLL beside the program, then the stand-ins, then the Windows system folder.
- There is no fallback. A DLL beside the program answers every import from that library, and nothing else does.
- An import that the DLL does not export is missing. This holds for a name and for an ordinal. A forwarded export is missing too.
- A DLL beside the program that is refused is never replaced. Its imports get no stand-in and no Windows answer, and they add no line.
- retax asks Windows for the system copy of a library. It accepts that copy only from the system folder.
- The finder is asked once for each name, ignoring ASCII case.
- The process keeps one claim: one program with its DLLs (ADR 0003).

### retax loads the DLLs, not Windows

- retax maps each DLL itself, as it maps the program. Windows does not load them.
- Rejected: `LoadLibraryEx` with the program's folder as a search path. Windows would run each DLL's start code as it loads, and it cannot be given stand-ins.
- Rejected: loading a DLL only when its first function is called. Then code could run before every check has passed.
- Rejected: merging the DLLs into one image. That changes the DLLs.
- Windows does not list these DLLs as modules. They are mapped with `VirtualAlloc`, not `LoadLibraryExW`. Windows does list the helper DLLs (ADR 0003) and the system libraries that answer imports, because those are loaded with `LoadLibraryExW`.
- So `GetModuleHandle` and `DisableThreadLibraryCalls` do not know a DLL beside the program. This follows from the design. No test checks it.
- The stack capture limit in ADR 0003 applies to DLL code too.

### What Windows was seen to do

Step 1 of the plan read the reserved-argument rules from Microsoft's documentation. Step 4 measured the call order on build 26300, with two DLLs only: `lower` and `upper`, which imports `lower`. The test is `crates/retax-loader/tests/windows_order.rs`.

- Process attach: `lower`'s thread routine, then `lower`'s entry point, then `upper`'s entry point.
- A new thread's attach: the DLLs in the order Windows mapped them, then the program. Windows mapped `upper` first when the test loaded `upper` first. It mapped `lower` first when the test loaded `lower` first.
- Thread detach and process detach: `upper`, then `lower`, then the program. That is the reverse of the start order.
- In every event, a DLL's thread routine comes before its entry point.
- The test does not check the reserved argument. Microsoft's documentation says that a DLL a program imports gets a non-null reserved argument at process attach. At process detach it gets one when the process is ending. A TLS callback's reserved argument is zero, as the documentation says it should be.
- retax attaches threads in the order it found the DLLs, which is breadth first from the program. For two DLLs, that is the order the tests showed. For three or more DLLs the thread-attach order is not proven.
- If a Windows build orders the calls differently, the test fails. Then `for_each_call` and this ADR change.

### Start

- The DLLs start in dependency order. A DLL that another DLL imports starts first.
- For each DLL, its thread routines run, then its entry point.
- A DLL counts as started once its entry point returns success. A DLL with no entry point counts as started once its thread routines have run.
- Then the program's thread routines run. The thread events open. Then the program's entry point runs.
- The program counts as started before its own start calls. So a routine of the program that calls `ExitProcess` there still gets its end calls.
- Thread events that come before the events open are dropped, as before.
- If a DLL's entry point returns failure, the run stops. The DLLs that already started get their end calls, in reverse order. The failing DLL gets no end call. Microsoft's documentation says that `LoadLibrary` detaches a DLL whose attach fails. retax does not, because a detach after a half-finished start could use state that was never built.
- The program does not run. The child writes `not started` after `loaded` and exits with 3. The command prints `the start routine of <name> reported failure`, then `program was not started`. The name is the import name as it was first written.

### The reserved block

- A DLL's entry point gets a pointer to a block that retax makes. The block has 1232 zeroed bytes, aligned to 16. The size is that of an x64 `CONTEXT`, which the plan chose. The documentation does not say what the block holds.
- retax makes one block per run and leaks it. It stays valid until the process ends.
- DLL entry points get the block at process attach. They also get it at the process detach that ends the run, including the detach that `ExitProcess` makes.
- Thread events and TLS callbacks get null.
- retax never reads or writes the block. The DLLs may read and write it.
- This is not the fixed block that ADR 0003 rejected. That block was for per-thread data.

### End calls

- The end calls follow Windows. The DLLs run in reverse start order, then the program. Each module runs its thread routines, then its entry point.
- Process detach reaches only the modules that have started.
- When the run stops, no new thread event reaches a module. The stop then waits for the thread events that are running on other threads, and only then makes the end calls. So a DLL does not get both at once.
- The wait ends after five seconds. Then the end calls are made anyway, so a thread event that never returns cannot hang the run. A stop made from inside a thread event does not wait for that event. A thread that ends inside a thread event stays counted, so the stop then waits the full five seconds.
- The detach that `ExitProcess` makes never waits. Windows holds the loader lock there.
- The stop keeps the routines until its wait is over. So if `ExitProcess` is called while it waits, the detach that `ExitProcess` makes gives the end calls. The test is `crates/retax-loader/tests/stop_exit.rs`, with the call made from a thread attach. A call from another thread is not tested with a real `ExitProcess`.
- On build 26300, `ExitProcess` called from a thread detach routine ended the process with `0xC0000409` inside `ntdll`, before any process detach, with or without a stop. No module gets an end call then.
- A thread that starts before the events open, and exits after they open, gives a DLL's entry point a thread detach. That entry point never saw the attach. The program's routines get the same call (ADR 0003).
- In a run that Windows loaded itself (step 14, build 26300), Windows did not call a DLL's TLS routine at process detach when the program returned from its entry point. It did call it when the program ended with `ExitProcess`. retax calls the TLS routine on both paths. The cause of the difference is not known.

### Mapping and checks

- Each DLL is checked as it is found. Each module's headers are checked. Then every import is resolved. All the problems are reported together. No code of the program or of a DLL has run.
- Memory is then reserved for every module, so each base is known.
- Each module is laid out, relocated, given its import addresses and its per-thread data. Its thread routines and its exception table are checked too. These checks need the laid-out image. They run after reservation and before protection. Their problems are reported together, with each DLL's name.
- Then every module is protected, and every exception table is registered.
- The spec says nothing is mapped until every check has passed. This ADR reads that as: nothing is protected, registered or run until then. Memory is reserved earlier, for the checks, and is given back if they refuse.
- Resolving imports for a refused run can load Windows system libraries, and their start code runs. The start code of the program and of the DLLs never runs there.
- A refusal before any protection gives back the memory and unloads the helper DLLs. The process is then free for a later load.
- If Windows refuses a module's protection, or its exception table, after some module was protected, the protected images stay mapped. Their helper DLLs are unloaded. The process keeps its claim, so a later load is refused. The command's child exits (ADR 0003).

### Problems

- Each module's first structural refusal is listed.
- Every missing import is listed, for each module whose imports are looked up.
- A DLL that the finder refuses, that does not parse, or that fails `check_library` is not looked up. Its own missing imports are listed only after it is fixed.
- A DLL that passes `check_library` but fails a later header check, such as its entry point or its exception table, is looked up. Its missing imports are listed with its refusal.
- Only the first loop found is listed. Any loop refuses the run. A fixed loop can show the next one on the next run.
- A cap, such as 256 modules, is reported once, with no DLL name.
- A DLL's lines start with its name. Some texts still say "the program", such as "the program has delay-loaded imports", because the program and the DLLs share their checks. A DLL that does not parse reads "not a supported program".
- Names in messages are escaped, so a file name cannot start a new line.

### Names and limits

- retax reads DLLs beside the program only from the program's own folder. For other names it asks the Windows system folder. Sub-folders, `PATH` and paths in import names are not used.
- At most 256 modules, counting the program. So at most 255 DLLs.
- Each image is at most 1 GiB in `SizeOfImage`. The images together are at most 4 GiB, and the program counts.
- Each DLL file is at most 1 GiB. The command checks the size before it reads the file. The loader has no per-file limit.
- The DLL files together are at most 4 GiB. The program's file does not count. A DLL file that is rejected counts too. The file that goes over a limit is read before it is refused.
- The program and its DLLs import at most 1,048,576 functions together. That is also the parser's limit for one file. A DLL that would pass it is not admitted, and the search stops.
- An import name is plain only if it has no `\`, `/`, `:` or NUL. It is at most 255 UTF-16 units. It is not empty, `.` or `..`. It does not end in `.` or a space, because Windows drops those and would open another file. The check is `is_plain_library_name`.
- The spec gives a shorter rule. This ADR records the rule the code uses.
- A name that is not plain is never asked of the finder. No DLL and no Windows answer it. Only a stand-in can.
- An export whose RVA lies past the end of its image is refused. A forwarder is not refused, because its text lies inside the export directory.
- Delay-loaded imports, relocation types other than DIR64, and loops of DLLs are refused.

### The program's folder (command)

- The command lists the program's folder once, at the first plain import name. A program with no plain import name lists nothing.
- A file matches when its name equals the import name, ignoring ASCII case. Two matches are refused.
- A match that is the program's own file is refused as a loop.
- If a matching name is a directory or a link, the run is refused. It does not fall back to a stand-in or to Windows. A link is not followed when the folder is listed.
- The file is opened, and its type and size are checked on the open file. A file over 1 GiB is refused without being read. Otherwise the file is read once.
- If the folder cannot be listed, each name is probed by its path. A missing file means not beside the program. A regular file is read with the same checks. Anything else refuses that name.
- In a case-sensitive folder that cannot be listed, a DLL whose name differs in case is missed. Two files whose names differ only in case are not reported as two matches.
- A link that appears after the listing is not detected. The file is opened by name.

## Consequences

What gets easier:

- Problems of each DLL are reported with its name, before any code runs.
- A DLL beside the program answers its own names. A stand-in or Windows cannot take over from it.
- Thread events and end calls reach every module.

What gets harder:

- There is more unsafe code. A module that is mapped stays until the process ends.
- A DLL's problems can take more than one run to find. A refused DLL's imports are not looked up, and only the first loop is listed.
- Some messages about a DLL say "the program".
- A program that loads a DLL itself, with `LoadLibrary` or `GetModuleHandle`, is outside this slice. `LoadLibrary` searches Windows' own places, so it does not use the copies that retax mapped.
- DLLs are never unloaded. The program and its DLLs run with the user's full rights. This is not a sandbox.
- A late Windows refusal leaves protected images mapped, and the process refuses a later load (ADR 0003).

What we will revisit:

- The thread-attach order for three or more DLLs. Add a test with three DLLs.
- The TLS call at process detach on a return from the entry point, once its cause is known.
- `ExitProcess` called from a thread routine of a DLL or of the program. Only a call from a thread attach is tested.
- The limits, and the plain-name rule, if a real program needs more or the spec changes.
