# 0006. Console memory library

- Status: accepted
- Date: 2026-12-09

## Context

A real program imports console libraries that a PC does not have, so `retax run` refuses it. The memory library, `xmem.dll`, comes first, because a program needs memory before it can do anything else. The spec is `docs/specs/2026-12-09-xmem.md`. The plan and its ledger, `docs/plans/2026-12-09-xmem.md` and `docs/plans/2026-12-09-xmem.progress.md`, record how each ruling came about. This record says what the code does now. Where the ledger changed a ruling, the text follows the code. The spec of 2026-12-10, `docs/specs/2026-12-10-gpu-memory-setup.md`, and ADR 0007 widened what is accepted, and the points below include that.

## Decision

### Layout

- The crate is `crates/retax-xmem`, one crate for one layer (ADR 0002). Its only dependency is `windows-sys`.
- `checks.rs` and `pages.rs` start with `#![forbid(unsafe_code)]`. `checks.rs` makes no Windows call. `pages.rs` makes its calls through the `Os` trait, which the tests replace with a fake.
- The Windows calls for pages are in `os.rs`. The program's hooks are called from `alloc.rs`. The functions the program calls are in `alloc.rs` and `lib.rs`. So unsafe code is in three modules, not one as the plan said.

### Stopping

- A stop goes through `stop_program(message) -> !` in `crates/retax/src/run.rs`. The first call wins. A later call waits and prints nothing.
- The first call prints `error: {message}`, appends `stopped` to the child's status file, and ends the child with exit code 4 through `end_now`. `end_now` calls `TerminateProcess` on the current process. No end call of the program or its DLLs runs, and no DLL is told that the process ends.
- If the `stopped` line cannot be written, the child prints the reason and ends with `0xC0000001`. The parent reads that as a crash.
- The parent reads a complete `stopped` line as a stop, whatever the exit code and whether or not there is a `returned` line. It prints `error: program was stopped` and exits 1.
- Before `install`, a stop prints its message and calls `std::process::abort`. No program code runs before `install`, so only tests reach this.

### Hooks

- After loading, and before the `loaded` line, the command reads the program's `__XMemAllocationHooks__` export. It is 16 bytes: the allocate address, then the free address, each a little-endian 64-bit value. The read happens once for every program, whether or not the program imports `xmem.dll`.
- The export must be named and must not be a forwarder. Its bytes must lie in readable memory of the program's own image, inside `SizeOfImage`. An export at RVA 0 points nowhere, so the load is refused, as a forwarder is. A real export of the same name still wins.
- Both addresses zero means no hooks. Exactly one zero is refused. A non-zero address must be executable code of the program's own image. Code of a DLL does not count.
- If two exports share the name, the first one counts.
- A refusal is load text, with exit code 3 and no `loaded` line.
- `install(hooks, stop)` is an `unsafe fn`, because `XMemAlloc` and `XMemFree` later call the addresses it is given. The command calls it once, before any program code runs, in an unsafe block with a `SAFETY` comment. The hooks and the stop handler share one `OnceLock`, where the plan had two. This is accepted.

### Allocation

- `XMemAlloc` and `XMemFree` call the program's hooks with the arguments they were given. No lock is held during the call. `XMemFree` passes the address on unchanged.
- Without hooks, `XMemAlloc` and `XMemFree` do what the default functions do. So `XMemFree` with no hooks stops the program, and the message names `XMemFreeDefault`.
- `XMemAllocDefault` gives read-write memory from Windows on a 64 KB boundary, or null. Size 0 gives a 1-byte block. The attributes number is ignored. Both are assumptions.
- `XMemFreeDefault` ignores null. An address that is not a live block from `XMemAllocDefault` stops the program, and the message names the function and the address. The record is taken out and the block is released under one hold of the lock.
- `XMemFreeDefault` is `unsafe extern "system"`, like every other shim that takes a pointer or an address from the program. Its `# Safety` section requires the address to be null or a block that `XMemAllocDefault` returned and that has not been released, and nothing may borrow the block's memory during or after the call. The records check the address as a safeguard, and an address that they do not hold stops the program.
- A default block that the program releases with `VirtualFree` is forgotten. `virtual_free` rounds the address down to 4 KB first, because Windows releases a block for any address in its first 4 KB. A later `XMemFreeDefault` of that block then stops the program.
- `XMemTransferMemory` ignores its arguments and returns success. `XMemIsToolsMemAvailable` returns 0.

### `XMemVirtualAlloc`

- The type must include commit or reserve. Its bits are limited to commit, reserve, top-down and 64 KB pages. `MEM_64K_PAGES` must appear as the whole value `0x20400000`, or not at all. Besides these, the large page bit `0x20000000` is accepted with exactly commit and reserve; the memory then has normal pages on a 2 MB boundary (ADR 0007). Any other type stops the program.
- Console flags must be 0, `0x3`, `0x21`, `0x23`, `0x181`, `0x183` or `0x283`. They are ignored. Any other value stops the program.
- The protection must be one of the eight base values, with optional guard, no-cache or write-combine. The graphics access bits `PAGE_GRAPHICS_*` (`0x800` to `0x40000`) may be added; they are removed before Windows is asked. Windows judges the rest of the combination. This is narrower than the spec's wording.
- Reserve with 64 KB pages and no commit makes a mappable reservation. Its protection must be no access, read-only or read-write, with optional no-cache or write-combine, which are removed. This is narrower than the spec's wording. Any other protection stops the program, and the message names `protect`. The stop comes here, not at the map call, because the map functions take no protection. Mapped pages get the reservation's protection.
- A commit at an address that overlaps a mappable reservation stops the program, and the message names `address`.
- Every other request is a normal `VirtualAlloc` with the program's protection. A Windows failure gives null with Windows' error code.
- A mappable request rounds its address down to 64 KB and its end up. Size 0 fails.
- A stop reads `xmem.dll {function}: {argument} {value} is not understood`, with the value in hex.

### Physical pages

- One section of 2^18 pages (16 GiB) is made with `SEC_RESERVE` at the first page allocation. One view of the whole section is mapped with it. Each new page is committed through that view. A new page reads as zero, and a test checks it.
- Page number `n` is slot `n - 1`. Number 0 is never a page, so a 0 entry means unmap.
- `XMemAllocatePhysicalPages` accepts `MEM_64K_PAGES`, `0x180`, `0x280` and `0x380` as its flags. The pages are 64 KB for each. Any other value stops the program. It gives all the pages asked for, or none. A count above 2^18 is refused before any array is read.
- Freed slots are reused first, last freed first, and zeroed when handed out again. Freed slots are never decommitted, so their memory goes back to Windows only at exit.
- A page freed while mapped becomes released. It keeps its bytes, and its number is not handed out until its last view is unmapped.
- Records: `Vec<Page>` with `Page::{Free, Held { views }, Released { views }}`. A reservation is `Mappable { pages, starts, mapped, protect }`. `starts` holds the placeholder starts, and `mapped` holds the page number at each mapped index.
- A reservation is `VirtualAlloc2` with `MEM_RESERVE | MEM_RESERVE_PLACEHOLDER` and `PAGE_NOACCESS`. Top-down adds `MEM_TOP_DOWN`, with or without an address.
- A page is mapped with `MapViewOfFile3` over a one-page placeholder, with the reservation's protection. A placeholder is split only when a page is mapped (`VirtualFree` with `MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER`). So a mapped page is its own placeholder.
- Unmapping uses `UnmapViewOfFile2` with `MEM_PRESERVE_PLACEHOLDER`.
- Release unmaps every view. It merges the placeholders with `MEM_COALESCE_PLACEHOLDERS` only when the reservation has more than one placeholder. Then it releases the base with `VirtualFree`. Released pages with no views left become free.
- Map row and map scatter: a null list or a 0 entry unmaps. A page already at a place is unmapped first. Scatter checks every entry before it changes anything. A count of 0 succeeds and changes nothing, even outside a reservation.
- These refusals change nothing: a number that is unknown, released, repeated or above 32 bits; an address outside a reservation or not on a 64 KB boundary; a row that leaves its reservation; an overflowing range; a bad scatter entry. A null count pointer, and a null array that needs entries, are refused too.
- A Windows refusal in the middle of a change (map, unmap, split, merge or release) stops the program. The message names the Windows call and its error code. A failed commit or placeholder reservation, which means out of memory, is not a stop: the call fails and nothing changes.
- After a refusal, the last error is `ERROR_INVALID_PARAMETER`. A failed plain allocation, or a `VirtualFree` that is passed to Windows, keeps Windows' own code.

### `VirtualFree`

- retax answers `VirtualFree` under `kernel32.dll` and under the API-set name `api-ms-win-core-memory-l1-1-0.dll`. These rows are always in the stand-in table.
- Without `xmem.dll` imports or a hooks export, a program still gets retax's `VirtualFree` if it imports it, which passes other addresses to Windows.
- For an address inside a mappable reservation, `MEM_DECOMMIT` unmaps the pages that the range overlaps. Size 0 needs the base and unmaps all of them. `MEM_RELEASE` needs the base and size 0, unmaps all, merges and releases. Any other type returns FALSE with `ERROR_INVALID_PARAMETER`.
- Any other address goes to Windows while the lock is held. Its result and error code are returned as they are. A Windows refusal there is not a stop.

### Lock

- One lock guards the default block records and the page records. No program code runs while it is held, and every stop is made after it is released.

### Missing functions: `--stop-on-missing`

- Without the option nothing changes. A program with a missing import is not started, and every missing import is listed.
- With the option, each unanswered import of a library that is not beside the program gets its own 16-byte stand-in. This includes names that are not plain, ordinals, and imports made by a DLL. A missing or forwarded export of a DLL beside the program is still refused, with no stand-in.
- A stand-in is `mov ecx, index`, then `jmp [rip+rel32]` through an 8-byte pointer at the start of the block, then `int3` padding. The pointer holds the address of `missing_called`. The stand-ins start 16 bytes into the block.
- The block is reserved read-write, written, made `PAGE_EXECUTE_READ`, and flushed with `FlushInstructionCache`. It is made after every check passes. It is freed if the load fails later, and kept after a successful protection.
- A stand-in's message is `the program called a missing function: {library} {name}`, with `ordinal {n}` in place of the name for an ordinal. For a DLL the message starts with that DLL's name, as in `mid.dll called a missing function: ...`.
- The block holds at most `MAX_TOTAL_IMPORTS`, which is 1,048,576 stand-ins, so it is about 16 MiB.
- The table of messages is set once, after the load succeeds. A second table aborts the process.
- Two refusals in `missing.rs` for block sizes cannot be reached. They are kept, and a compile-time assert bounds the import count.
- Missing imported variables are not told apart from functions. Writing to one faults, because a stand-in is read-only and executable, and the child is reported as crashed. Reading one gives stand-in bytes.

### Command line

- `retax run [--stop-on-missing] <program>`. The option may come once, before or after the program. A second copy is refused. Any other word that starts with `--` is `unknown option`.
- `run-child` takes the option too. The parent passes it after the program.
- The usage text says that the option stops a program at the first missing function it calls, that a missing imported variable is not told apart from a function, and that retax is not a sandbox.

### Windows facts

Step 1 of the plan recorded what the public pages state. Steps 10 and 14 ran probes.

- Stated, for the argument lists of `XMemAlloc`, `XMemAllocDefault`, `XMemFree`, `XMemFreeDefault`, `XMemFreePhysicalPages`, `XMemMapPhysicalPages`, `XMemMapPhysicalPagesScatter` and `XMemIsToolsMemAvailable`: the public Xbox reference pages in the spec's Sources.
- Not stated. The argument lists of `XMemVirtualAlloc` and `XMemAllocatePhysicalPages` come from the public samples in `AdvancedESRAM` (`TransientCache.cpp` and `PageAllocator.cpp`). The argument list of `XMemTransferMemory` comes from XBOX-MonoGame-NetRumble, `console/NetRumble.Bootstrap/Main.cpp`. Both are named in the spec.
- Stated in Microsoft's documentation: a placeholder from `VirtualAlloc2` can be split by `VirtualFree` at its start; `MapViewOfFile3` with `MEM_REPLACE_PLACEHOLDER` needs the exact base and size; `UnmapViewOfFile2` with `MEM_PRESERVE_PLACEHOLDER`; a `SEC_RESERVE` page committed through a view cannot be decommitted; `TerminateProcess` on the current process does not return; `FlushInstructionCache` is also stated.
- Probe, step 10: `/EXPORT:name,DATA` works in an EXE.
- Probe, step 14: `VirtualAlloc2` with `MEM_TOP_DOWN` is accepted, with or without an address.
- Probe, step 14: `MapViewOfFile3` with `PAGE_NOACCESS` on a placeholder is accepted.
- Probe, step 14: merging a single placeholder fails with error 487, so only reservations that were split are merged.
- Probe, step 14: `VirtualProtect` cannot raise a mapped page from no access or from read-only (error 87). This probe is not kept as a test.
- Memory cost, measured at step 14: creating the 16 GiB section charges nothing. The first page allocation maps its one view, which charges about 32 MB to the process and about 64 MB of system commit.

### Assumptions

No public page states these. Each may turn out wrong.

- Block attributes are ignored, and size 0 gives a 1-byte block.
- `XMemTransferMemory` ignores its arguments.
- Console flags are read as 32 bits. Argument types come from the samples above.
- A reservation of 64 KB pages made without commit is mappable. The flag that marks one is not published.
- Ignoring cache hints does not change what a correct program computes.

### Rejected

- A vectored exception handler for missing imports that point into a no-access range: the program's own first-chance handler would see the fault first.
- `ExitProcess` for a stop: it runs the DLLs' end calls, which is program code, in a state the stop declared broken.
- `std::process::abort` for a stop: it exits with `0xC0000409`, which the parent reports as a crash.
- One placeholder per page up front: a large reservation would need millions of calls.
- Committing a whole section at once (`SEC_COMMIT`): it charges the whole cap at once.
- `retax-xmem` depending on `retax-loader` for `StandIn`: it couples two layers for one struct.
- Windows' Address Windowing Extensions for physical pages: one page cannot be mapped at two addresses, and they need a Windows right that is granted by hand (spec).
- A hand-written list of console functions: each program would need a new entry (spec).
- `--stop-on-missing` as the normal behaviour: a program would start half-supported without anyone asking (spec).

## Consequences

- All physical pages together are at most 16 GiB. More fails, and nothing changes.
- Freed physical pages are never decommitted. A default block goes back to Windows when it is freed.
- Mapped pages are Windows views, so `VirtualQuery` and `VirtualProtect` report them differently from a console. This is the spec's accepted risk.
- A program that uses a console-only flag, type or protection stops at its first such call. The values that are listed above and ignored were seen in public samples or in observation; a value that is not listed still stops the program. This is by design.

## Accepted gaps

- A program can write to the status file. A complete `stopped` line there makes its run a stop, whatever its exit code, so a program that writes one is reported as stopped. A `returned` line there does not hide a stop. Both are accepted, as the other status lines are.
- No test shows that no DLL is told the process ends during a stop.
- A write to a missing imported variable faults and is reported as a crash, not as a named stop.
- No test would catch a stop made while the lock is held.
- No test checks that `install` runs before any DLL start routine.
- The default-free fix has no test. A default block is taken from the records and released in one hold of the lock, so a double free cannot release one block twice. A test needs control over thread scheduling.
- No test covers a second stand-in table. It aborts the process.
- Windows error codes are lost on the reserve, commit and zeroing paths. Those calls report `ERROR_INVALID_PARAMETER`. A refusal (`Failed::Refused`) carries no code.
- `view_added` and `view_gone` ignore a broken record without a message.
- A release whose final `VirtualFree` fails keeps the reservation, and its record holds one placeholder after the merge, as Windows does. A refusal stops the program. The stop is made after the lock is released, so another thread can still take the lock and see the kept reservation before the process ends. Nothing retries the release. The page tests make a release fail through the fake `Os`, and one of them does so after a merge.
- `PageTester` keeps its section, its view and its reservations until the process ends.
- The code says that stand-in memory is released after a late refusal. It does not say why no call can reach that memory.
- No end-to-end case covers a program that imports `VirtualFree` without `xmem.dll` or a hooks export. The test program imports `VirtualFree` from `kernel32.dll` only, so the API-set name is covered only by the stand-in table and the loader's import tests.
- The `VirtualProtect` probe result is not kept as a test.
- A default block that the program releases by a route retax does not see keeps its record. Such a route is a `VirtualFree` that reaches Windows without `virtual_free`: one that the program imports from a library other than `kernel32.dll` and `api-ms-win-core-memory-l1-1-0.dll`, which the system resolver answers, or one that it gets with `GetProcAddress`. If the program then frees that address with `XMemFreeDefault`, after Windows has given the address to another allocation that starts there, that allocation is released.
- With `--stop-on-missing`, the stand-ins of one importing module share that module's name, and the missing imports under one import descriptor share its library name. Each module resolves its own imports, so two modules that import one library each keep their own copy of its name. The copies live for the life of the process, in the table that the stand-ins read. Each stand-in keeps only its own symbol text. Without the option, the refusal list still builds the library name again for each missing import, and it is printed and dropped with the refusal.
