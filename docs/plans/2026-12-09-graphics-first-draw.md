# Plan: draw a first triangle through the console calls (issue #7)

Spec: `docs/specs/2026-12-09-graphics-first-draw.md`. Mode: critical.
Plan check: claude-opus-5-5 (medium); 3 blockers and 3 majors fixed in steps 1, 2, 4, 5 and 6 (not re-checked).

Implementer (owner's rule, replaces the spec's risk line "a step Haiku fails twice moves to Sonnet"): Haiku by default; `sonnet` at effort `high` for a step that changes unsafe code, or after Haiku fails a step's check once. Review fixes always go to Haiku.

## What is known about the console, and what is assumed

The spec's "Observed on 2026-12-09" list is the source: read from the game's device setup code, nothing was run. It changed this plan in three places (struct returns, table size, device interface ID). Disassembly never enters the repository.

Observed: the device call's four arguments; PC interface IDs for the device (`ID3D12Device11`), queue, allocator, heap and command signature; the PC positions of `Release`, `CreateCommandQueue` 8, `CreateCommandAllocator` 9, `CreateDescriptorHeap` 14, `GetDescriptorHandleIncrementSize` 15, `GetCustomHeapProperties` 26, `CreateCommandSignature` 41, command list `Close` 9, heap starts 9 and 10; the plain C rule for returned values.

Still assumed from the PC, and the test program shares each assumption, so it cannot catch a wrong one:

| # | Assumed | If wrong |
|---|---|---|
| 1 | The other positions the test program uses (device 10, 12, 16, 20, 27, 36; the other list, queue, resource and fence methods) | Calls can go wrong silently (the spec's first risk) |
| 2 | The other description structures and the blob's methods are as on the PC | The same |
| 3 | PC interface IDs for the other objects. The game's command list is made by a console-only method with a non-PC ID, so position 12 is the least certain | The run stops and prints the ID, or names the position |
| 4 | A title touches a graphics object only through its method table | retax's own fields are overwritten |
| 5 | A null result pointer gets whatever the PC answers (`S_FALSE` or `E_UNEXPECTED`, by method) and creates nothing | A title that probes this way sees a different code |

## Approach

A new crate, `crates/retax-gpu`, holds every object the program gets. Each is a heap block (`#[repr(C)]`):

- offset 0: a pointer to a static method table of 512 8-byte entries;
- then an `AtomicU32` reference count and the function that frees this block as its real type;
- then the PC interface it owns (a `windows` crate type).

**Positions.** Position N is at byte 8·N, numbered as in the PC header `d3d12.h` (Windows Kits 10.0.26100). Device: 44 PC positions, `CreateFence` = 36. Command list: 60 PC positions. Descriptor heap `GetCPUDescriptorHandleForHeapStart` = 9. Resource `Map`/`Unmap` = 8/9. Fence `GetCompletedValue`/`SetEventOnCompletion` = 8/9. Queue `ExecuteCommandLists`/`Signal` = 10/14.

**Unimplemented positions.** Every position retax does not implement, up to 511, holds `stop::<N>`. It finds the kind by comparing the table pointer in `this` with the known tables, and stops with "`<object> method <N> is not implemented`". The table has 512 entries because the console's tables are longer than the PC's: position 132 is the highest the game was seen to use.

**The stop.** It prints to stderr and never returns. In the child, the command's hook writes a `stopped` line to the status file, prints `error: <message>` and calls `process::exit(4)` (`ExitProcess`, so the DLL end calls still run, ADR 0004). With no hook set (crate tests), it exits with code 4.

**Inside a loaded program.** Stand-ins run on the program's threads. They never panic or unwind (a panic in an `extern "system"` function aborts and is reported as a crash). They may allocate and print, with `let _ = writeln!(io::stderr(), ...)` because `eprintln!` panics when stderr cannot be written. They never return to the program after a stop.

**Returned values (console rule, not the PC's).** A console method that returns a value follows the plain C rule. A result of 8 bytes, such as a descriptor handle, is the return value: `extern "system" fn(this) -> u64`. A larger one is passed as `fn(out: *mut T, this) -> *mut T`; this slice implements none. retax still calls the PC method the PC way, through the `windows` crate.

**Calling the PC.** Methods call the PC method through its `windows` table field (`Interface::vtable(pc).Method`), so the compiler checks signatures. Every object pointer the program passes is checked: its table pointer must be the expected kind's table, else the run stops; it is then swapped for the PC pointer. Structures that hold objects (pipeline description, barriers, copy locations, the list array) are copied first. Each interface ID asked for is compared with the PC ID of the object retax returns; for the device, `ID3D12Device` and `ID3D12Device11` are both accepted.

**Device choice.** `--software-device` selects WARP. Otherwise retax uses the first non-software adapter with vendor 0x1002. With none, it prints why and returns `DXGI_ERROR_NOT_FOUND`.

**Test shaders.** HLSL in the repository. The test program's `build.rs` compiles them with `D3DCompile` from Windows' `d3dcompiler_47.dll`, through the `windows` crate. No shader tool and no compiled shader in the repository.

**Rejected:** the `windows` crate's `#[implement]` (PC-shaped tables; the console's shape must be retax's own); a stop function per (object, position) pair; tables built at run time; committed shader bytes; compiling shaders at run time in the program; returning `E_NOTIMPL` (the spec says stop); polling for the GPU (`SetEventOnCompletion(value, null)` blocks).

## Steps

Run every cargo command with the MSVC `PATH` prefix from `.claude/CLAUDE.md`. Each behaviour step writes its test first. Steps run one at a time. Every step's check also needs `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` to pass, so nothing is added before the step that uses it.

### 1. Crate skeleton and adapter choice

Unsafe: **no**. Blocked by: none.

Files:
- Modify `Cargo.toml`: add `crates/retax-gpu` to members.
- Create `crates/retax-gpu/Cargo.toml`: workspace lints, no dependencies.
- Create `crates/retax-gpu/src/lib.rs`: `#![warn(clippy::undocumented_unsafe_blocks, clippy::multiple_unsafe_ops_per_block)]`.
- Create `crates/retax-gpu/src/adapter.rs`.

Interface:
- `pub enum DeviceChoice { Amd, Software }`
- `pub struct AdapterInfo { pub vendor_id: u32, pub software: bool }`
- `pub const AMD_VENDOR_ID: u32 = 0x1002`
- `pub fn pick_amd(adapters: &[AdapterInfo]) -> Option<usize>`: the first non-software AMD adapter.
- `pub const NO_AMD_CARD: &str = "no AMD graphics card was found; retax uses only AMD cards, or Windows' software device with --software-device"`

Reuse: none found after searching `vendor`, `adapter`, `stop` in `crates/`.

Check: `cargo test -p retax-gpu` passes, covering: `pick_amd` skips vendors 0x10DE, 0x8086, 0x1414 and a software-flagged AMD adapter, and gives `None` for an empty list.

### 2. Object model, stop, device creation

Unsafe: **yes**. Blocked by: 1.

Files:
- Modify `Cargo.toml`: workspace dependency `windows = { version = "0.101", features = ["Win32_Foundation","Win32_Graphics_Direct3D","Win32_Graphics_Direct3D12","Win32_Graphics_Dxgi","Win32_Graphics_Dxgi_Common"] }`.
- Modify `crates/retax-gpu/Cargo.toml`, `Cargo.lock`, `crates/retax-gpu/src/lib.rs`.
- Create `crates/retax-gpu/src/kind.rs`, `src/object.rs`, `src/stop.rs`, `src/device.rs`.
- Create `crates/retax-gpu/tests/stops.rs`.

Interface (`GUID`, `HRESULT` from `windows::core`):
- `pub const LIBRARY: &str = "d3d12_xs.dll"`
- `pub fn functions() -> Vec<(&'static str, usize)>`: `D3D12XboxCreateDevice` and `D3D12SerializeVersionedRootSignature`. The second is registered now, so a program that imports it loads; until step 6 it stops with "D3D12SerializeVersionedRootSignature is not implemented".
- `pub fn set_device_choice(DeviceChoice)`, `pub fn set_stop_hook(fn(&str) -> !)`: a `OnceLock` each, first call wins.
- `pub fn amd_adapter_present() -> bool`
- `pub unsafe fn create_device(choice: DeviceChoice, riid: *const GUID, device: *mut *mut c_void) -> HRESULT`: `CreateDXGIFactory2`, then `EnumAdapters1` + `GetDesc1` + `pick_amd`, or `EnumWarpAdapter`, then `D3D12CreateDevice` at `D3D_FEATURE_LEVEL_12_0`. With no AMD card it prints `error: {NO_AMD_CARD}` and returns `DXGI_ERROR_NOT_FOUND`. Any other PC failure prints `error: cannot create the graphics device: {hresult}` and returns it. `*device` is written only on success.
- Stand-in: `extern "system" fn d3d12_xbox_create_device(_adapter: *mut c_void, _parameters: *const c_void, riid: *const GUID, device: *mut *mut c_void) -> HRESULT`. Source note: "observed: four arguments, the third the interface ID, the fourth the result".
- `kind.rs`: `pub(crate) enum Kind`, with only the variant `Device` in this step (later steps add theirs); `name()`; `table_of(kind) -> *const Table` and `of_table(*const Table) -> Option<Kind>`; `pub(crate) fn stop_message(kind: Kind, position: usize) -> String`: `"{name} method {position} is not implemented"`.
- `object.rs`:
  - `type Method = *const ();`, `#[repr(transparent)] struct Table([Method; 512])` with `unsafe impl Sync` (immutable data). Each kind's table is a `static`, so each has its own address.
  - `const STOPS: [Method; 512]` holds `stop_at::<N> as *const ()`, written out by nested macros (a const loop cannot vary a const generic). `const fn table(implemented: &[(usize, Method)]) -> Table` copies `STOPS` and overwrites the implemented positions in a `while` loop.
  - `#[repr(C)] struct Header { table: *const Table, refs: AtomicU32, free: unsafe fn(*mut Header) }`, `#[repr(C)] struct Wrapped<T> { header: Header, pc: T }`.
  - `fn wrap<T>(kind, pc: T) -> *mut c_void`: a `Box` with count 1 and `free` set to `free_wrapped::<T>`, which drops the `Box<Wrapped<T>>`.
  - Positions 1 and 2 (`AddRef`/`Release`) are shared by every kind and return the new count. `AddRef` is `fetch_add(1, Relaxed)`. `Release` is `fetch_sub(1, Release)`; when the old count was 1 it does `fence(Acquire)` and calls `free`.
  - `unsafe extern "system" fn stop_at<const N: usize>(this: *const Header) -> !`: reads only the table pointer; one that `of_table` does not know stops with `"method {N} was called on an object retax did not make"`.
  - `fn check_interface(riid: *const GUID, accepted: &[GUID], method: &str)`: null or an ID not in `accepted` stops with `"{method} was asked for interface {guid:?}, which retax does not make"`.
  - The device choice used by `D3D12XboxCreateDevice` is `Amd` when `set_device_choice` was never called.
- `stop.rs`: `pub(crate) fn stop(message: &str) -> !`: calls the hook, or prints `error: {message}` and calls `process::exit(4)`.
- Device table in this step: positions 1 and 2.

Reuse: the loader's `windows-sys` has no object methods; the `#![warn]` lints match `crates/retax-loader/src/lib.rs`.

Check: `cargo test -p retax-gpu` passes on WARP, covering:
- `create_device` returns `S_OK` and a non-null pointer; after `set_device_choice(Software)` the `D3D12XboxCreateDevice` stand-in returns `S_OK`; AddRef through the table returns 2, Release returns 1; a clone of `pc` taken before the last Release shows its count one lower afterwards.
- 8 threads × 10,000 AddRef+Release leave the count unchanged.
- `create_device(Amd, ..)` returns `S_OK` if `amd_adapter_present()`, else `DXGI_ERROR_NOT_FOUND`.
- `tests/stops.rs` re-runs its own binary as a child, chosen by an environment variable; the child fails and stderr holds: device position 17 → `error: device method 17 is not implemented`; position 511 → `device method 511 is not implemented`; `create_device` accepts both `ID3D12Device::IID` and `ID3D12Device11::IID`; unknown interface ID → `D3D12XboxCreateDevice was asked for interface`.
- `stop_message(Device, 17) == "device method 17 is not implemented"`.

### 3. Command wiring: option, stop outcome, stand-ins

Unsafe: **no**. Blocked by: 2.

Files:
- Modify `crates/retax/Cargo.toml` (dependency `retax-gpu`), `src/main.rs`, `src/run.rs`, `src/stand_ins.rs`, `tests/system_dlls.rs`.

Interface:
- `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub struct RunOptions { pub software_device: bool }`, read in a loop so another option is one more arm.
- `Command::Run(PathBuf, RunOptions)`, `Command::RunChild(PathBuf, PathBuf, RunOptions)`.
- `run [--software-device] <program>` (the option comes before the program), `run-child <folder> <program> [--software-device]`; `run_child_process` passes the option to the child. Twice: `--software-device given twice`. Other `--x`: still `unknown option`. `USAGE` shows the option.
- `run_parent(&Path, RunOptions)`, `run_child(&Path, &Path, RunOptions)`.
- `run_child` calls `retax_gpu::set_device_choice(Software)` when asked, and always `retax_gpu::set_stop_hook(stop_program)` before `load_program`.
- `fn stop_program(message: &str) -> !`: writes `stopped` to the status file, prints `error: {message}`, `process::exit(4)`. The file is reached through `static STATUS: OnceLock<File>` holding a `try_clone` made in `child_steps`.
- `Outcome::Stopped`: a complete `stopped` line, exit code 4, no `returned` line, with or without a `loaded` line (the child writes `loaded` before any program or DLL code runs, so a real stop always has one). If the line cannot be written, the child aborts, so a stop is never read as the program ending itself. The report prints `error: program was stopped` and exits 1.
- `stand_ins.rs`: `table()` builds the same `vec!`, then `table.extend(graphics())`; `fn graphics() -> impl Iterator<Item = StandIn>` maps `retax_gpu::functions()` to entries under `retax_gpu::LIBRARY`. The existing table test compares `table()[..expected.len()]`; a new test checks `D3D12XboxCreateDevice` is answered from `d3d12_xs.dll`.
- `system_dlls.rs`: add `d3d12.dll`, `dxgi.dll` and any other System32 DLL the built `retax.exe` now imports.

Reuse: `record`, `classify`, `report` and the `not started` pattern in `run.rs`.

Check: `cargo test -p retax` passes, with new unit tests for: the option cases above; `classify("loaded\nstopped\n", Some(4)) == Stopped`; `stopped` with exit 0, 1 or 3, a crash code, or after a `returned` line keeps today's outcome; a cut-short `stopped` line does not count.

### 4. The graphics test program and the end-to-end stop test

Unsafe: **yes** (test program only). Blocked by: 3.

Files:
- Create `test-titles/graphics/Cargo.toml` (own workspace; lints and profiles as `basic`; `[build-dependencies] windows = { version = "0.101", features = ["Win32_Graphics_Direct3D","Win32_Graphics_Direct3D_Fxc"] }`), `Cargo.lock`.
- Create `test-titles/graphics/build.rs`: link flags as `basic`; `D3DCompile` of `shaders/triangle.hlsl`, `vs`/`vs_5_0` and `ps`/`ps_5_0`, into `OUT_DIR/vs.dxbc` and `ps.dxbc`; `rerun-if-changed`; a compile error panics with the error text.
- Create `test-titles/graphics/shaders/triangle.hlsl`: the vertex shader picks one of (-0.5,-0.5), (0,0.5), (0.5,-0.5) by `SV_VertexID`; the pixel shader returns (1,0,0,1).
- Create `test-titles/graphics/src/main.rs`.
- Modify `crates/retax-loader/tests/common/titles.rs`: `pub fn built_graphics() -> &'static Path`, its own `OnceLock`, same target folder and `TARGET`.
- Create `crates/retax/tests/graphics.rs`.
- Modify `.github/workflows/ci.yml`: a format step and a clippy step for `test-titles/graphics`, one command per step.

The program:
- `#![no_std]`, entry `start`; raw-dylib imports: `d3d12_xs` (`D3D12XboxCreateDevice`, `D3D12SerializeVersionedRootSignature`) and `kernel32` (`GetEnvironmentVariableW`).
- Table positions are named constants; structures are hand-declared `#[repr(C)]` from Microsoft's PC documentation. It asks for the device as `ID3D12Device11`, as the game does. It calls `GetCPUDescriptorHandleForHeapStart` the console way: only the object goes in, the handle is the return value.
- If the link reports `memset`/`memcpy`/`memmove`/`memcmp` unresolved, import them from `ntdll.dll` by raw-dylib; do not write them. Keep every stack frame under 4 KiB, or import `__chkstk` from `ntdll.dll` the same way.
- Target 64×64 `R8G8B8A8_UNORM`, cleared to (0,0,1,1). Readback buffer 16,384 bytes, row pitch 256. Cull none. No vertex buffer. Wait with `SetEventOnCompletion(1, null)`.
- `const PASS: u32 = 0x3D12` (15634). A failed step returns its number: 1 device, 2 queue, 3 allocator, 4 serialize, 5 root signature, 6 pipeline, 7 list, 8 RTV heap, 9 render target, 10 readback buffer, 11 fence, 12 close, 13 signal, 14 wait, 15 completed value < 1, 16 map, 17 pixel (32,32) is not `FF 00 00 FF`, 18 any of (2,2), (61,2), (2,61), (61,61) is not `00 00 FF FF`.
- Right after step 1, if `RETAX_GRAPHICS_TEST_UNIMPLEMENTED` is set, call device position 17 and return 99.

Check: `cargo test -p retax --test graphics` passes: (a) the built `graphics.exe` imports exactly those two names from `d3d12_xs.dll` (parsed with `retax_pe`); (b) `retax run --software-device graphics.exe` with the variable set gives stdout `""`, stderr `"error: device method 17 is not implemented\nerror: program was stopped\n"`, exit 1, no run folder left and the program's folder unchanged. Clippy and fmt on the title are clean.

### 5. Clear and read back

Unsafe: **yes**. Blocked by: 2.

Files:
- Modify `crates/retax-gpu/src/device.rs`, `src/kind.rs` (variants `CommandQueue`, `CommandAllocator`, `CommandList`, `DescriptorHeap`, `Resource`, `Fence`), `src/object.rs`.
- Create `crates/retax-gpu/src/queue.rs`, `src/list.rs`, `src/resource.rs` (resource, descriptor heap, fence, allocator).
- Create `crates/retax-gpu/tests/clear.rs`.

Positions, each with a one-line `Source:` note, `observed` for the positions listed as observed above and `assumed from PC <Interface>::<Method>, position N` for the rest:
- device: 8 `CreateCommandQueue`, 9 `CreateCommandAllocator`, 12 `CreateCommandList` (initial pipeline may be null), 14 `CreateDescriptorHeap`, 20 `CreateRenderTargetView`, 27 `CreateCommittedResource`, 36 `CreateFence`;
- queue: 10 `ExecuteCommandLists` (copy into a `Vec` of PC lists), 14 `Signal`;
- list: 9 `Close`, 16 `CopyTextureRegion` (copies both locations), 26 `ResourceBarrier` (copies; swaps transition, aliasing and UAV resources), 48 `ClearRenderTargetView`;
- descriptor heap: 9 `GetCPUDescriptorHandleForHeapStart` as `fn(this) -> u64` (the console rule);
- resource: 8 `Map`, 9 `Unmap`;
- fence: 8 `GetCompletedValue`, 9 `SetEventOnCompletion`.

This step adds to `object.rs` `unsafe fn pc_of<'a, T>(object: *mut c_void, kind: Kind, method: &str) -> Option<&'a T>`: `None` for null; a table that is not `kind`'s stops with `"{method} was passed an object that retax did not make as a {kind}"`.

A null result pointer is passed to the PC as the PC allows, and nothing is wrapped.

Check: `cargo test -p retax-gpu` passes on WARP, all through the tables: clear a 64×64 target to green, transition, copy to readback, close, execute, signal, wait, and every pixel is `00 FF 00 FF`; heap position 9, called with only the object, returns the PC heap's start value; in `tests/stops.rs`, a fence passed as a barrier's resource stops with `command list method 26 was passed an object that retax did not make as a resource`.

### 6. Draw

Unsafe: **yes**. Blocked by: 4, 5.

Files:
- Modify `crates/retax-gpu/src/device.rs`, `src/list.rs`, `src/lib.rs`, `src/kind.rs` (variants `RootSignature`, `PipelineState`).
- Create `crates/retax-gpu/src/pipeline.rs` (root signature, pipeline state).
- Modify `crates/retax/tests/graphics.rs`.

Positions:
- device: 10 `CreateGraphicsPipelineState` (copies the description, swaps the root signature), 16 `CreateRootSignature`;
- list: 12 `DrawInstanced`, 20 `IASetPrimitiveTopology`, 21 `RSSetViewports`, 22 `RSSetScissorRects`, 30 `SetGraphicsRootSignature`, 46 `OMSetRenderTargets`;
- `d3d12_serialize_versioned_root_signature(desc, blob, error_blob) -> HRESULT` replaces step 2's stopping stand-in, calls the PC function and returns the PC blob unwrapped. Source note: "PC function of the same name; blob shape assumed PC".

Check: `cargo test -p retax --test graphics`, both written first: (c) `retax run --software-device graphics.exe` gives stdout `"program returned 15634\n"`, stderr `""`, exit 0; (d) without the option, the same when `retax_gpu::amd_adapter_present()`, otherwise stdout `"program returned 1\n"` and stderr `"error: {NO_AMD_CARD}\n"`. On this PC (d) runs on the RX 6650 XT, and the pull request says so.

### 7. ADR 0005

Unsafe: **no**. Blocked by: 6.

Files:
- Modify `docs/decisions/0003-child-process-and-helper-dll.md`: its `windows-sys` bullet is about the loader only.
- Create `docs/decisions/0005-graphics-through-direct3d-12.md`, holding: the `windows` crate for Direct3D's object methods and why (`windows-sys` has none); Direct3D 12 and the conditions that reopen Vulkan; wrapped objects (layout, 512-entry static tables, positions, object-type and interface-ID checks, the console's return rule, unwrapped PC blob); sources and the one-line source notes, with what was observed and the four assumptions still open; AMD only, or WARP by `--software-device`; the stop protocol (`stopped` line and exit 4), which extends ADR 0003; shaders compiled at build time by `d3dcompiler_47.dll`; a new unsafe crate (ADR 0002 applies); `retax.exe` imports `d3d12.dll`, `dxgi.dll` and `oleaut32.dll`; a stop ends the process, so the program's other threads may run until it has ended; releasing an object too often is undefined; one command list used from two threads at once is the program's own mistake, as on the PC; a stop raised in a DLL's thread-detach routine ends as a crash, not as stopped (ADR 0004).

Check: every implemented position and both functions have a `Source:` note; full workspace test, clippy and fmt pass; CI is green.

## Acceptance criteria to steps

| Criterion | Steps |
|---|---|
| Test, clippy, fmt, CI with the software device | 1–7, CI in 4 |
| Imports from `d3d12_xs.dll` | 4 (a) |
| Software-device run returns the number | 6 (c) |
| RX 6650 XT run, said in the PR | 6 (d) |
| Never a non-AMD card without the option; reason given | 1, 2, 6 (d) |
| Unimplemented method stops the run | 2, 3, 4 (b) |
| Release frees the object | 2 |
| Source notes | 5, 6, 7 |
| Shader source in the repository | 4 |
| ADR 0005 | 7 |

## Review focus

An object retax did not make (step 5); an unknown interface ID (step 2); concurrent AddRef/Release (step 2); a null optional object, the initial pipeline (step 5); a position far past the PC table length (step 2). Memory ordering of the reference count cannot be tested; the branch review reads it.

## Risks

| Risk | How it shows | Back out |
|---|---|---|
| CI's image lacks WARP or `d3dcompiler_47.dll` | Step 2's tests or the title build fail on CI | Pin a WARP package in CI, or commit compiled shaders with a regeneration test; either needs an ADR note |
| `retax.exe` now imports `d3d12.dll`, `dxgi.dll` | `system_dlls.rs` names them; they load for `inspect` too | Accepted under ADR 0003's trusted-folder rule |
| Wrong layout in a hand-declared structure of the test program | The program returns a step number | Fix against Microsoft's PC documentation |
| The memory slice also changes `retax run` and adds its own stop | Merge conflict in `main.rs`, `run.rs` | The second slice to merge reuses the first one's option parsing and stop path |
| A WARP-only pass | (d) fails on this PC | Fix in retax-gpu; the test stays |
| Unsafe mistake | Crash in the crate tests; branch review | Each unsafe block states why it is sound; revert the step |
