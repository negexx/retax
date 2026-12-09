# Graphics: draw a first triangle through the console calls

Status: approved on 2026-12-09.

## Goal

A test program draws one triangle through console-style Direct3D 12 calls under `retax run`, and checks the pixels it reads back.

## Why

retax can load a program but cannot draw. This is the first slice of the graphics layer on the way to running a title on AMD hardware.

## Non-goals

- A window, showing a picture on screen (the console's `PresentX`) and frame pacing.
- Translating console shaders. That is the shader compiler's own slice.
- Console texture layouts, tiling and compression (`xg_xs.dll`).
- Console memory handling: GPU reading program memory in place, `D3D12ConfigureVirtualMemoryX`, `xmem.dll`.
- Ray tracing, DirectStorage, and any DLL a title ships beside itself.
- Running a game.
- Telling the program which console it is on. The console library slices answer that.
- Speed or memory numbers. They are set when real frames can be timed.
- Intel or NVIDIA hardware, Vulkan, Linux.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No decryption, copy-protection bypass, keys, SDK headers or game data in the repository, its issues or pull requests.
- One library per layer (`docs/decisions/0002-one-library-per-layer.md`).
- Windows x64, stable Rust pinned in `rust-toolchain.toml`, MSVC linker.
- Models: ultraflow's defaults.

## Approach

**Graphics system: Direct3D 12** (decided with the owner). The console's graphics calls are a variant of it. This PC's card reports feature level 12_2 (driver 32.0.21045.29003).
Rejected: Vulkan, because every console call would have to be converted, PIX and Direct3D's crash breadcrumbs (DRED) would be lost, and GitHub's test machines [list no Vulkan driver](https://github.com/actions/runner-images/blob/main/images/windows/Windows2025-Readme.md). It stays the fallback. The choice is reopened if Linux becomes a target, if turning console descriptors into PC ones takes a large share of a frame, or if the design comes to need the GPU to use program memory in place and Vulkan proves able to do it. So that Vulkan stays reachable, the later shader compiler keeps its decoded form of a shader separate from the DXIL writer.
Vulkan is ahead on two points that later slices will meet. Its shaders can use [64-bit memory addresses](https://docs.vulkan.org/refpages/latest/refpages/source/VK_KHR_buffer_device_address.html), which [DXIL](https://github.com/microsoft/DirectXShaderCompiler/blob/main/docs/DXIL.rst) does not have. Giving the GPU a program's own memory is an ordinary extension there, while Microsoft [limits Direct3D 12's way to diagnostics](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_feature_data_existing_heaps). Against it, this PC's driver reports a 2 GiB limit for one memory block.
Rejected: sending commands to the AMD driver directly, because no public Windows interface for it was found ([AMD's PAL](https://github.com/GPUOpen-Drivers/pal/tree/dev/src/core/os) is published without a Windows layer).

Later shader work can load the DXIL it generates: Direct3D 12 [officially accepts shaders that skip Microsoft's signing](https://devblogs.microsoft.com/directx/agility-sdk-1-716-0-preview-1-615-retail-shader-hash-bypass/). A fixed wave size can be asked for [only in compute shaders](https://microsoft.github.io/DirectX-Specs/d3d/HLSL_SM_6_6_WaveSize.html), and this PC's Vulkan driver reports the same limit.

**How console calls map.** A title imports only a few graphics functions by name. Almost everything else is a method on an object those functions return.

- `D3D12XboxCreateDevice` creates a PC Direct3D 12 device and returns retax's own object. Its method table has the console's shape. Each method converts its arguments, including retax objects back to PC objects, and calls the PC object.
- Every object made from the device is wrapped the same way.
- `D3D12SerializeVersionedRootSignature` calls the PC function of the same name.
- A method retax does not implement ends the run with a message naming the object and the method's position in the table.

Rejected: returning the PC objects themselves, because console objects have methods the PC ones lack and may order them differently.

**Layout.** A new crate, `crates/retax-gpu`, holds the graphics code. It contains unsafe code, so `retax-loader` is no longer the only such crate. `crates/retax` adds its functions to the import table it hands the loader.

**Dependency.** Microsoft's `windows` crate, for calling PC Direct3D 12 objects. `windows-sys`, which the loader uses, has no object methods. Rejected: declaring them by hand, because each signature is a chance for a silent mistake.

**Which graphics device.** retax uses an AMD card. Windows' software Direct3D device (WARP) is used only when asked for on the command line, which is how GitHub's machines run the test. With neither, device creation fails and retax says why.

**Shaders for now.** The test program carries small PC shaders written for it, and retax passes them to Direct3D unchanged. A real title ships console shaders, so this path is replaced by the shader compiler.

**Test program.** A second program, `test-titles/graphics`, so the loader's test does not depend on a graphics device. It creates the device, draws one triangle into an off-screen picture, waits for the GPU, reads the picture back and returns one agreed number only if the pixels are right, otherwise a number naming the first failed step. It declares its calls itself.

**Where behaviour comes from** (decided with the owner).

| What | Source |
|---|---|
| PC Direct3D 12 calls and objects | Microsoft's public documentation and DirectX-Headers (MIT) |
| Console-only calls and differences | Mostly observing the owner's own copy of the game on their PC, which includes reading its code there, written down in words. Microsoft's detailed pages for these calls [need an NDA](https://docs.xbox.com/nda/nda-topic-directory); a few public pages name some of them, and only those may be used |
| Never a source | NDA pages, the console SDK, other projects' code |
| Never in the repository | Game bytes, addresses or disassembly |

**Observed on 2026-12-09** (agreed with the owner: read the device setup in the game's code, locally). The code is plain, not packed. Nothing was run.

- `D3D12XboxCreateDevice` takes four arguments: no adapter, a console-only parameter structure, an interface ID and the place for the device. It returns an `HRESULT`, negative on failure.
- The interface ID it asks for is the PC's `ID3D12Device11`. The command queue, command allocator, descriptor heap and command signature are also asked for by their PC IDs. The command list is created by a console-only method, which asks for an ID that is not a PC one.
- These methods are at their PC positions: `Release`; on the device `CreateCommandQueue`, `CreateCommandAllocator`, `CreateDescriptorHeap`, `GetDescriptorHandleIncrementSize`, `GetCustomHeapProperties` and `CreateCommandSignature`; on the command list `Close`; on the descriptor heap the two heap start methods. The queue and heap descriptions are laid out as on the PC.
- **Returned values are passed differently from the PC.** The console's methods follow the plain C rule: a descriptor handle comes back directly as the return value, and for a larger structure the caller passes the result's place first and the object second.
- The console adds methods after the PC's: positions 48, 49, 73 and 79 on the device, and 131 and 132 on the command list.

**Performance target machine** (decided with the owner): this PC, which has a Ryzen 5 5600, a Radeon RX 6650 XT with 8 GB and 16 GB of RAM. A title is to be told it runs on a Series S, which [gives games about 8 GB of its 10 GB](https://www.windowscentral.com/gaming/xbox/microsoft-game-development-kit-update-can-improve-performance-on-xbox-series-s).

The Direct3D 12 choice, the wrapped objects and the sources are recorded in `docs/decisions/0005`.

## Blocked by

Nothing. Slice 3 (issue 5) is not needed, because the test program has no DLL beside it. Slice 4 is not needed either, because the import table this slice adds to is already merged. Both slices add to that table, so whichever merges second follows the other's layout.

## Risks

| Risk | Mitigation |
|---|---|
| The console orders methods differently from the PC, and the test program shares retax's wrong assumption, so the test still passes | Each method's source note says "observed" or "assumed from PC"; an unimplemented position stops the run instead of doing something else |
| The undocumented parameters of `D3D12XboxCreateDevice` are wrong | Taken from the game's own call (see above); retax reads only the interface asked for and writes only the result |
| Direct3D 12 cannot express a console behaviour a title needs | Graphics code stays in one crate; the choice is revisited with Vulkan as the fallback |
| A console program shares its memory with the GPU, and Microsoft limits Direct3D 12's way of doing that to diagnostics | This slice does not use it. The memory-handling slice measures it and decides, with copying the data or Vulkan as the other ways |
| This PC is too small for a title, even as a Series S, or the owner's copy has no Series S mode | Accepted for now; checked when real frames can be timed |
| The software device accepts something the AMD card does not | The test must also pass on the card |
| A mistake in unsafe code corrupts memory | Each block states why it is sound; methods that return a structure are tested, because their calling convention is easy to get wrong |
| Haiku 5.5 implements and reviews unsafe code | Test first; the orchestrator checks each result; GPT-6.2 Sol reviews the branch; a step Haiku fails twice moves to Sonnet |

## Test seams

- The `retax run` command, against the built graphics test program.
- `retax_gpu`'s public device creation, with methods called through the returned table in the crate's tests, on the software device.

## Acceptance criteria

- [ ] `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check` pass, and CI passes on Windows with the software device.
- [ ] The graphics test program builds with `D3D12XboxCreateDevice` and `D3D12SerializeVersionedRootSignature` imported from `d3d12_xs.dll`.
- [ ] `retax run` on it, with the software device, reports the agreed number and exits 0. To return it, the program has found the triangle's colour inside the triangle and the background colour outside it.
- [ ] The same run passes on this PC's RX 6650 XT, and the pull request says so.
- [ ] Without the software device option, retax never uses a non-AMD device. With no AMD card, device creation fails and retax says why.
- [ ] Calling a method retax does not implement ends the run with a message naming the object and the position, and the program does not continue.
- [ ] Releasing the last reference to a retax object frees it and releases the PC object.
- [ ] Every console-only function and method has a one-line source note.
- [ ] The test shaders' source is in the repository.
- [ ] `docs/decisions/0005` exists.

## Open questions

None.
