# 0003. Child process and helper DLL

- Status: accepted
- Date: 2026-12-09
- Partly superseded by 0008: the child and the program's per-thread data

## Context

A program's crash or exit must not take the report with it. The program also needs per-thread data, which Windows sets up on every thread it starts.

## Decision

- `retax run` starts a second copy of retax as `retax run-child <folder> <program>`. The child loads the program into its own memory and runs it. It writes `loaded` to a `status` file in `<folder>` once the program is loaded, and `returned N` when the program returns. If the program is loaded but cannot be run, as when a DLL's start routine reports failure, the child writes `not started` after `loaded` and exits with 3. The parent reports from that file and from the child's exit code.
- A `returned N` line counts only when the child exited with 0. A child that exited with a code of 0xC0000000 or above, or 0x80000001 to 0x80000004 (guard page, misalignment, breakpoint, single step), is reported as crashed, even if it wrote `returned`. Any other exit is reported as the program ending itself. A `not started` line counts only with exit code 3 and no `returned` line; then the program is reported as not started. The parent reads at most 4 KiB of the status file.
- ADR 0005 and ADR 0006 add the `stopped` line, which `stop_program` writes when the program calls something retax does not implement or cannot honour. The parent counts a complete `stopped` line as a stop, whatever the exit code and whether or not a `returned` line is also there. That overrides the exit code rules above. The program is reported as stopped, and `retax run` exits 1. `stop_program` writes the line and then ends the child with `TerminateProcess`, so no end call of the program or its DLLs runs. If the line cannot be written, the child exits with `0xC0000001`, which is reported as a crash. ADR 0006 records the details.
- Per-thread data comes from a generated helper DLL, written into a new folder under the user's temp folder. Windows loads it, and the slot Windows assigns is written into the program's index variable. Windows then sets up the data on every thread.
- Thread start and stop reach the program and its DLLs through retax's own TLS callback in `.CRT$XLB`, which forwards them to the thread routines and entry points of each module (ADR 0004).
- The loader's Windows calls go through `windows-sys`, Microsoft's raw bindings. Direct3D's object methods go through the `windows` crate, which has them and `windows-sys` does not (ADR 0005).
- Rejected:
  - loading in the command's own process, because a crash or exit takes the report with it;
  - writing a changed copy of the program for Windows to load, because it gives up control of loading and Windows may refuse the copy;
  - calling an unpublished Windows function, because an update can break it;
  - reserving a fixed block inside retax, because it limits the size and is hard to place correctly from Rust;
  - declaring each Windows function by hand, because each signature is a chance for a silent mistake.

## Consequences

- The helper DLL needs a writable temp folder, and security software may block it. A block is reported as a load error. The folder is removed after the child process ends.
- Crash detection is a heuristic. A program that calls `ExitProcess` with a crash code is reported as crashed. The program could do this on purpose; that is accepted.
- One program and its DLLs per process. A second load in the same process is refused.
- Process detach is forwarded only while `run` is working, and only to the modules that have started.
- The helper DLL must have an import directory, even an empty one. Without it Windows loaded the DLL but gave it no TLS slot (seen on Windows 11 build 26300). This is not in Microsoft's documentation, so a Windows update could change it; the two-thread load test would show that.
- Reading a thread's data relies on the TEB field at `gs:[0x58]` and the per-slot pointer array, which Microsoft does not document; the two-thread load test would show a change.
- A program that calls `RtlCaptureStackBackTrace` (crash reporters, profilers) gets a stack that ends at its own first frame. Windows' capture call stops at the first return address inside an image it does not know as a module, although `RtlLookupFunctionEntry` and `RtlVirtualUnwind` walk the program's frames correctly through the registered exception table. The test program therefore unwinds by hand. This slice does not change it.
- retax's own folder is trusted. `retax.exe` and the generated helper DLL are loaded by Windows' normal search, so a file or manifest placed next to `retax.exe` can redirect which DLL Windows selects. retax reads the DLLs that the program imports from the program's own folder, and Windows does not search that folder for them (ADR 0004). The system-folder check after `LoadLibraryExW` is a second line of defence, not a guarantee against code placed by someone who can already write to retax's install folder. `retax.exe` links the C runtime statically so that it does not depend on `VCRUNTIME140.dll`, and a test checks that it imports only system DLLs.
- Loading a program that has per-thread data reads the slot array at `gs:[0x58]` once on the loading thread to check the helper DLL. On a Windows version that does not grow that array for threads that already exist, the read could go past it. It is the same reliance as above and cannot be bounded without Windows internals.
- `Loaded::run` is an `unsafe fn`: the program's code runs with the user's full rights and may corrupt the process. The command uses a child process so that this costs only the child. The loader checks that addresses lie in executable memory of the loaded image, not that the code follows the calling convention.
- Thread attach and detach events are dropped until the process-start routines of every module have returned. A thread that a routine creates during process attach does not get its attach event. Real Windows would delay these events instead.
- The check that a program is not in the temp folder compares canonical paths. A program reached through a network share or a drive alias of the temp folder can pass it, and retax then writes its short-lived run folder beside the program. The folder is removed again, so this is accepted.
- A thread whose start and exit both reach the callback before thread events open gets neither event; a thread that spans the opening can get only the exit event.
- If Windows refuses a module's protection, or its exception table, after some module was protected, the protected images stay mapped and their helper DLLs are unloaded. The process then keeps its claim, so a later load is refused, and the command's child exits. The loader has no way to free a protected image.
- A refused load unloads the helper DLL but leaves the helper file in its run folder; the command removes the folder after the child ends.
