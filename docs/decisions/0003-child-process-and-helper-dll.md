# 0003. Child process and helper DLL

- Status: accepted
- Date: 2026-12-09

## Context

A program's crash or exit must not take the report with it. The program also needs per-thread data, which Windows sets up on every thread it starts.

## Decision

- `retax run` starts a second copy of retax as `retax run-child <folder> <program>`. The child loads the program into its own memory and runs it. It writes `loaded` to a `status` file in `<folder>` once the program is loaded, and `returned N` when the program returns. The parent reports from that file and from the child's exit code.
- A child that wrote `loaded` but not `returned`, and exited with a code of 0xC0000000 or above, or with 0x80000003 (breakpoint), is reported as crashed. Any other exit is reported as the program ending itself.
- Per-thread data comes from a generated helper DLL, written into a new folder under the user's temp folder. Windows loads it, and the slot Windows assigns is written into the program's index variable. Windows then sets up the data on every thread.
- Thread start and stop reach the program through retax's own TLS callback in `.CRT$XLB`, which forwards them to the program's thread routines.
- Windows calls go through `windows-sys`, Microsoft's raw bindings.
- Rejected:
  - loading in the command's own process, because a crash or exit takes the report with it;
  - writing a changed copy of the program for Windows to load, because it gives up control of loading and Windows may refuse the copy;
  - calling an unpublished Windows function, because an update can break it;
  - reserving a fixed block inside retax, because it limits the size and is hard to place correctly from Rust;
  - declaring each Windows function by hand, because each signature is a chance for a silent mistake.

## Consequences

- The helper DLL needs a writable temp folder, and security software may block it. A block is reported as a load error. The folder is removed after the child process ends.
- Crash detection is a heuristic. A program that calls `ExitProcess` with a crash code is reported as crashed. The program could do this on purpose; that is accepted.
- One program per process. A second load in the same process is refused. Revisit this when DLLs beside the program are loaded.
- Process detach is forwarded only while the program is running.
- The helper DLL must have an import directory, even an empty one. Without it Windows loaded the DLL but gave it no TLS slot (seen on Windows 11 build 26300). This is not in Microsoft's documentation, so a Windows update could change it; the two-thread load test would show that.
- Reading a thread's data relies on the TEB field at `gs:[0x58]` and the per-slot pointer array, which Microsoft does not document; the two-thread load test would show a change.
