//! The console's setup of GPU memory, end to end. It calls the function that sets up the card's address tables, with a
//! 32-byte settings structure, and the memory functions with each option, type bit, protection and page flag that retax
//! accepts. It returns `PASS` when its seven checks pass, and the number of its first failed check otherwise. The
//! variable `RETAX_TEST_XMEM_CASE` names a case, which runs in place of the checks. Each stopping case calls a function
//! with a value that retax does not understand, which must stop the program: `configure-null`, `configure-byte`,
//! `unlisted-flags`, `large-reserve`, `large-commit`, `placeholder`, `graphics-only` and `unlisted-page-flags`. Any other
//! name returns `UNKNOWN_CASE`.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::mem::size_of;
use core::ptr::{null, null_mut, read_volatile, with_exposed_provenance_mut, write_volatile};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::PASS;

// The Direct3D 12 console library, `d3d12_xs.dll`. The signature is the one that the spec records: one argument, the
// address of a 32-byte structure, and an `HRESULT` as the result.
#[link(name = "d3d12_xs", kind = "raw-dylib")]
unsafe extern "system" {
    fn D3D12ConfigureVirtualMemoryX(settings: *const c_void) -> i32;
}

// The console memory functions, `xmem.dll`. The signatures are those of the public samples and documentation, as they are
// in `xmem_plain`.
#[link(name = "xmem", kind = "raw-dylib")]
unsafe extern "system" {
    fn XMemVirtualAlloc(
        address: *mut c_void,
        size: usize,
        allocation_type: u32,
        console_flags: u32,
        protect: u32,
    ) -> *mut c_void;
    fn XMemAllocatePhysicalPages(flags: u32, count: *mut usize, numbers: *mut usize) -> i32;
    fn XMemFreePhysicalPages(count: usize, numbers: *const usize) -> i32;
    fn XMemMapPhysicalPages(
        address: *mut c_void,
        count: usize,
        numbers: *const usize,
    ) -> *mut c_void;
}

// Windows functions from kernel32.dll: the case variable is read with `GetEnvironmentVariableW`, memory is released with
// `VirtualFree`, and `VirtualQuery` gives the state and the protection of memory. Each signature is the one in Microsoft's
// documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
    fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32;
    fn VirtualQuery(
        address: *const c_void,
        information: *mut MemoryInformation,
        length: usize,
    ) -> usize;
}

/// The variable that names a case.
const CASE_VARIABLE: &[u8] = b"RETAX_TEST_XMEM_CASE";
/// The code that `start` returns when the variable names a case that this program does not have.
const UNKNOWN_CASE: u32 = 0x0BAD;
/// The code that `start` returns when a case that must stop the program did not.
const NOT_STOPPED: u32 = 0x0BAE;
/// The size of a page, which is 64 KB, and two and four pages in bytes.
const PAGE: usize = 0x1_0000;
const TWO_PAGES: usize = 2 * PAGE;
const FOUR_PAGES: usize = 4 * PAGE;
/// The boundary that memory with the large page bit starts on, which is 2 MB.
const LARGE_BOUNDARY: usize = 0x20_0000;
/// The sizes of the three large blocks of check 3.
const LARGE_SIZES: [usize; 3] = [0x1000, PAGE, 0x30_0000];
/// The allocation types, and the state of memory that is free, as `VirtualQuery` reports it.
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_FREE: u32 = 0x1_0000;
/// The large page bit, which asks for normal pages on a 2 MB boundary.
const MEM_LARGE_PAGES: u32 = 0x2000_0000;
/// `MEM_LARGE_PAGES` with `MEM_PHYSICAL`: the first argument of a console allocation of 64 KB physical pages.
const MEM_64K_PAGES: u32 = 0x2040_0000;
/// A placeholder reservation, which `XMemVirtualAlloc` does not take.
const MEM_RESERVE_PLACEHOLDER: u32 = 0x4_0000;
/// The protections that the checks use.
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
/// The graphics access bit `PAGE_GRAPHICS_READWRITE`, which is 0x2000 in the Windows SDK.
const PAGE_GRAPHICS_READWRITE: u32 = 0x2000;
/// The eight graphics access bits, `PAGE_GRAPHICS_*`, of the Windows SDK.
const GRAPHICS_BITS: [u32; 8] = [
    0x800, 0x1000, 0x2000, 0x4000, 0x8000, 0x1_0000, 0x2_0000, 0x4_0000,
];
/// The console flags that `XMemVirtualAlloc` accepts, which it ignores.
const CONSOLE_FLAGS: [u32; 7] = [0, 0x3, 0x21, 0x23, 0x181, 0x183, 0x283];
/// The first arguments that `XMemAllocatePhysicalPages` accepts besides `MEM_64K_PAGES`.
const PAGE_FLAGS: [u32; 3] = [0x180, 0x280, 0x380];
/// The bytes that `takes_writes` writes into the first and the last byte of a block.
const FIRST_VALUE: u8 = 0x5C;
const LAST_VALUE: u8 = 0xA3;
/// The names of the cases that stop the program.
const CONFIGURE_NULL: &[u8] = b"configure-null";
const CONFIGURE_BYTE: &[u8] = b"configure-byte";
const UNLISTED_FLAGS: &[u8] = b"unlisted-flags";
const LARGE_RESERVE: &[u8] = b"large-reserve";
const LARGE_COMMIT: &[u8] = b"large-commit";
const PLACEHOLDER: &[u8] = b"placeholder";
const GRAPHICS_ONLY: &[u8] = b"graphics-only";
const UNLISTED_PAGE_FLAGS: &[u8] = b"unlisted-page-flags";

/// A case: the name that selects it, and the function that makes the call that must stop the program.
type Case = (&'static [u8], fn());

/// `MEMORY_BASIC_INFORMATION`, which `VirtualQuery` fills in. The checks read only the state and the protection.
#[repr(C)]
#[derive(Default)]
#[allow(
    dead_code,
    reason = "VirtualQuery fills every field, and the checks read only the state and the protection"
)]
struct MemoryInformation {
    base: usize,
    allocation_base: usize,
    allocation_protect: u32,
    partition_id: u16,
    region_size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

/// The checks, in order: check *n* is the *n*th entry, and a failing check makes `start` return *n*. `start` reads the
/// static with a volatile load, so that the function pointers stay in the image and the linker emits base relocations.
/// The loader refuses an image with none.
static CHECKS: [fn() -> bool; 7] = [
    configure_ok,
    console_flags_work,
    large_blocks_work,
    graphics_bits_read_write,
    graphics_bits_read_only,
    mappable_graphics_bit,
    physical_page_flags_work,
];

/// The cases that stop the program, with the names that select them.
static CASES: [Case; 8] = [
    (CONFIGURE_NULL, configure_null_case),
    (CONFIGURE_BYTE, configure_byte_case),
    (UNLISTED_FLAGS, unlisted_flags_case),
    (LARGE_RESERVE, large_reserve_case),
    (LARGE_COMMIT, large_commit_case),
    (PLACEHOLDER, placeholder_case),
    (GRAPHICS_ONLY, graphics_only_case),
    (UNLISTED_PAGE_FLAGS, unlisted_page_flags_case),
];

/// The name of `RETAX_TEST_XMEM_CASE` as Windows takes it, ending in a zero.
fn case_variable() -> [u16; 32] {
    let mut name = [0u16; 32];
    for (slot, byte) in name.iter_mut().zip(CASE_VARIABLE) {
        *slot = u16::from(*byte);
    }
    name
}

/// Whether `RETAX_TEST_XMEM_CASE` is set. A call with a null buffer and size 0 gives back the size that the value needs,
/// which is 0 when the variable is not set, and it writes nothing.
fn case_is_set() -> bool {
    let name = case_variable();
    // SAFETY: `name` holds the variable's name and ends in a zero, as the call needs. The null buffer of size 0 asks
    // only for the size, so the call writes nothing.
    unsafe { GetEnvironmentVariableW(name.as_ptr(), null_mut(), 0) != 0 }
}

/// Whether `RETAX_TEST_XMEM_CASE` holds `case`. The characters are compared one by one, so no call to `memcmp` is made.
fn case_is(case: &[u8]) -> bool {
    let name = case_variable();
    let mut value = [0u16; 32];
    // SAFETY: `name` ends in a zero, and `value` has room for the 32 characters that the call may write.
    let len = unsafe { GetEnvironmentVariableW(name.as_ptr(), value.as_mut_ptr(), 32) };
    usize::try_from(len) == Ok(case.len())
        && value.iter().zip(case).all(|(a, b)| *a == u16::from(*b))
}

/// Writes `value` into the byte at `address`, which the caller gives inside memory that the program has allocated or
/// mapped for writing.
fn poke(address: usize, value: u8) {
    // SAFETY: the caller gives an address inside memory that the program has allocated or mapped for writing.
    unsafe { write_volatile(with_exposed_provenance_mut(address), value) };
}

/// Reads the byte at `address`, which the caller gives inside memory that the program has allocated or mapped.
fn peek(address: usize) -> u8 {
    // SAFETY: as for `poke`.
    unsafe { read_volatile(with_exposed_provenance_mut(address)) }
}

/// Whether the first and the last byte of the `len` bytes at `address` take a write and give it back. `len` is at least 2.
/// A null address gives false, so a block that failed to allocate is not written.
fn takes_writes(address: usize, len: usize) -> bool {
    if address == 0 {
        return false;
    }
    let last = address.wrapping_add(len.saturating_sub(1));
    poke(address, FIRST_VALUE);
    poke(last, LAST_VALUE);
    peek(address) == FIRST_VALUE && peek(last) == LAST_VALUE
}

/// Releases the block or reservation at `address` with `VirtualFree`, as `MEM_RELEASE` takes it with a size of 0. Gives
/// true when Windows releases it.
fn release(address: usize) -> bool {
    // SAFETY: `address` is the base of a block or reservation that the program made and has not released, or it is 0 or
    // an address that starts none. The call releases only a whole allocation, and nothing uses the memory afterwards.
    unsafe { VirtualFree(with_exposed_provenance_mut(address), 0, MEM_RELEASE) != 0 }
}

/// Whether the block at `block` takes writes, as `takes_writes` checks it, and whether it is then released. Both are
/// done, so a block that does not take writes is still released.
fn used_then_released(block: usize, len: usize) -> bool {
    let usable = takes_writes(block, len);
    let released = release(block);
    usable && released
}

/// Allocates `size` bytes with `XMemVirtualAlloc`, with the given type, console flags and protection, at an address that
/// Windows chooses. Gives the address, or 0 when the call fails.
fn virtual_alloc(size: usize, allocation_type: u32, console_flags: u32, protect: u32) -> usize {
    // SAFETY: a null address asks for new memory at an address of the call's own choice, and the call writes none of the
    // program's memory.
    let block =
        unsafe { XMemVirtualAlloc(null_mut(), size, allocation_type, console_flags, protect) };
    block.expose_provenance()
}

/// Reserves `size` bytes that physical pages can be mapped into, with `protect`. Gives the base, or 0 when the
/// reservation fails.
fn reserve_mappable(size: usize, protect: u32) -> usize {
    virtual_alloc(size, MEM_RESERVE | MEM_64K_PAGES, 0, protect)
}

/// Allocates `N` physical pages with `flags`, and gives their numbers. Gives `None` when the call fails or a number is 0.
fn allocate_pages<const N: usize>(flags: u32) -> Option<[usize; N]> {
    let mut count = N;
    let mut numbers = [0usize; N];
    // SAFETY: `count` is one `usize`, and `numbers` has room for `N` numbers, which the call may write.
    let done = unsafe { XMemAllocatePhysicalPages(flags, &raw mut count, numbers.as_mut_ptr()) };
    (done != 0 && numbers.iter().all(|&number| number != 0)).then_some(numbers)
}

/// Maps the pages `numbers` in a row from `address`, as `XMemMapPhysicalPages` does. Gives `address`, or 0 when the call
/// is refused.
fn map_row(address: usize, numbers: &[usize]) -> usize {
    // SAFETY: `numbers` holds `numbers.len()` numbers, which the call reads.
    let mapped = unsafe {
        XMemMapPhysicalPages(
            with_exposed_provenance_mut(address),
            numbers.len(),
            numbers.as_ptr(),
        )
    };
    mapped.expose_provenance()
}

/// Unmaps `count` pages in a row from `address`, which a null list does. Gives `address`, or 0 when the call is refused.
fn unmap_row(address: usize, count: usize) -> usize {
    // SAFETY: a null list has no numbers for the call to read.
    let unmapped =
        unsafe { XMemMapPhysicalPages(with_exposed_provenance_mut(address), count, null()) };
    unmapped.expose_provenance()
}

/// Frees the pages `numbers`, as `XMemFreePhysicalPages` does. Gives 1 when the call succeeds.
fn free_pages(numbers: &[usize]) -> i32 {
    // SAFETY: `numbers` holds `numbers.len()` numbers, which the call reads.
    unsafe { XMemFreePhysicalPages(numbers.len(), numbers.as_ptr()) }
}

/// The state and the protection of the memory at `address`, as `VirtualQuery` gives them. Both are 0 when the query fails.
fn query(address: usize) -> MemoryInformation {
    let mut information = MemoryInformation::default();
    // SAFETY: `information` is as large as the length that the call is given, and the call writes no more than that.
    unsafe {
        VirtualQuery(
            with_exposed_provenance_mut(address),
            &raw mut information,
            size_of::<MemoryInformation>(),
        )
    };
    information
}

/// Calls `D3D12ConfigureVirtualMemoryX` with `settings`, and gives the `HRESULT`.
fn configure(settings: &[u32; 8]) -> i32 {
    // SAFETY: the call reads the 32 bytes that `settings` holds, and nothing else of the program's.
    unsafe { D3D12ConfigureVirtualMemoryX(settings.as_ptr().cast()) }
}

/// Check 1: a settings structure with a value in its second field is accepted, and the call gives success.
fn configure_ok() -> bool {
    configure(&[0, 0xFFFF_FFFF, 0, 0, 0, 0, 0, 0]) == 0
}

/// Check 2: each listed console flag, 0 included, gives committed and reserved memory that takes writes and is released.
fn console_flags_work() -> bool {
    CONSOLE_FLAGS.into_iter().all(|flags| {
        let block = virtual_alloc(PAGE, MEM_COMMIT | MEM_RESERVE, flags, PAGE_READWRITE);
        used_then_released(block, PAGE)
    })
}

/// Check 3: three large blocks are live at once. Each starts on a 2 MB boundary and takes writes at its first and last
/// bytes. Once they are released, each shows `MEM_FREE`.
fn large_blocks_work() -> bool {
    let blocks = LARGE_SIZES.map(|size| {
        virtual_alloc(
            size,
            MEM_COMMIT | MEM_RESERVE | MEM_LARGE_PAGES,
            0,
            PAGE_READWRITE,
        )
    });
    let usable = LARGE_SIZES
        .into_iter()
        .zip(blocks)
        .all(|(size, block)| block.is_multiple_of(LARGE_BOUNDARY) && takes_writes(block, size));
    let freed = blocks.map(|block| release(block) && query(block).state == MEM_FREE);
    usable && freed.into_iter().all(|ok| ok)
}

/// Check 4: each graphics access bit with `PAGE_READWRITE` gives committed memory that takes writes and is released.
fn graphics_bits_read_write() -> bool {
    GRAPHICS_BITS.into_iter().all(|bit| {
        let block = virtual_alloc(PAGE, MEM_COMMIT, 0, PAGE_READWRITE | bit);
        used_then_released(block, PAGE)
    })
}

/// Check 5: each graphics access bit with `PAGE_READONLY` gives committed memory that `VirtualQuery` shows as read-only,
/// and whose first byte is 0. The memory is then released.
fn graphics_bits_read_only() -> bool {
    GRAPHICS_BITS.into_iter().all(|bit| {
        let block = virtual_alloc(PAGE, MEM_COMMIT, 0, PAGE_READONLY | bit);
        let shown = block != 0 && query(block).protect == PAGE_READONLY && peek(block) == 0;
        let released = release(block);
        shown && released
    })
}

/// Check 6: a mappable reservation with `PAGE_READWRITE` and the graphics access bit `PAGE_GRAPHICS_READWRITE` maps one
/// page, which takes writes. The page is then unmapped and freed, and the reservation is released.
fn mappable_graphics_bit() -> bool {
    let base = reserve_mappable(FOUR_PAGES, PAGE_READWRITE | PAGE_GRAPHICS_READWRITE);
    let Some([number]) = allocate_pages::<1>(MEM_64K_PAGES) else {
        return false;
    };
    if base == 0 || map_row(base, &[number]) != base || !takes_writes(base, PAGE) {
        return false;
    }
    unmap_row(base, 1) == base && free_pages(&[number]) == 1 && release(base)
}

/// Check 7: for each listed physical page flag, two pages are allocated and mapped in a row, and each page takes writes.
/// Then the pages are unmapped and freed, and the reservation is released.
fn physical_page_flags_work() -> bool {
    PAGE_FLAGS.into_iter().all(|flags| {
        let Some(numbers) = allocate_pages::<2>(flags) else {
            return false;
        };
        let base = reserve_mappable(TWO_PAGES, PAGE_READWRITE);
        if base == 0 || map_row(base, &numbers) != base {
            return false;
        }
        let writes = takes_writes(base, PAGE) && takes_writes(base.wrapping_add(PAGE), PAGE);
        writes
            && unmap_row(base, numbers.len()) == base
            && free_pages(&numbers) == 1
            && release(base)
    })
}

/// Calls `D3D12ConfigureVirtualMemoryX` with a null address, which must stop the program.
fn configure_null_case() {
    // SAFETY: the address is null, so the call stops the program before it reads any memory.
    unsafe { D3D12ConfigureVirtualMemoryX(null()) };
}

/// Calls it with a 1 in byte 8, which is outside the second field and must stop the program.
fn configure_byte_case() {
    configure(&[0, 0, 1, 0, 0, 0, 0, 0]);
}

/// Allocates with the console flag 2, which is not listed and must stop the program.
fn unlisted_flags_case() {
    virtual_alloc(PAGE, MEM_COMMIT, 0x2, PAGE_READWRITE);
}

/// Allocates with the large page bit and reserve alone, which must stop the program.
fn large_reserve_case() {
    virtual_alloc(PAGE, MEM_LARGE_PAGES | MEM_RESERVE, 0, PAGE_READWRITE);
}

/// Allocates with the large page bit and commit alone, which must stop the program.
fn large_commit_case() {
    virtual_alloc(PAGE, MEM_LARGE_PAGES | MEM_COMMIT, 0, PAGE_READWRITE);
}

/// Reserves a placeholder, which `XMemVirtualAlloc` does not take, so the program must stop.
fn placeholder_case() {
    virtual_alloc(
        PAGE,
        MEM_RESERVE | MEM_RESERVE_PLACEHOLDER,
        0,
        PAGE_READWRITE,
    );
}

/// Commits with the graphics access bit `PAGE_GRAPHICS_READWRITE` alone, which must stop the program.
fn graphics_only_case() {
    virtual_alloc(PAGE, MEM_COMMIT, 0, PAGE_GRAPHICS_READWRITE);
}

/// Allocates physical pages with the flag 0x480, which is not listed and must stop the program.
fn unlisted_page_flags_case() {
    allocate_pages::<1>(0x480);
}

/// The checks run in order, and a failing check returns its number. A set `RETAX_TEST_XMEM_CASE` asks for a case.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    if case_is_set() {
        for (name, run) in CASES {
            if case_is(name) {
                run();
                return NOT_STOPPED;
            }
        }
        return UNKNOWN_CASE;
    }
    // SAFETY: `CHECKS` is an initialised static that nothing writes.
    let checks = unsafe { read_volatile(&raw const CHECKS) };
    for (number, check) in (1..).zip(checks) {
        if !check() {
            return number;
        }
    }
    PASS
}
