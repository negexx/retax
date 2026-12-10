# 0005. Graphics through Direct3D 12

- Status: accepted
- Date: 2026-12-10

## Context

A console title draws through console-only Direct3D 12 functions and the methods of the objects they return. retax answers those calls with a PC Direct3D 12 device. This record covers the first slice, which draws one triangle and reads it back. The spec is `docs/specs/2026-12-09-graphics-first-draw.md`, the plan is `docs/plans/2026-12-09-graphics-first-draw.md`, and the ledger `docs/plans/2026-12-09-graphics-first-draw.progress.md` holds the rulings made while building it.

Not in this slice: showing a picture in a window, console shaders, console texture layouts, console memory handling, and DLLs that a title ships beside itself.

## Decision

### Graphics system: Direct3D 12

- retax calls Direct3D 12 on the PC. The console's graphics calls are a variant of it.
- Rejected: Vulkan. Every console call would need converting, PIX and Direct3D's crash diagnostics (DRED) would be lost, and GitHub's Windows test machines list no Vulkan driver. Vulkan is the fallback.
- Rejected: sending commands to the AMD driver directly. No public Windows interface for it was found.
- Reopen the choice if Linux becomes a target, if converting console descriptors to PC ones takes a large share of a frame, or if the design needs the GPU to read program memory in place and Vulkan can do that.
- Vulkan is ahead on 64-bit addresses in shaders and on in-place memory. Later slices meet both. So that Vulkan stays reachable, the later shader compiler is to keep its decoded shader apart from the DXIL writer. Nothing of that compiler exists yet.

### The `windows` crate

- `crates/retax-gpu` uses Microsoft's `windows` crate, version 0.101. The loader keeps `windows-sys`, which has no object methods (ADR 0003).
- Rejected: declaring the methods by hand, because each signature is a chance for a silent mistake.
- A method calls the PC method through its `windows` table field, so the compiler checks the signature.
- `retax-gpu` makes OS calls and holds unsafe code, as ADR 0002 allows. Each unsafe block says why it is sound, and clippy warns when one has no `SAFETY:` comment.

### Wrapped objects

Layout:

- Each object is one heap block, `#[repr(C)]`. Offset 0 holds a pointer to its kind's method table. Then come the reference count (`AtomicU32`) and the function that frees the block as its real type. Then comes the PC interface the object owns.
- Each kind has its own static table of 512 entries, 8 bytes each. An entry is a method, or a stop.
- Position N is at byte 8N, numbered as in the PC header `d3d12.h` (Windows Kits 10.0.26100, per the plan).
- The table has 512 entries because the console's tables are longer than the PC's. The highest position the game was seen to use is 132 (observed).

Implemented positions:

| Kind | Positions |
|---|---|
| Device | 1, 2, 8, 9, 10, 12, 14, 16, 20, 27, 36 |
| Command queue | 1, 2, 10, 14 |
| Command allocator | 1, 2 |
| Command list | 1, 2, 9, 12, 16, 20, 21, 22, 26, 30, 46, 48 |
| Descriptor heap | 1, 2, 9 |
| Resource | 1, 2, 8, 9 |
| Fence | 1, 2, 8, 9 |
| Root signature, pipeline state | 1, 2 |

Checks on each call:

- A position retax does not implement stops the run. The stop names the object and the position, for example `device method 17 is not implemented`. It takes the first two arguments, because a method that returns a structure takes the place for the result before the object. It reads a pointer only when that pointer is a live object retax made, so a result place is never read. retax keeps the addresses of its live objects in a set behind a mutex: `wrap` adds one, and the release that frees it removes it. If neither argument is such an object, the message is `method N was called on an object retax did not make`.
- An object argument must be of the kind the method expects. Otherwise the run stops with `<method> was passed an object that retax did not make as a <kind>`. A null object is passed on as null.
- An interface ID the program asks for must be the one retax makes. The device accepts `ID3D12Device` or `ID3D12Device11`. Any other ID, or a null one, stops the run, and the ID is printed.
- Structures that hold objects are copied before the call: the pipeline description, barriers, copy locations and the command list array. The copy gets the PC objects, and the program's own structure keeps retax's objects. A test checks this for the pipeline description.
- An array that retax copies stops the run when it is null but its count is not zero, when the count is above 65,536, and, for barriers, when a barrier's type is unknown.

Reference counts:

- Position 1 (`AddRef`) adds one and returns the new count. Position 2 (`Release`) gives one back. The release that takes the count to zero frees the block, which drops the PC object it owns.
- A test has 8 threads each take and give back 10,000 references. The count is the same afterwards.
- The count stops at 4,294,967,295. An object that reaches it is never freed, because retax can no longer tell how many references it has.

Returned values (the console's rule, not the PC's):

- A result of 8 bytes or less is returned as the value, for example `fn(this) -> u64`.
- Of the implemented methods, the descriptor heap's start (position 9) is the one where the PC writes the handle through a pointer and the console returns it.
- A larger result would be passed as `fn(out, this) -> out`. No such method is implemented yet.
- retax still calls the PC method the PC way.

Null result pointers:

- A null result pointer goes to the PC unchanged, and nothing is wrapped. The PC answers `S_FALSE` or `E_UNEXPECTED`, depending on the method. The device function gives `S_FALSE` for a null pointer when a device could be made, as `D3D12CreateDevice` does.

Blob:

- `D3D12SerializeVersionedRootSignature` calls the PC function and returns the PC's blob unwrapped. The program calls the blob's methods directly, so their positions are assumed to be the PC's.

Rejected:

- The `windows` crate's `#[implement]`, because its tables have the PC's shape.
- A stop function for each object and position.
- Tables built at run time.
- Returning the PC objects themselves, because console objects have methods the PC ones lack and may order them differently.
- Returning `E_NOTIMPL` for unimplemented methods. The spec says stop.
- Polling for the GPU. The wait uses a null event, which is assumed to block (see the test program).
- Shader bytes committed to the repository, or shaders compiled by the program at run time.

### Devices

- Without `--software-device`, retax uses the first non-software adapter with vendor ID 0x1002. With none, it prints the reason and returns `DXGI_ERROR_NOT_FOUND`. Any other failure prints its `HRESULT`.
- With `--software-device`, retax uses Windows' software device (WARP).
- The device is created at feature level 12_0.
- The unit test `only_an_amd_card_is_used_when_the_software_device_is_not_asked_for` checks the adapter's LUID against the first AMD card. The end-to-end check (d) cannot tell WARP from the card, so it does not show this.

### Shaders and the test program

- The test shaders are HLSL in `test-titles/graphics/shaders/triangle.hlsl`. No compiled shader is committed.
- `build.rs` compiles them at build time with `D3DCompile`. The `windows` crate links that function to Windows' `d3dcompiler_47.dll`. The retax-gpu tests call `D3DCompile` too, for two small shaders of their own.
- The test program is `no_std`. It imports `D3D12XboxCreateDevice` and `D3D12SerializeVersionedRootSignature` from `d3d12_xs.dll`, `GetEnvironmentVariableW` from `kernel32`, and `memset` from `ntdll`.
- It draws a red triangle on a blue 64 x 64 picture and reads it back. It returns 15634 (`0x3D12`) when every step passes. A failing step returns its number, from 1 to 18.
- The centre pixel (32, 32) must be red. Five background pixels must be blue: (2, 2), (61, 2), (2, 61), (61, 61) and (20, 20). The last one lies inside a vertically mirrored triangle, so a mirrored draw fails. The plan named four.
- The wait uses `SetEventOnCompletion` with a null event, then checks that the fence reached 1. That the null event blocks is assumed, not checked against Microsoft's documentation.
- These are PC-style shaders written for the test. A real title ships console shaders, which is a later slice.

### Stop protocol (extends ADR 0003)

- A stop writes `stopped` as one line to the status file, prints `error: <message>`, and calls `process::exit(4)`. On Windows, `process::exit` calls `ExitProcess` directly.
- The parent counts a complete `stopped` line as a stop, with any exit code and beside any other line. Then the report prints `error: program was stopped` and exits with 1. A cut-short `stopped` line does not count. Without a complete one, exit code 4 is not a stop; the program is reported as having ended itself. After a stop the exit code is not always 4: it can be 0 when the program's entry thread returns just before the stop exits, and a crash code in the case below.
- `loaded` is written before any program or DLL code runs, so a stop from program code always comes after it.
- If the `stopped` line cannot be written, the child prints the failure and the message, then calls `process::abort()`. On this toolchain (1.100.1), that fast-fails the process with 0xC0000409, which the parent reads as a crash. A probe built with the pinned toolchain exited with that code. A test in `run.rs` gives the child a read-only status file and checks that it ends as a crash.
- A stop raised in a DLL's thread-detach routine ends the process with 0xC0000409. On build 26300, `ExitProcess` from such a routine ends the process with that code before any process-detach call (ADR 0004). The `stopped` line is written, so the parent reports a stop, and no end call runs.
- The hook is written not to panic. Its stderr writes ignore errors (`let _ = writeln!`), because `eprintln!` panics when stderr cannot be written. If a hook panics anyway, `stop` prints the message and aborts, so the run reads as a crash and never as a program that ended itself.
- Without a hook, as in the crate tests, a stop prints and exits with 4.
- A stop ends the process. Other program threads may run until it has ended. The ledger rules that "the program does not continue" means this.
- The DLLs' end calls are meant to run on this exit, as ADR 0004 describes. ADR 0004 tested `ExitProcess` only when it is called from a thread attach. A stop from program code is not tested.
- `run` reads `--software-device` before the program and passes it to `run-child`, which accepts it anywhere.

### Undefined behaviour the program keeps

As on the PC: releasing an object more times than it has references is undefined, and one command list used from two threads at once is the program's own mistake.

### Imports

- `retax.exe` now imports `d3d12.dll`, `dxgi.dll` and `oleaut32.dll`, checked on the built file. `crates/retax/tests/system_dlls.rs` names them. Windows loads them for every command, `inspect` included. This is accepted under ADR 0003's trusted-folder rule.

## Consequences

What gets easier:

- An unimplemented method ends the run with its object and position.
- The console's table shape lives in retax's own code, and each position has a source note.
- The `windows` crate checks the PC signatures at compile time.

What gets harder:

- Each new method needs a position, a stand-in, a source note and a test.

### Observed and assumed

Observed on 2026-12-09, by reading the owner's own copy of the game's device setup code, locally, and writing down what it does. Nothing was run.

- `D3D12XboxCreateDevice` takes four arguments: no adapter, a console-only parameter structure that retax does not read, the interface ID, and the place for the device. It returns an `HRESULT`.
- The device is asked for as `ID3D12Device11`. The command queue, allocator and descriptor heap are asked for by their PC IDs.
- These are at their PC positions: `Release`; device 8, 9, 14, 15, 26 and 41; command list 9 (`Close`); descriptor heap 9 and 10.
- Returned values follow the plain C rule.
- The command list is made by a console-only method, assumed to be device position 12, which asks for an ID that is not a PC ID.
- Observed positions that retax does not implement yet, so they stop: device 15, 26 and 41, and heap 10.
- The console adds methods after the PC's: device 48, 49, 73 and 79; command list 131 and 132.

Assumed. The test program shares these assumptions, so it cannot catch a wrong one.

| # | Assumed | If wrong |
|---|---|---|
| 1 | The other positions retax uses: `AddRef` (1), device 10, 12, 16, 20, 27 and 36, and the other list, queue, resource and fence positions | Calls can go wrong without a message |
| 2 | The other description structures and the blob's methods are as on the PC | The same |
| 3 | The PC interface IDs of the other objects. The console's command list ID is not known, so retax accepts only the PC's ID. A title that asks with its own ID is stopped, and the ID is printed | The run stops and prints the ID, or names the position |
| 4 | A title touches a graphics object only through its method table | retax's own fields are overwritten |
| 5 | A null result pointer gets the PC's answer and creates nothing. Measured on WARP in step 5, not on the card | A title that probes this way sees a different code |

### Sources

- Every implemented method and both exported functions have a one-line `Source:` note in `crates/retax-gpu/src`. Each method's note says `observed` or `assumed from PC`. The blob function's note says its shape is assumed as on the PC. The 28 methods (`AddRef` and `Release` count once each) and the two functions all have one. None was missing.

### Open limits

- Arrays passed straight to the PC are not checked. retax never reads them, so a bad array crashes in Direct3D instead of stopping with a message.
- A stop leaves other program threads running until the process ends.
- CI has not run on this branch. WARP and `d3dcompiler_47.dll` on CI's image are unchecked.
- A title that ships its own `d3d12_xs.dll` beside it gets that DLL, not retax's, because DLLs beside the program are looked up first (ADR 0004).
- The swap in an aliasing barrier is tested on its own. A draw with one is not, because the PC rejects it on the resources retax can make.
- A stop raised while a thread exits is tested with a Rust thread-local value, not with a loaded DLL.
- The reference count's memory ordering cannot be tested. The comments argue it, and review reads it.
- The end-to-end check (d) cannot tell WARP from the card.
- The null-event wait is assumed to block. Null result answers were measured on WARP only.

### Rulings made while building this

From the ledger. Each is checked against the code as built.

- Implementer: Haiku by default; Sonnet at high effort for a step that changes unsafe code, or after Haiku fails a step's check once; review fixes go to Haiku. This is a process rule, so no code depends on it. The ledger shows Sonnet wrote steps 2, 4, 5 and 6, which changed unsafe code.
- Sources: disassembly may not enter the repository. Reading the game's code locally and writing down what it does, in words, is allowed, and that is the source of the observed list. Checked: the repository holds no disassembly, game bytes or game addresses. The machine code in the tests is built from the repository's own sources, or written out by the tests, such as the test DLLs' stub `mov eax, value; ret`.
- Null result pointers: the device function gives `S_FALSE` (step 2). Other methods pass the PC's answer through (step 5). Checked in `device.rs` and `clear.rs`.
- Stop: "the program does not continue" means the process is ended. Checked: `stop_program` calls `process::exit(4)`.
- Null arrays, counts above 65,536, and unknown barrier types stop the run (step 5). Checked in `object::copied` and `list::resource_barrier`.
- Arrays passed straight to the PC are not checked (step 6). Checked: the functions for viewports, scissor rectangles, render-target views, clear colour and root-signature bytes pass them on unread.
- `run-child` accepts `--software-device` anywhere, and `run` only before the program (step 3). Checked in `main.rs`.
- The review's ADR finding (step 2): this record names the `windows` crate, and ADR 0003's `windows-sys` bullet is narrowed.
- The pull request for step 6 cites the LUID test for "never a non-AMD device", not check (d). Checked: see Devices.

### What we will revisit

- The command list's interface ID, once the game's value is known, and whether retax should accept more than the PC's ID.
- A test for a stop from program code with the DLL end calls.
- A method with a larger result, `fn(out, this) -> out`, when one is needed.
- A draw with an aliasing barrier, once retax can make placed resources.
- Vulkan, if one of the conditions above applies.
