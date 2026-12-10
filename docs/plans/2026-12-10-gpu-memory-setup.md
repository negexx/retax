# Plan: console GPU memory setup, and what the card can read (issue #12)

Spec: `docs/specs/2026-12-10-gpu-memory-setup.md`, approved 2026-12-10. Mode: critical. Branch `ultraflow/gpu-memory`.
Ledger: `docs/plans/2026-12-10-gpu-memory-setup.progress.md`.
Plan check: claude-opus-5-5, 2 blockers and 1 major fixed (steps 1, 2 and 4) with its minor points (steps 1, 2, 4, 5, 6 and 8).

## Approach

All new behaviour sits in the crates that already own each layer.

- **`retax-xmem`** accepts the listed values through one safe change in `checks.rs` and one Windows call added to `os.rs`.
- **`retax-gpu`** gets a new module, `memory.rs`, with the `D3D12ConfigureVirtualMemoryX` stand-in and a safe check of
  its 32 bytes. The stand-in reaches the command through `functions()`, as the device function does.
- **Test program.** A new bin in `test-titles/xmem` makes the end-to-end calls.
- **Measurement.** `crates/retax-gpu/tests/existing_heaps.rs` holds one `#[ignore]` test. It runs each case in its own
  child process, in a fixed order, with the risky case last. Its printed lines are the input to ADR 0007.

**The 2 MB boundary** comes from `VirtualAlloc2` with a `MEM_ADDRESS_REQUIREMENTS` parameter of
`Alignment = 0x20_0000`. The result is one ordinary Windows allocation, which a program frees with
`VirtualFree(base, 0, MEM_RELEASE)`. `retax_xmem::virtual_free` already passes any address outside a mappable
reservation to Windows, so the free path needs no new code.

Rejected:

- **Reserving 4 MB and trimming it.** `VirtualFree` cannot release part of a reservation. The block would have to be
  released and reserved again, which races with other threads, or retax would have to translate the program's
  `VirtualFree` through a new record.
- **Real Windows large pages.** They need the lock-pages right, granted by hand, and the spec says normal pages.
- **One measurement process for all cases.** A removed device or a hang would lose the printed results, or spoil the
  cases after it.
- **Measuring through retax's wrapped objects.** The measurement asks about Direct3D 12 itself, so it calls the
  `windows` crate directly.

## Rulings

1. **Console options.** `XMemVirtualAlloc` console flags may be one of `0, 0x3, 0x21, 0x23, 0x181, 0x183, 0x283` and
   are then ignored. Any other value stops the program, naming `flags`.
2. **Large page bit.**
   - The bit is `MEM_LARGE_PAGES` (`0x2000_0000`) without `MEM_PHYSICAL`. It is accepted only when the type is exactly
     `MEM_COMMIT | MEM_RESERVE | 0x2000_0000`. With `MEM_TOP_DOWN` it stops the program.
   - At address 0 the memory comes from `VirtualAlloc2` with 2 MB alignment.
   - At a non-zero address on a 2 MB boundary, the existing commit-inside-mappable check runs, then
     `os::virtual_alloc(address, size, MEM_COMMIT | MEM_RESERVE, protect)`.
   - A non-zero address off the boundary is refused: null, with `ERROR_INVALID_PARAMETER`.
3. **Graphics access bits.**
   - `PAGE_GRAPHICS_BITS` is the union of the eight `PAGE_GRAPHICS_*` constants of
     `windows_sys::Win32::System::Memory`, which is `0x0007_F800`.
   - The bits are removed before the base check, so graphics bits alone still stop the program.
   - Mappable reservations accept them too: `map_protection` removes them.
   - Windows never gets them.
4. **Physical page flags.** `XMemAllocatePhysicalPages` accepts `MEM_64K_PAGES, 0x180, 0x280, 0x380`. The pages are
   always 64 KB.
5. **`D3D12ConfigureVirtualMemoryX(settings: *const c_void) -> HRESULT`** returns `S_OK`. It reads 32 bytes with one
   `read_unaligned` of `[u8; 32]` and writes nothing.
   - Bytes 4 to 7 may hold anything.
   - Null stops with `D3D12ConfigureVirtualMemoryX was passed a null address`.
   - The first other non-zero byte stops with
     `D3D12ConfigureVirtualMemoryX: settings byte {offset} is {value:#x}, which retax does not understand`.
6. **The measurement stays out of CI.** The test is
   `#[ignore = "run by hand on a PC with an AMD card: docs/plans/2026-12-10-gpu-memory-setup.md"]`. CI runs
   `cargo test --locked --workspace` without `--ignored`, and its release step names only `retax` tests. Clippy still
   compiles the file.
7. **`retax-gpu` takes `retax-xmem` as a dev-dependency only,** for the page cases. ADR 0007 records this as a
   test-only exception to ADR 0002.
8. **Choosing for ADR 0007.** The orchestrator proposes and the owner approves in the pull request.
   - "In place" is chosen only if all of these hold: `feature` says yes; `page-one` and `page-remap` pass all three byte
     checks; `pages-row` passes one way or the other; `pages-many` opens all 10,000 heaps with the device still there.
   - The risky case's result then decides a rule: "retax never unmaps a page under an open heap", or "unsafe; copy".
   - Otherwise the choice is "copy".
   - The ADR weighs the speeds and Microsoft's "diagnostics only" note either way.
9. **Implementer model** (as in ADRs 0005 and 0006). Haiku by default. Sonnet at effort high for a step marked
   "Unsafe: yes", or after Haiku fails a check once. Review fixes go to Haiku.

## Rules for every step

- Write the test first. Prefix every cargo command with the MSVC `PATH` (`.claude/CLAUDE.md`). Each step ends with
  workspace test, clippy `-D warnings` and fmt passing. A step that touches `test-titles/xmem` also runs that crate's
  fmt and clippy, as CI does.
- Each `unsafe {}` block holds one operation and has a `// SAFETY:` comment. `checks.rs` keeps
  `#![forbid(unsafe_code)]`.
- Use synthetic values only. Write no facts about any program, no addresses and no disassembly.
- One commit per step, including any changed `Cargo.lock`. Record each ctx7 lookup in the ledger: what was checked, or
  that ctx7 failed.

## Steps

The steps run in order on one worktree.

### 1. Ledger, and the new values in `checks.rs`

- **Files:** Create `docs/plans/2026-12-10-gpu-memory-setup.progress.md`; Modify `crates/retax-xmem/src/checks.rs`;
  Modify `crates/retax-xmem/src/lib.rs` (only so that it still builds).
- **Interface:**
  - `pub(crate) const CONSOLE_FLAGS: [u32; 7] = [0, 0x3, 0x21, 0x23, 0x181, 0x183, 0x283];`
  - `pub(crate) const PAGE_FLAGS: [u32; 4] = [MEM_64K_PAGES, 0x180, 0x280, 0x380];`
  - `pub(crate) const PAGE_GRAPHICS_BITS: u32` (ruling 3).
  - `Request::Plain { windows_type: u32, windows_protect: u32 }`, and the new `Request::Large { windows_protect: u32 }`.
  - `pub(crate) fn physical_pages_flags(flags: u32) -> Result<(), Stop>`, whose stop is
    `{ function: "XMemAllocatePhysicalPages", argument: "flags", value }`.
  - `virtual_alloc_request` and `map_protection` keep their signatures. The base check strips
    `PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE | PAGE_GRAPHICS_BITS`.
    `windows_protect = protect & !PAGE_GRAPHICS_BITS`.
  - In `lib.rs`: the `Plain` arm uses `windows_protect` in place of `protect`, and a temporary arm
    `Request::Large { .. } => Err(Failed::Refused)` carries `// step 2`. The ledger notes it.
    `x_mem_allocate_physical_pages` calls `checks::physical_pages_flags` in this step, so that nothing added here is
    unused (clippy `-D warnings` would fail on dead code).
- **Reuse:** the `refuse` closure and the test tables. **Blocked by:** none. **Unsafe:** no.
- **Tests:**
  - `accepted_types_become_plain_or_mappable_requests`: each `Plain` gains `windows_protect: PAGE_READWRITE`.
  - `a_protection_is_one_base_value_with_optional_modifiers`: its `Plain` gains `windows_protect: protect`.
  - `protections_that_are_not_one_base_value_name_the_protect_argument`: the case `PAGE_READWRITE | 0x0001_0000`
    becomes `PAGE_READWRITE | 0x0008_0000`, and `0x2000` is added.
  - `other_mapped_protections_name_the_protect_argument`: the case `PAGE_NOACCESS | 0x0800` becomes
    `PAGE_NOACCESS | 0x0008_0000`, and `0x0800` is added.
  - New `listed_console_flags_are_accepted`: each of the 7 values.
  - New `unlisted_console_flags_are_refused`: `0x1, 0x2, 0x22, 0x180, 0x383, 0x8000_0000`.
  - New `the_large_page_bit_needs_reserve_and_commit_together`: `0x2000_3000` gives `Large`. `0x2000_2000`,
    `0x2000_1000`, `0x2010_3000` and `0x2000_0000` are refused, naming `type`.
  - New `graphics_bits_are_removed_from_an_accepted_protection`: each bit with `PAGE_READWRITE` gives
    `windows_protect == PAGE_READWRITE`, and with `PAGE_READONLY | PAGE_GUARD` gives that value.
  - New `graphics_bits_alone_are_refused`: each bit alone.
  - New `a_mappable_protection_drops_graphics_bits`.
  - New `physical_page_flags_are_the_listed_four`: the four values pass; `0, 0x40_0000, 0x480, 0x181` are refused.
- **Check:** `cargo test -p retax-xmem --lib checks` passes, then the workspace gates.

### 2. Large blocks, graphics protections and page flags in the shims

- **Files:** Modify `crates/retax-xmem/src/os.rs`, `crates/retax-xmem/src/lib.rs`, `crates/retax-xmem/tests/shims.rs`.
- **Look up with ctx7 before writing:** `VirtualAlloc2` with `MEM_EXTENDED_PARAMETER` and
  `MemExtendedParameterAddressRequirements` (the rules for `Alignment`, the base address and the size);
  `MEM_ADDRESS_REQUIREMENTS` and `MEM_EXTENDED_PARAMETER` in `windows-sys` 0.101 (`Win32_System_Memory` with
  `Win32_Foundation`, both already enabled), with the type in the low 8 bits of `_bitfield`. No new feature.
- **Interface:**
  - `pub(crate) fn allocate_aligned(size: usize, protect: u32) -> Result<*mut c_void, u32>`. It is safe, because it
    takes new memory only at a place Windows chooses. One call:
    `VirtualAlloc2(null_mut(), null(), size, MEM_RESERVE | MEM_COMMIT, protect, &raw mut parameter, 1)`, with
    `pub(crate) const LARGE_BOUNDARY: usize = 0x20_0000;` added to `checks.rs`, and where
    `requirements = MEM_ADDRESS_REQUIREMENTS { LowestStartingAddress: null_mut(), HighestEndingAddress: null_mut(),
    Alignment: LARGE_BOUNDARY }`, `parameter.Anonymous1._bitfield = u64::from(MemExtendedParameterAddressRequirements
    .cast_unsigned())` and `parameter.Anonymous2.Pointer = (&raw mut requirements).cast()`. On null it returns `last_error()`.
  - In `x_mem_virtual_alloc`, `Request::Large { windows_protect }` follows ruling 2 inside `with_memory`: address 0
    calls `allocate_aligned`; an aligned address runs the same `overlaps_mappable` stop as `Plain`, then
    `os::virtual_alloc`; an unaligned address gives `Err(Failed::Refused)`.
- **Reuse:** `virtual_alloc`, `finish`, `overlaps_mappable`. **Blocked by:** 1. **Unsafe:** yes.
- **Tests** in `tests/shims.rs`:
  - Helper `allocate_with(flags: u32, count: usize) -> Vec<usize>`; the existing `allocate` calls it with
    `MEM_64K_PAGES`.
  - New `listed_console_options_are_ignored`: for each non-zero listed value,
    `x_mem_virtual_alloc(0, PAGE, MEM_COMMIT | MEM_RESERVE, value, PAGE_READWRITE)` is non-null, writable, and released
    by `virtual_free`.
  - New `the_large_page_bit_gives_memory_on_a_2_mb_boundary`: three live blocks of `0x1000`, `PAGE` and `0x30_0000`.
    Each is `% 0x20_0000 == 0`, holds a write to its first and last byte, and `query` shows `MEM_COMMIT`.
    `release(block + 0x1000, 0, MEM_RELEASE)` on the largest fails with `ERROR_INVALID_ADDRESS`, which is Windows' own
    answer for an address that starts no allocation. After
    `release(block, 0, MEM_RELEASE) == 1` each shows `MEM_FREE`.
  - New `a_large_page_request_at_an_address_takes_only_a_2_mb_boundary`: at `PLACE + PAGE` the result is 0 with
    `ERROR_INVALID_PARAMETER`; at `PLACE` the result is `PLACE`, then it is released.
  - New `graphics_access_bits_are_removed_before_windows_is_asked`: for each of the 8 bits, `PAGE_READWRITE | bit` shows
    `Protect == PAGE_READWRITE`, and `PAGE_READONLY | bit` shows `PAGE_READONLY`. A mappable reservation with
    `PAGE_READWRITE | bit` and a mapped page shows `PAGE_READWRITE`.
  - New `listed_physical_page_flags_give_64_kb_pages`: for `0x180, 0x280, 0x380`, allocate 2 pages, map them into
    `reserve(2)`, write and read both, unmap, free (returns 1), release.
  - `a_value_that_is_not_understood_stops_the_program` gains these `child` cases:

    | Case | Message |
    |---|---|
    | `large-reserve` | `xmem.dll XMemVirtualAlloc: type 0x20002000 is not understood` |
    | `large-commit` | `type 0x20001000` |
    | `large-top-down` | `type 0x20103000` |
    | `placeholder` | `type 0x42000` |
    | `graphics-only` | `protect 0x2000` |
    | `unlisted-flags` | `flags 0x2` |
    | `unlisted-page-flags` | `xmem.dll XMemAllocatePhysicalPages: flags 0x480 is not understood` |
- **Check:** `cargo test -p retax-xmem` passes. The ledger records what ctx7 said about alignment and the base address.

### 3. `D3D12ConfigureVirtualMemoryX`

- **Files:** Create `crates/retax-gpu/src/memory.rs`; Modify `crates/retax-gpu/src/lib.rs` (`mod memory;`),
  `crates/retax-gpu/src/device.rs` (`functions()` gains
  `("D3D12ConfigureVirtualMemoryX", memory::configure_virtual_memory as *const () as usize)`),
  `crates/retax-gpu/tests/stops.rs`.
- **Interface:**
  - `pub(crate) const SETTINGS_LEN: usize = 32;`
  - `pub(crate) fn check_settings(bytes: &[u8; SETTINGS_LEN]) -> Result<(), String>`, safe, with the texts of ruling 5.
  - `pub(crate) unsafe extern "system" fn configure_virtual_memory(settings: *const c_void) -> HRESULT`. Null calls
    `crate::stop::stop`. Otherwise one `settings.cast::<[u8; SETTINGS_LEN]>().read_unaligned()`, then `check_settings`;
    an `Err` calls `stop`, and `Ok` returns `S_OK`.
  - Source note: `observed: one argument, the address of a 32-byte structure; returns an HRESULT`.
- **Reuse:** `stop::stop`; the `stand_in(name)`, `assert_stops` and `assert_passes` helpers of `stops.rs`. No new
  Windows API. **Blocked by:** none. **Unsafe:** yes.
- **Tests:**
  - Unit tests in `memory.rs`: `zero_settings_are_accepted`; `the_second_field_may_hold_anything` (bytes 4 to 7 =
    `0xFF`); `a_byte_outside_the_second_field_is_refused` (offsets 0, 3, 8 and 31 set to `0x01`, each message naming
    that offset and `0x1`).
  - In `stops.rs`: case `configure ok` calls the stand-in on `[0u8; 32]` with bytes 4 to 7 = `0xAB` and asserts `S_OK`
    (`assert_passes`); `configure null` stops with `error: D3D12ConfigureVirtualMemoryX was passed a null address`;
    `configure byte`, with byte 8 = 1, stops with `settings byte 8 is 0x1`. None creates a device.
- **Check:** `cargo test -p retax-gpu` passes.

### 4. End to end: the command table, a test program and `retax run`

- **Files:** Modify `crates/retax/src/stand_ins.rs` (new test
  `the_memory_setup_function_is_answered_from_the_console_library`); Create `test-titles/xmem/src/bin/gpu_memory.rs`;
  Modify `crates/retax/tests/xmem.rs`.
- **The program** is `no_std` and `no_main`, uses `#[path = "../common.rs"] mod common` and returns `PASS` from `start`,
  as `xmem_plain.rs` does.
  - Imports, declared in the file: from `d3d12_xs` (raw-dylib)
    `D3D12ConfigureVirtualMemoryX(settings: *const c_void) -> i32`; from `xmem`, `XMemVirtualAlloc`,
    `XMemAllocatePhysicalPages`, `XMemMapPhysicalPages`, `XMemFreePhysicalPages`; from `kernel32`,
    `GetEnvironmentVariableW`, `VirtualFree`, `VirtualQuery`.
  - Checks, through `static CHECKS: [fn() -> bool; 7]` read with `read_volatile`, which keeps base relocations as
    `PAIRS` does. When check *n* fails the program returns *n*:
    1. Configure `[0u32; 8]` with field 1 = `0xFFFF_FFFF` returns 0.
    2. Each listed console flag, 0 included, commit and reserve, read-write: the memory can be written and read, and `VirtualFree`
       release succeeds.
    3. Three live large blocks (the sizes of step 2) are on 2 MB boundaries and writable, and after `VirtualFree` they
       show `MEM_FREE`.
    4. Each graphics bit with `PAGE_READWRITE` gives memory that can be written and read.
    5. Each graphics bit with `PAGE_READONLY`: `VirtualQuery` shows `PAGE_READONLY`, and the first byte reads 0.
    6. A mappable reservation with `PAGE_READWRITE | 0x2000`: one mapped page can be written and read, then it is
       unmapped, freed and released.
    7. For `0x180`, `0x280` and `0x380`: allocate 2 pages, map them, write and read, unmap, free.
  - Cases through `RETAX_TEST_XMEM_CASE`, compared as `case_is` does (the program keeps its own copy):

    | Case | What it calls |
    |---|---|
    | `configure-null` | configure with null |
    | `configure-byte` | configure with byte 8 = 1 |
    | `unlisted-flags` | console flags `0x2` |
    | `large-reserve` | type `0x2000_2000` |
    | `large-commit` | type `0x2000_1000` |
    | `placeholder` | type `0x42000` |
    | `graphics-only` | protect `0x2000` |
    | `unlisted-page-flags` | page flags `0x480` |

    An unknown case returns `0x0BAD`. A case that is not stopped returns `0x0BAE`.
- **Interface** in `tests/xmem.rs`: `fn run_program_case(name: &str, program: &str, case: &str) -> Output`, the body of
  today's `run_case`; `run_case(name, case)` calls it with `"xmem_plain.exe"`.
- **Reuse:** `copy_xmem_title`, `assert_errors_then`, `assert_passed`, and the title's `build.rs`, whose
  `rustc-link-arg-bins` already covers a new bin. **Blocked by:** 2, 3. **Unsafe:** none in retax; the test program has
  FFI blocks with `SAFETY` comments.
- **Tests:**
  - `the_gpu_memory_program_passes_its_checks`: `assert_passed(&run_xmem("gpu_memory", "gpu_memory.exe"))`, with no
    `--software-device`. It must not go through `run_program_case`, which always sets the case variable, and an empty
    value would still put the program in case mode.
  - One test per stopping case, with `assert_errors_then(&output, &[message], "program was stopped")` and the messages
    of ruling 5 and step 2.
  - `run_program_case` already checks that no temp folder is left and that the title folder is unchanged.
- **Check:** `cargo test -p retax --test xmem` passes, also with `--release` (CI runs it so). fmt and clippy for
  `test-titles/xmem` pass.

### 5. Measurement: harness, header and the `feature` case

- **Files:** Modify `crates/retax-gpu/Cargo.toml` (dev `windows` features gain `Win32_System_Memory`,
  `Win32_System_ProcessStatus`, `Win32_System_SystemInformation`), `Cargo.lock` if it changes; Create
  `crates/retax-gpu/tests/existing_heaps.rs`.
- **Look up with ctx7:** `ID3D12Device::CheckFeatureSupport` with `D3D12_FEATURE_EXISTING_HEAPS`;
  `IDXGIAdapter::CheckInterfaceSupport` with `IDXGIDevice::IID` for the driver version; `GlobalMemoryStatusEx`; `GetPerformanceInfo`.
- **Interface:**
  - `const CASE: &str = "RETAX_HEAP_CASE";`
  - `const CASES: [&str; 10] = ["feature", "plain-64k", "plain-256m", "write-combined-64k", "write-combined-256m",
    "page-one", "pages-row", "pages-many", "page-remap", "page-unmap-open"];` Until a later step fills a case, it
    prints `{case}: not built yet`.
  - `const CASE_LIMIT: Duration = Duration::from_secs(300);`
  - `fn report(case: &str, key: &str, value: impl Display)` prints `{case}: {key} {value}` and flushes stdout.
  - `fn memory_line() -> String` gives `avail {MiB} MiB, commit {MiB} MiB`, from `ullAvailPhys` and from
    `CommitTotal * PageSize`.
  - `fn amd_adapter() -> Option<IDXGIAdapter1>`: the first non-software adapter with vendor `0x1002`, a loop of the
    test's own as in `crates/retax/tests/graphics.rs`.
  - `fn device(adapter) -> ID3D12Device3`: `D3D12CreateDevice` at `D3D_FEATURE_LEVEL_12_0`.
  - `#[test] #[ignore = "…ruling 6…"] fn existing_heaps_on_this_pc()`:
    - **As a child** (`CASE` is set): runs that one case and returns. With no AMD card it prints `{case}: no AMD card`.
    - **As the parent:**
      1. Prints `header: windows {cmd /c ver, trimmed}`, `header: adapter {Description} device {DeviceId:#06x}`,
         `header: driver {a}.{b}.{c}.{d}` (the four 16-bit parts of the `i64`, high first) and
         `header: profile {release|debug}` (from `cfg!(debug_assertions)`).
      2. For each of `CASES` in order: prints `--- {case}`, spawns `current_exe()` with
         `["existing_heaps_on_this_pc", "--exact", "--ignored", "--nocapture", "-q"]`, the env `CASE`, and inherited
         stdout and stderr; polls `try_wait` every 100 ms up to `CASE_LIMIT`; kills the child on timeout; prints
         `{case}: exit {code}` or `{case}: timed out after 300 s`.
      3. Before the last case, prints and flushes
         `--- every other case is done; the next case unmaps a page under an open heap`.
    - The parent never fails on a result. It panics only if a child cannot be spawned.
  - `feature` prints `{case}: supported yes|no`.
- **Lints:** the file starts with an `#![allow(clippy::…, reason = "…")]` for what its helpers need (`expect_used`,
  `arithmetic_side_effects` and the like), as `crates/retax-xmem/tests/shims.rs` does.
- **Reuse:** the child pattern of `tests/stops.rs`; the adapter loop of `crates/retax/tests/graphics.rs`.
  **Blocked by:** none. **Unsafe:** yes, in test code.
- **Check:** `cargo test -p retax-gpu --test existing_heaps` reports `1 ignored`.
  `grep -n -- "--ignored" .github/workflows/ci.yml` finds nothing. With `RETAX_HEAP_CASE=feature`, `cargo test -p
  retax-gpu --release --test existing_heaps -- --ignored --exact existing_heaps_on_this_pc --nocapture` prints
  `feature: supported …` and no header.

### 6. Measurement: the GPU helper and the four ordinary cases

- **Files:** Modify `crates/retax-gpu/tests/existing_heaps.rs`.
- **Look up with ctx7:** `ID3D12Device3::OpenExistingHeapFromAddress` (must the address start an allocation, how is the
  size chosen, what are the heap flags); `CreatePlacedResource` on that heap (the buffer needs
  `D3D12_RESOURCE_FLAG_ALLOW_CROSS_ADAPTER`, initial state `COMMON`); implicit state promotion for buffers, which is
  why no barriers are used; `VirtualAlloc` with `PAGE_WRITECOMBINE` in the `windows` crate.
- **Interface:**
  - `struct Gpu { device: ID3D12Device3, queue: ID3D12CommandQueue, allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList, fence: ID3D12Fence, next: u64 }` with:
    - `fn new(device) -> Self` (a direct queue);
    - `fn buffer(&self, heap: D3D12_HEAP_TYPE, bytes: u64) -> ID3D12Resource` (committed);
    - `fn placed(&self, heap: &ID3D12Heap, bytes: u64) -> ID3D12Resource`;
    - `fn open(&self, address: *const c_void) -> windows::core::Result<(ID3D12Heap, Duration)>`;
    - `fn copy(&mut self, from: &ID3D12Resource, to: &ID3D12Resource, bytes: u64) -> Duration` (reset,
      `CopyBufferRegion`, close, execute, signal, `SetEventOnCompletion(value, HANDLE::default())`, which blocks);
    - `fn best_of_5(&mut self, from, to, bytes) -> f64` (GB/s from the fastest of 5 copies).
  - `fn pattern(seed: u8, offset: usize) -> u8 { u8::try_from(offset % 251).unwrap_or(0) ^ seed }`, with seeds
    `A = 0x11`, `B = 0x5A`, `C = 0xC3`.
  - `fn first_wrong(bytes: &[u8], seed: u8) -> Option<usize>`.
  - `fn check_heap(case, gpu, memory: *mut u8, bytes: usize)`. `memory` already holds pattern A. In order:
    1. Prints `memory before`.
    2. Opens the heap and prints `open ok in {us} us, heap {SizeInBytes} bytes`, or `open failed {hresult:#010x}` and
       returns.
    3. Prints `memory open`.
    4. Copies a placed buffer to a `READBACK` buffer and prints `bytes out ok|wrong at {n}`.
    5. Copies an `UPLOAD` buffer holding B into the placed buffer and prints `bytes back ok|wrong at {n}`, comparing
       program memory.
    6. Writes C into program memory, copies again and prints `writes after open ok|wrong at {n}`.
    7. Copies the placed buffer to a `DEFAULT` buffer and prints `in place read {gbps:.2} GB/s ({bytes} bytes, best of
       5)`.
    8. Drops the heap and prints `memory released`.
    9. Prints `device ok`, or `device removed {err.code().0:#010x}` from the error of `GetDeviceRemovedReason`.
  - `plain-64k` and `plain-256m` use `VirtualAlloc(None, size, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE)`; the
    `write-combined` cases add `PAGE_WRITECOMBINE`. Sizes `0x1_0000` and `0x1000_0000`. Each frees with
    `VirtualFree(.., 0, MEM_RELEASE)`.
  - `plain-256m` also prints `video memory read {gbps} GB/s` (`DEFAULT` to `DEFAULT`, best of 5) and `copy into video
    memory {gbps} GB/s`: the fastest of 5 runs of `copy_nonoverlapping` from program memory into a mapped `UPLOAD`
    buffer followed by a GPU copy from upload to default, timed together.
- **Reuse:** step 5's helpers. **Blocked by:** 5. **Unsafe:** yes, in test code.
- **Check:** clippy and fmt pass. Each of the four cases, run with `RETAX_HEAP_CASE`, prints every line above.

### 7. Measurement: the page cases

- **Files:** Modify `crates/retax-gpu/Cargo.toml` (`[dev-dependencies] retax-xmem = { path = "../retax-xmem" }`),
  `Cargo.lock`, `crates/retax-gpu/tests/existing_heaps.rs`.
- **Look up with ctx7:** `ID3D12Device13::OpenExistingHeapFromAddress1` and which runtime has it. It is in `windows`
  0.101 under the enabled `Win32_Graphics_Direct3D12` feature.
- **Interface** (`PageTester`: `reserve(0, n * PAGE, false, PAGE_READWRITE)`, `allocate(n)`,
  `map_row(base, n, Some(&numbers))`, unmap with `map_row(base, n, None)`):
  - `page-one`: 1 page filled with A, then `check_heap`.
  - `pages-row`: 4 pages filled with A.
    - `OpenExistingHeapFromAddress(base)` prints `one call covers {SizeInBytes} bytes`, or the `open failed` line, and
      drops the heap.
    - Then `device.cast::<ID3D12Device13>()`. On `Err` it prints `OpenExistingHeapFromAddress1 not in this runtime`.
    - Otherwise `OpenExistingHeapFromAddress1(base, 4 * PAGE)` runs the steps of `check_heap`. For this, add
      `check_heap_with(case, gpu, memory, bytes, open: impl Fn(&Gpu) -> windows::core::Result<ID3D12Heap>)`, and make
      `check_heap` call it.
  - `pages-many`: 10,000 pages in one reservation. Prints `memory before`; opens one heap per page into a
    `Vec<ID3D12Heap>` and prints `opened {n} of 10000 in {ms} ms`, plus `first failure {hresult:#010x} at page {i}` on a
    failure; prints `memory open`; drops the `Vec`; prints `released in {ms} ms`, `memory released` and the device line.
- **Reuse:** `PageTester`, `PAGE`. **Blocked by:** 6. **Unsafe:** yes, in test code.
- **Check:** clippy and fmt pass. `page-one`, `pages-row` and `pages-many` run by `RETAX_HEAP_CASE`.

### 8. Measurement: map again, and the risky case last

- **Files:** Modify `crates/retax-gpu/tests/existing_heaps.rs`.
- **Interface:**
  - `fn copy_polled(&mut self, from, to, bytes, limit: Duration) -> bool`: polls `GetCompletedValue` every 10 ms up to
    `limit` and never blocks for longer.
  - `page-remap`: 1 page; run `check_heap`, so the page ends holding C; unmap, then map the same number at the same
    address; print `map again ok|{Failed:?}`; run the checks again with C as the first pattern. For this,
    `check_heap_with` gains `first_seed: u8`, and `check_heap` passes seed A.
  - `page-unmap-open`, every line flushed:
    1. 1 page filled with A; open a heap; copy to readback and print `bytes out`.
    2. Unmap the page with the heap still open; print `unmap while open ok|{Failed:?}`.
    3. `copy_polled` to readback with a 10 s limit; print `copy after unmap done|timed out after 10 s` and the device
       line. If done, print `bytes after unmap same|zero|other at {n}`.
    4. Map the page again; print `map again`. If the copy of 3 finished, repeat the polled copy and print `bytes after
       map again …` and the device line. If it timed out, the list is still in use: print
       `copy after map again skipped` and record nothing more on it.
    5. Drop the heap; print `released`.
- **Reuse:** step 6's helpers. **Blocked by:** 7. **Unsafe:** yes, in test code.
- **Check:** clippy and fmt pass, and `cargo test --workspace` still reports the test as ignored. The implementer runs
  `page-remap` only. **The implementer does not run `page-unmap-open` or the whole test.**

### 9. Run by hand, then the ADRs (orchestrator, with the owner)

- **Files:** Create `docs/decisions/0007-gpu-reads-program-memory.md`; Modify
  `docs/decisions/0006-console-memory-library.md` (the console flag, type, protection and page flag points name the
  listed values and point to the 2026-12-10 spec and ADR 0007); Modify the ledger.
- **The run:**
  1. Close other GPU work, because the last case can reset the display driver.
  2. `cargo test -p retax-gpu --release --test existing_heaps -- --ignored --exact existing_heaps_on_this_pc
     --nocapture`, with its output saved to a file outside the repository.
  3. The ADR copies the numbers by hand.
- **ADR 0007**, from `0001-template.md`, accepted after the owner approves, dated the day of the run: the header lines;
  one row per case (opened, the three byte checks, in-place GB/s, open time, memory before, open and released, device);
  the two baselines; the `pages-many` times; the risky case's lines; the choice under ruling 8, weighed against
  Microsoft's diagnostics-only note; the dev-dependency exception; the large-page way and its free path; and **not
  measured:** what finding the program's writes would cost for the copy way; textures and resources at program
  addresses; 2 MB pages; other GPUs and drivers; CPU writes while the GPU reads;
  `OpenExistingHeapFromFileMapping` (excluded, with the spec's reason); Vulkan (it stays ADR 0005's fallback).
- **Owner check** (the last acceptance criterion): the owner runs their own program with `--stop-on-missing`. The
  orchestrator asks only whether it got past the memory setup, and writes nothing about that run to the repository.
- **Blocked by:** 4, 8.
- **Check:** the ADR has every row and the "not measured" list; the workspace gates pass; CI passes on the pull request.

## Acceptance criteria to steps

| Criterion | Steps |
|---|---|
| test, clippy, fmt, test crates, CI | every step; CI on the pull request |
| `D3D12ConfigureVirtualMemoryX` succeeds with no device | 3, 4 |
| null address or a stray byte stops, naming the function | 3, 4 |
| each new option, type bit and graphics bit allocates and is usable | 1, 2, 4 |
| physical pages with each new first argument | 1, 2, 4 |
| large page memory on a 2 MB boundary | 2, 4 |
| unlisted values, placeholder types and graphics-only protection still stop | 1, 2, 4 |
| the measurement prints every case on the RX 6650 XT and stays out of CI | 5 to 9 |
| ADR 0007 | 9 |
| the owner's own run | 9 (owner) |

## Review focus

1. A large-page request off the 2 MB boundary, or inside a mappable reservation (step 2: refused, and the existing
   stop).
2. Graphics bits with `PAGE_GUARD` or cache bits on a mappable reservation (step 1 tables).
3. A non-zero byte only at offset 31, the last byte read (step 3).
4. `VirtualFree` of a large block at an inner address: Windows judges it, as today (step 2).
5. The measurement's parent and child mixed up (step 5's check runs a child alone and expects no header).

## Risks

| Risk | How it shows | Back out |
|---|---|---|
| `VirtualAlloc2` alignment needs a size or base that Windows refuses here | step 2 tests fail; ledger has the ctx7 answer | Change the plan: reserve 4 MB, release, reserve again at the aligned address, three tries |
| Existing-heap opens fail for retax's page views | `page-one` prints `open failed` | A result, not a bug; ADR 0007 chooses copy |
| The risky case removes the device or resets the display | `device removed`, a screen flash, or a timeout | Run by hand only, last, in its own process; the parent kills after 300 s |
| `pages-many` commits 640 MB, and the section view more | the `memory open` line | Accepted on this PC; recorded |
| Haiku gets unsafe code wrong | test crash, branch review | Ruling 9; revert the step |

The whole slice backs out by reverting the branch. The xmem change only widens what is accepted, the new stand-in only
answers a name that is refused today, and the measurement test is ignored.
