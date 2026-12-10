# Console GPU memory: setup, and what the card can read

Status: approved on 2026-12-10.

## Goal

`retax run` answers the calls a program makes to set up memory for the graphics processor, and retax has a measured
answer to whether Direct3D 12 can let the card use a program's own memory.

## Why

Setting up memory for the graphics processor uses calls such as `d3d12_xs.dll` `D3D12ConfigureVirtualMemoryX`, which
retax does not answer. Answering that call alone gains nothing: the setup also passes `xmem.dll` options that retax
refuses today. The next graphics slices have to know how the card reaches that memory. This is the sixth slice toward
running a title.

## Non-goals

- Letting a program's draws read or write its own memory. That is a later slice, built on this slice's measurement.
- Creating a resource at an address the program chose (the console's `CreatePlacedResourceX` and the like).
- Console device and command list methods, console shaders, `xg_xs.dll`.
- Memory reserved or replaced as placeholders through `XMemVirtualAlloc`. Those types still stop the program.
- Finding what the console-only option bits mean.
- 2 MB pages, and any limit or caching behaviour of console memory.
- Telling the program which console it is on.
- Running a game in a test or in CI.

## Constraints

- Written from scratch. No code is copied or ported from emax or any other project.
- No decryption, copy-protection bypass, keys, SDK headers or game data in the repository, its issues or pull requests.
- Behaviour comes from public Microsoft pages, public Microsoft sample code, the public Windows SDK, and observation of
  the owner's own copy of a program, written down in words. Never game bytes, addresses or disassembly.
- A value retax does not understand stops the program with a message that names it (as in the xmem spec).
- One library per layer (`docs/decisions/0002-one-library-per-layer.md`).
- The program's folder is never written to.
- Windows x64, stable Rust pinned in `rust-toolchain.toml`, MSVC linker. Models: ultraflow's defaults.

## Approach

### `D3D12ConfigureVirtualMemoryX`

`retax-gpu` provides it. It takes the address of a settings structure and returns an `HRESULT`. retax returns success and
changes nothing, because Windows manages the card's address tables itself. It needs no device and no graphics card.

It reads the first 32 bytes of the structure and writes none. The second 32-bit field may hold any value. Any other byte
that is not zero, or a null address, stops the program.

### `xmem.dll`

`retax-xmem` accepts more values. Everything it accepts today stays accepted, and every other value still stops the
program.

- **`XMemVirtualAlloc` console options:** `0x3`, `0x21`, `0x23`, `0x181`, `0x183` and `0x283`, besides 0. They are
  ignored.
- **`XMemVirtualAlloc` type:** the large page bit (`0x20000000`) on its own is accepted with reserve and commit
  together. The memory has normal pages and starts on a 2 MB boundary. With reserve alone or commit alone it still stops
  the program.
- **`XMemVirtualAlloc` protection:** the graphics access bits that the Windows SDK names `PAGE_GRAPHICS_*` (`0x800` to
  `0x40000`) may be added to a protection retax accepts today. They are removed before Windows is asked. A program's own
  access is still set by the rest of the protection. retax does not limit what the card may do.
- **`XMemAllocatePhysicalPages` first argument:** `0x180`, `0x280` and `0x380`, besides the 64 KB page value. The pages
  are 64 KB.

### The measurement

A test in `retax-gpu`, run by hand on this PC and skipped in CI, asks Direct3D 12 to use memory that a program made, and
prints what happened. For each case that opens, the card copies the bytes out and writes bytes back, and both sides are
checked.

| Case | Question |
|---|---|
| The feature check (`D3D12_FEATURE_EXISTING_HEAPS`) | Does the card's driver say it can open existing memory? |
| An ordinary Windows allocation, 64 KB and 256 MB | Does it open, and do both sides see each other's writes, also writes made after opening? |
| The same, write-combined | Does write-combined memory open and behave the same? |
| One physical page mapped by `retax-xmem` | The same. This is how a program's memory looks under retax |
| Several pages mapped in a row | Can one heap cover more than one page, with `OpenExistingHeapFromAddress` or, where the runtime has it, `OpenExistingHeapFromAddress1`? |
| Many pages, one heap each | How long do 10,000 heaps take to open and release? |
| A page unmapped and mapped again | Does it work after the heap is released? Last, and only after every other result is printed: what happens while the heap is open? |

It measures speed, so that the two ways can be compared and not only found possible: the card reading memory in place,
the card reading video memory, and copying into video memory. It records the time to open, free memory and committed
memory before and after, the Windows build, the driver, and the build profile.

`OpenExistingHeapFromFileMapping` is not tried: an earlier project measured on this PC that it can lose committed memory
until a restart.

The result and the choice go into `docs/decisions/0007`: use the program's memory in place, or copy it. It says what was
not measured, including what finding the program's writes would cost for the copying way. Vulkan stays the fallback of
ADR 0005 and is not measured here.

Rejected: building the GPU's use of program memory now. No console call that reads it is answered yet, and the
measurement decides how it would be built.

Rejected: ignoring every console option value. A value that changes behaviour would pass unnoticed.

Rejected: placeholder reservations through `XMemVirtualAlloc` in this slice. They are needed only once a program gets
further into graphics, and the stop message will show it.

## Assumptions

No public page states these. Each may turn out wrong.

- `D3D12ConfigureVirtualMemoryX` only tunes how the console sets up the card's address tables, so doing nothing does not
  change what a correct program computes. Its one argument, return type and 32-byte structure come from observation.
  A program that reads a result back from the structure would read zeros; none was observed doing so.
- The console-only option values choose where and how the console keeps memory, so a PC program computes the same
  without them. The public samples name such options (`XMEM_GRAPHICS`, `XMEM_MAPPABLE`) but not their numbers.
- The large page bit asks only for a page size.
- The graphics access bits mean on the console what their Windows SDK names say.

## Sources

- <https://github.com/microsoft/Xbox-GDK-Samples/tree/main/Samples/Graphics/AdvancedESRAM> (`PageAllocator.cpp`,
  `TransientAllocator.cpp`, `TransientCache.cpp`)
- <https://github.com/microsoft/Xbox-GDK-Samples/tree/main/Samples/Graphics/AMDFidelityFX_FSR3FrameInterpolation>
- <https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device3-openexistingheapfromaddress>
- <https://learn.microsoft.com/en-us/windows/win32/api/d3d12/nf-d3d12-id3d12device3-openexistingheapfromfilemapping>
- <https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_feature_data_existing_heaps>
- <https://learn.microsoft.com/en-us/windows/win32/api/memoryapi/nf-memoryapi-virtualalloc2>
- The Windows SDK header `winnt.h`, for the `PAGE_GRAPHICS_*` numbers.

## Risks

| Risk | Mitigation |
|---|---|
| An ignored option changes behaviour, and a program misbehaves later | Only the listed values pass. Each is listed here and in the code |
| Microsoft says to use existing-memory heaps [only for diagnostics](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_feature_data_existing_heaps), for speed and compatibility reasons | The measurement records what works. ADR 0007 weighs this before choosing in place |
| The measurement removes the graphics device | Small sizes first, run by hand, the risky case last, after the other results are printed |
| retax numbers physical pages 1, 2, 3, and no public page says what numbers a program may expect | Not changed without an observation. A program that depends on them would misbehave without a message |
| A program's GPU allocations are larger than this PC can commit | The allocation fails and returns null, as Windows does. Accepted for now |
| The program takes another path than the one observed and passes another value | It stops with the value named |
| A mistake in unsafe code corrupts memory | Each block states why it is sound; test first; branch review |
| Haiku implements and reviews unsafe code | The orchestrator checks each result; a step Haiku fails twice moves to Sonnet |

## Test seams

- `retax run`, against a test program under `test-titles` that calls `D3D12ConfigureVirtualMemoryX` and passes the new
  values to `xmem.dll`.
- The public functions of `retax-xmem`, and the `retax_gpu` function table, called from their tests.
- The measurement test, run by name.

## Acceptance criteria

- [ ] `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all -- --check`
  pass, the test crates pass fmt and clippy, and CI passes on Windows.
- [ ] A test program calls `D3D12ConfigureVirtualMemoryX`, gets success and runs on, with no graphics device.
- [ ] A settings structure with a non-zero byte outside the second 32-bit field, and a null address, stop the program
  with a message naming the function.
- [ ] A test program allocates with each new option value, type bit and graphics protection bit, and can read and write
  the memory where the rest of the protection allows it.
- [ ] A test program allocates physical pages with each new first argument, maps them and uses them.
- [ ] Memory asked for with the large page bit starts on a 2 MB boundary.
- [ ] A value not listed here or in the xmem spec still stops the program, naming the function, argument and value.
  Placeholder types, and graphics access bits with no other protection, are among them.
- [ ] The measurement test prints a result and the speeds for every case on this PC's RX 6650 XT, and CI does not run
  it.
- [ ] `docs/decisions/0007` records the results and the choice, and says what was not measured.
- [ ] The owner has checked with their own program that a run with `--stop-on-missing` gets past the memory setup.
  Nothing about that run is written to the repository.

## Open questions

None.
