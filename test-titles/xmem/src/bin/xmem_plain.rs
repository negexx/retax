//! A program with no hooks table, so `XMemAlloc` and `XMemFree` do what the default functions do. It checks the default
//! blocks, the same blocks through `XMemAlloc` and `XMemFree`, the two functions that need no memory, and the physical
//! pages: their mapping, unmapping and freeing, `VirtualFree`, and two threads that use pages of their own. It returns
//! `PASS`, or the number of its first failed check. The variable `RETAX_TEST_XMEM_CASE` names a case, which runs in
//! place of the checks. Each stopping case calls a function with a value that retax does not understand, which must
//! stop the program: `free-default`, `flags`, `type`, `protect`, `map-protect` and `commit-inside`. Any other name
//! returns `UNKNOWN_CASE`.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::hint::spin_loop;
use core::mem::size_of;
use core::ptr::{
    null, null_mut, read_volatile, with_exposed_provenance_mut, without_provenance_mut,
    write_volatile,
};
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::{
    PASS, XMemAlloc, XMemAllocDefault, XMemFree, XMemFreeDefault, XMemIsToolsMemAvailable,
    XMemTransferMemory,
};

// A Windows function from kernel32.dll. The signature is the one in Microsoft's documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
}

// Windows functions from kernel32.dll: `VirtualFree`, the state of a block, and threads. Each signature is the one in
// Microsoft's documentation of the function. `VirtualFree` is imported from kernel32.dll only: a second declaration of
// it under the API-set name gave no import of its own in the built program. The loader's tests cover the API-set name.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn VirtualFree(address: *mut c_void, size: usize, free_type: u32) -> i32;
    fn VirtualQuery(
        address: *const c_void,
        information: *mut MemoryInformation,
        length: usize,
    ) -> usize;
    fn CreateThread(
        thread_attributes: *const c_void,
        stack_size: usize,
        start_address: ThreadRoutine,
        parameter: *mut c_void,
        creation_flags: u32,
        thread_id: *mut u32,
    ) -> *mut c_void;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn GetExitCodeThread(thread: *mut c_void, exit_code: *mut u32) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

// The console memory functions for physical pages and virtual memory. The signatures of `XMemVirtualAlloc` and
// `XMemAllocatePhysicalPages` are those of Microsoft's public samples, and those of the other three are in the public
// documentation.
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
    fn XMemMapPhysicalPagesScatter(
        addresses: *const *mut c_void,
        count: usize,
        numbers: *const usize,
    ) -> i32;
}

/// The variable that names a case.
const CASE_VARIABLE: &[u8] = b"RETAX_TEST_XMEM_CASE";
/// The code that `start` returns when the variable names a case that this program does not have.
const UNKNOWN_CASE: u32 = 0x0BAD;
/// The case that frees an address that is no block.
const FREE_DEFAULT: &[u8] = b"free-default";
/// The address that the case frees. No block starts there.
const NO_BLOCK: usize = 0x1234;
/// The code that `start` returns when a case that must stop the program did not.
const NOT_STOPPED: u32 = 0x0BAE;
/// Every block starts on a multiple of this.
const BOUNDARY: usize = 0x1_0000;
/// The byte that each block is filled with before it is read back.
const FILL: u8 = 0xA5;
/// The size of a page, which is 64 KB. Physical pages are pages of this size, and so are the mappable reservations.
const PAGE: usize = BOUNDARY;
/// Two pages, and four pages, in bytes.
const TWO_PAGES: usize = 2 * PAGE;
const FOUR_PAGES: usize = 4 * PAGE;
/// The last byte of a page.
const LAST_BYTE: usize = PAGE - 1;
/// The flag of a console allocation of physical pages: 64 KB pages, which is `MEM_LARGE_PAGES` with `MEM_PHYSICAL`.
const MEM_64K_PAGES: u32 = 0x2040_0000;
/// The allocation types of `VirtualAlloc`, and the state of memory that is free, as `VirtualQuery` reports them.
const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const MEM_FREE: u32 = 0x1_0000;
/// `MEM_RESET`, which `XMemVirtualAlloc` does not take as a type.
const MEM_RESET: u32 = 0x8_0000;
/// The protections that the checks and the cases use.
const PAGE_READWRITE: u32 = 0x04;
const PAGE_EXECUTE: u32 = 0x10;
const PAGE_EXECUTE_READ: u32 = 0x20;
/// The time that `WaitForSingleObject` waits for ever.
const INFINITE: u32 = 0xFFFF_FFFF;
/// A page number that no check allocates. The checks allocate fewer pages than this in all.
const UNALLOCATED: usize = 0xFFFF;
/// The number of rounds that each thread of check 13 runs.
const ROUNDS: usize = 8;
/// The names of the cases that stop the program.
const FLAGS: &[u8] = b"flags";
const TYPE: &[u8] = b"type";
const PROTECT: &[u8] = b"protect";
const MAP_PROTECT: &[u8] = b"map-protect";
const COMMIT_INSIDE: &[u8] = b"commit-inside";

/// An allocation function, such as `XMemAllocDefault`, as `check_blocks` calls it.
type Allocate = unsafe extern "system" fn(usize, u64) -> *mut c_void;
/// A free function, such as `XMemFreeDefault`, as `check_blocks` calls it.
type Free = unsafe extern "system" fn(*mut c_void, u64);
/// A routine that a thread runs, as `CreateThread` takes it.
type ThreadRoutine = unsafe extern "system" fn(*mut c_void) -> u32;

/// `MEMORY_BASIC_INFORMATION`, which `VirtualQuery` fills in. The checks read only the state.
#[repr(C)]
#[allow(
    dead_code,
    reason = "VirtualQuery fills every field, and the checks read only the state"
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

/// The name of `RETAX_TEST_XMEM_CASE` as Windows takes it, ending in a zero.
fn case_variable() -> [u16; 32] {
    let mut name = [0u16; 32];
    for (slot, byte) in name.iter_mut().zip(CASE_VARIABLE) {
        *slot = u16::from(*byte);
    }
    name
}

/// The pairs of functions that checks 1 and 2 use. They are in a static, which `start` reads with a volatile load, so
/// that the pointers stay in the image and the linker emits base relocations. The loader refuses an image with none.
static PAIRS: [(Allocate, Free); 2] = [(XMemAllocDefault, XMemFreeDefault), (XMemAlloc, XMemFree)];

/// A case: the name that selects it, and the function that calls the value that must stop the program.
type Case = (&'static [u8], fn());

/// The cases that stop the program, with the names that select them.
static CASES: [Case; 6] = [
    (FREE_DEFAULT, free_default_case),
    (FLAGS, flags_case),
    (TYPE, type_case),
    (PROTECT, protect_case),
    (MAP_PROTECT, map_protect_case),
    (COMMIT_INSIDE, commit_inside_case),
];

/// Whether `RETAX_TEST_XMEM_CASE` is set. A call with a null buffer and size 0 gives back the size that the value
/// needs, which is 0 when the variable is not set, and it writes nothing.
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

/// Whether `block` is non-null, on a multiple of `BOUNDARY`, and holds the bytes written to it. A block of size 0 holds
/// one byte. The bytes are written and read with volatile accesses, so the loops are not turned into a call to
/// `memset`, which this no-CRT link does not provide.
fn block_works(block: *mut c_void, size: usize) -> bool {
    if block.is_null() || !block.addr().is_multiple_of(BOUNDARY) {
        return false;
    }
    let bytes = block.cast::<u8>();
    let len = size.max(1);
    for offset in 0..len {
        // SAFETY: `offset` is below `len`, and the block holds at least `len` bytes.
        unsafe { write_volatile(bytes.wrapping_add(offset), FILL) };
    }
    for offset in 0..len {
        // SAFETY: as for the write above.
        if unsafe { read_volatile(bytes.wrapping_add(offset)) } != FILL {
            return false;
        }
    }
    true
}

/// Checks the blocks that `allocate` gives. A block of 0 bytes and one of 100 bytes must work, and while both are live
/// they must be at different addresses. `free` must ignore null, and must release each block: after it, `VirtualQuery`
/// reports the block's address as free memory.
fn check_blocks(allocate: Allocate, free: Free) -> bool {
    // SAFETY: `allocate` is one of the allocation functions, which take a size and attributes and read no memory.
    let empty = unsafe { allocate(0, 0) };
    // SAFETY: as above.
    let hundred = unsafe { allocate(100, 0) };
    let works = block_works(empty, 0) && block_works(hundred, 100) && empty != hundred;
    // SAFETY: `free` ignores null, and `empty` was given by `allocate` and is freed once here.
    unsafe {
        free(null_mut(), 0);
        free(empty, 0);
    }
    let empty_released = state(empty.addr()) == MEM_FREE;
    // SAFETY: `hundred` was given by `allocate` and is freed once here, and nothing uses it afterwards.
    unsafe { free(hundred, 0) };
    let hundred_released = state(hundred.addr()) == MEM_FREE;
    works && empty_released && hundred_released
}

/// Whether the transfer succeeds and the tools memory is not available.
fn check_transfer_and_tools() -> bool {
    // SAFETY: XMemTransferMemory takes a type and a size and reads no memory. Its arguments do not matter here.
    let transferred = unsafe { XMemTransferMemory(0, BOUNDARY) } != 0;
    // SAFETY: XMemIsToolsMemAvailable takes no arguments.
    let tools = unsafe { XMemIsToolsMemAvailable() };
    transferred && tools == 0
}

/// Writes `value` into the byte at `address`, which the caller gives inside memory that the program has mapped or
/// allocated for writing.
fn poke(address: usize, value: u8) {
    // SAFETY: the caller gives an address inside memory that the program has mapped or allocated for writing.
    unsafe { write_volatile(with_exposed_provenance_mut(address), value) };
}

/// Reads the byte at `address`, which the caller gives inside memory that the program has mapped or allocated.
fn peek(address: usize) -> u8 {
    // SAFETY: as for `poke`.
    unsafe { read_volatile(with_exposed_provenance_mut(address)) }
}

/// Writes `value` into the `len` bytes from `address`, as `poke` does for each byte. The caller gives memory as for
/// `poke`.
fn fill(address: usize, len: usize, value: u8) {
    for offset in 0..len {
        poke(address.wrapping_add(offset), value);
    }
}

/// Whether the `len` bytes from `address` are all 0. The caller gives memory as for `peek`.
fn all_zero(address: usize, len: usize) -> bool {
    (0..len).all(|offset| peek(address.wrapping_add(offset)) == 0)
}

/// Reserves `size` bytes that physical pages can be mapped into, with read-write protection, and gives the base. Gives
/// 0 when the reservation fails.
fn reserve_mappable(size: usize) -> usize {
    // SAFETY: XMemVirtualAlloc with a null address reserves new memory, and writes no memory that the program has.
    let base = unsafe {
        XMemVirtualAlloc(
            null_mut(),
            size,
            MEM_RESERVE | MEM_64K_PAGES,
            0,
            PAGE_READWRITE,
        )
    };
    base.expose_provenance()
}

/// A plain block of `size` bytes, committed and read-write, as `VirtualAlloc` gives it. Gives its address, or 0.
fn plain_block(size: usize) -> usize {
    // SAFETY: as for `reserve_mappable`: a null address makes a new block, and writes no memory that the program has.
    let block = unsafe { XMemVirtualAlloc(null_mut(), size, MEM_COMMIT, 0, PAGE_READWRITE) };
    block.expose_provenance()
}

/// Allocates `N` physical pages, and gives their numbers. Gives `None` when the call fails or a number is 0.
fn allocate_pages<const N: usize>() -> Option<[usize; N]> {
    let mut count = N;
    let mut numbers = [0usize; N];
    // SAFETY: `count` is one `usize`, and `numbers` has room for `N` numbers, which the call may write.
    let done =
        unsafe { XMemAllocatePhysicalPages(MEM_64K_PAGES, &raw mut count, numbers.as_mut_ptr()) };
    (done != 0 && numbers.iter().all(|&number| number != 0)).then_some(numbers)
}

/// Maps the pages `numbers` in a row from `address`, as `XMemMapPhysicalPages` does. Gives `address`, or 0 when the
/// call is refused.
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

/// Unmaps `count` pages in a row from `address`, which a null list does. Gives `address`, or 0 when the call is
/// refused.
fn unmap_row(address: usize, count: usize) -> usize {
    // SAFETY: a null list has no numbers for the call to read.
    let unmapped =
        unsafe { XMemMapPhysicalPages(with_exposed_provenance_mut(address), count, null()) };
    unmapped.expose_provenance()
}

/// Maps page `numbers[i]` at `addresses[i]`, as `XMemMapPhysicalPagesScatter` does. Gives 1 when the call succeeds.
fn scatter<const N: usize>(addresses: [usize; N], numbers: [usize; N]) -> i32 {
    let places = addresses.map(with_exposed_provenance_mut::<c_void>);
    // SAFETY: `places` and `numbers` each hold `N` entries, which the call reads.
    unsafe { XMemMapPhysicalPagesScatter(places.as_ptr(), N, numbers.as_ptr()) }
}

/// Frees the pages `numbers`, as `XMemFreePhysicalPages` does. Gives 1 when the call succeeds.
fn free_pages(numbers: &[usize]) -> i32 {
    // SAFETY: `numbers` holds `numbers.len()` numbers, which the call reads.
    unsafe { XMemFreePhysicalPages(numbers.len(), numbers.as_ptr()) }
}

/// The state of the memory at `address`, as `VirtualQuery` gives it: `MEM_COMMIT`, `MEM_RESERVE` or `MEM_FREE`. Gives 0
/// when the query fails.
fn state(address: usize) -> u32 {
    let mut information = MemoryInformation {
        base: 0,
        allocation_base: 0,
        allocation_protect: 0,
        partition_id: 0,
        region_size: 0,
        state: 0,
        protect: 0,
        kind: 0,
    };
    // SAFETY: `information` is as large as the length that the call is given, and the call writes no more than that.
    let written = unsafe {
        VirtualQuery(
            with_exposed_provenance_mut(address),
            &raw mut information,
            size_of::<MemoryInformation>(),
        )
    };
    if written == 0 { 0 } else { information.state }
}

/// Check 4: four pages are reserved, three are allocated, and two of them are mapped in a row. Each mapped page is
/// written and read, at its first byte and its last. Then the second page is mapped alone at a third address, and a
/// byte written there must be read at the second 64 KB of the row.
fn check_map_row() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([first, second, _]) = allocate_pages::<3>() else {
        return false;
    };
    if base == 0 || map_row(base, &[first, second]) != base {
        return false;
    }
    let next = base.wrapping_add(PAGE);
    poke(base, 0xA1);
    poke(next, 0xB2);
    poke(next.wrapping_add(LAST_BYTE), 0xB3);
    if peek(base) != 0xA1 || peek(next) != 0xB2 || peek(next.wrapping_add(LAST_BYTE)) != 0xB3 {
        return false;
    }
    let third = base.wrapping_add(TWO_PAGES);
    if map_row(third, &[second]) != third {
        return false;
    }
    poke(third, 0xC4);
    peek(next) == 0xC4
}

/// Check 5: one page is mapped at two addresses, and a byte written at one is read at the other, both ways.
fn check_one_page_two_addresses() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([number]) = allocate_pages::<1>() else {
        return false;
    };
    let third = base.wrapping_add(TWO_PAGES);
    if base == 0 || map_row(base, &[number]) != base || map_row(third, &[number]) != third {
        return false;
    }
    poke(base, 0x3C);
    let seen_at_third = peek(third) == 0x3C;
    poke(third, 0xC3);
    seen_at_third && peek(base) == 0xC3
}

/// Check 6: the bytes of a page are kept when it is unmapped, and they are there again when it is mapped.
fn check_bytes_kept_across_unmap() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([number]) = allocate_pages::<1>() else {
        return false;
    };
    if base == 0 || map_row(base, &[number]) != base {
        return false;
    }
    poke(base, 0x77);
    if unmap_row(base, 1) != base || state(base) != MEM_RESERVE {
        return false;
    }
    map_row(base, &[number]) == base && peek(base) == 0x77
}

/// Check 7: a page mapped over another mapping replaces it, so the bytes read are those of the new page.
fn check_map_over_map() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([old, new]) = allocate_pages::<2>() else {
        return false;
    };
    let next = base.wrapping_add(PAGE);
    if base == 0 || map_row(base, &[old]) != base || map_row(next, &[new]) != next {
        return false;
    }
    poke(base, 0x10);
    poke(next, 0x20);
    map_row(base, &[new]) == base && peek(base) == 0x20
}

/// Check 8: a scatter map maps its page at the first address, and unmaps the second address, whose entry is 0.
fn check_scatter() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([number]) = allocate_pages::<1>() else {
        return false;
    };
    let next = base.wrapping_add(PAGE);
    if base == 0 || map_row(next, &[number]) != next {
        return false;
    }
    poke(next, 0x6B);
    if scatter([base, next], [number, 0]) != 1 {
        return false;
    }
    peek(base) == 0x6B && state(next) == MEM_RESERVE
}

/// Check 9: a call that is refused changes nothing. The refusals are a map of an unallocated number, a scatter with an
/// unallocated number, a map into a plain block, and a free of an allocated page together with an unallocated one.
fn check_refusals_change_nothing() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([kept]) = allocate_pages::<1>() else {
        return false;
    };
    let next = base.wrapping_add(PAGE);
    if base == 0 || map_row(base, &[kept]) != base {
        return false;
    }
    poke(base, 0x9A);
    if map_row(next, &[UNALLOCATED]) != 0 || state(next) != MEM_RESERVE {
        return false;
    }
    // A scatter of the held page to `next` and of an unallocated number to `third` is refused, so `next` stays
    // reserved.
    let third = base.wrapping_add(TWO_PAGES);
    if scatter([next, third], [kept, UNALLOCATED]) != 0 || state(next) != MEM_RESERVE {
        return false;
    }
    let plain = plain_block(PAGE);
    if plain == 0 {
        return false;
    }
    poke(plain, 0x3E);
    if map_row(plain, &[kept]) != 0 || peek(plain) != 0x3E {
        return false;
    }
    if free_pages(&[kept, UNALLOCATED]) != 0 {
        return false;
    }
    peek(base) == 0x9A && free_pages(&[kept]) == 1
}

/// Check 10: a page freed while it is mapped keeps its bytes, and its number is not given out again until it is
/// unmapped.
fn check_freed_while_mapped() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some([freed]) = allocate_pages::<1>() else {
        return false;
    };
    if base == 0 || map_row(base, &[freed]) != base {
        return false;
    }
    poke(base, 0x4D);
    if free_pages(&[freed]) != 1 || peek(base) != 0x4D {
        return false;
    }
    let Some(others) = allocate_pages::<4>() else {
        return false;
    };
    !others.contains(&freed) && unmap_row(base, 1) == base && state(base) == MEM_RESERVE
}

/// Check 11: `VirtualFree` decommits the first page of a reservation, which unmaps it and leaves the second page
/// mapped, and then releases the reservation.
fn check_virtual_free() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let next = base.wrapping_add(PAGE);
    let Some(numbers) = allocate_pages::<2>() else {
        return false;
    };
    if base == 0 || map_row(base, &numbers) != base {
        return false;
    }
    poke(next, 0x21);
    // SAFETY: `base` is the base of a mappable reservation, and the call decommits its first page, which nothing uses.
    let decommitted = unsafe { VirtualFree(with_exposed_provenance_mut(base), PAGE, MEM_DECOMMIT) };
    if decommitted == 0 || state(base) != MEM_RESERVE || state(next) != MEM_COMMIT {
        return false;
    }
    if peek(next) != 0x21 {
        return false;
    }
    // SAFETY: `base` is the base of the reservation, and the call releases all of it, so nothing uses it afterwards.
    let released = unsafe { VirtualFree(with_exposed_provenance_mut(base), 0, MEM_RELEASE) };
    released != 0 && state(base) == MEM_FREE
}

/// Check 12: three pages are written, unmapped and freed. The next three allocated are the same numbers, in any order,
/// and they read as zero when they are mapped.
fn check_free_and_allocate_again() -> bool {
    let base = reserve_mappable(FOUR_PAGES);
    let Some(numbers) = allocate_pages::<3>() else {
        return false;
    };
    if base == 0 || map_row(base, &numbers) != base {
        return false;
    }
    for offset in [0, PAGE, TWO_PAGES] {
        fill(base.wrapping_add(offset), PAGE, 0xEE);
    }
    if unmap_row(base, numbers.len()) != base || free_pages(&numbers) != 1 {
        return false;
    }
    let Some(again) = allocate_pages::<3>() else {
        return false;
    };
    let (mut sorted_numbers, mut sorted_again) = (numbers, again);
    sorted_numbers.sort_unstable();
    sorted_again.sort_unstable();
    if sorted_numbers != sorted_again || map_row(base, &again) != base {
        return false;
    }
    [0, PAGE, TWO_PAGES]
        .into_iter()
        .all(|offset| all_zero(base.wrapping_add(offset), PAGE))
}

/// Starts a thread that runs `routine`. Gives its handle, or null when Windows refuses.
fn spawn(routine: ThreadRoutine) -> *mut c_void {
    // SAFETY: `routine` is a routine of this program, which does not read its parameter. The call takes no attributes,
    // a stack size of 0, no thread id and no creation flags.
    unsafe { CreateThread(null(), 0, routine, null_mut(), 0, null_mut()) }
}

/// Waits for the thread `handle` to end, closes it, and gives the code that it returned. A code that cannot be read is
/// `u32::MAX`, which is not 0.
fn join(handle: *mut c_void) -> u32 {
    // SAFETY: `handle` is a thread that `spawn` made, and it is waited for here, once.
    unsafe { WaitForSingleObject(handle, INFINITE) };
    let mut code = u32::MAX;
    // SAFETY: `handle` is still open, and `code` is the one `u32` that the call writes.
    unsafe { GetExitCodeThread(handle, &raw mut code) };
    // SAFETY: `handle` is closed once, here.
    unsafe { CloseHandle(handle) };
    code
}

/// The number of arrivals at the meeting point of check 13. Each thread arrives once in each round, after it has
/// written its pattern. Both threads have arrived in round `r` once the count reaches `2 * r`.
static ARRIVALS: AtomicUsize = AtomicUsize::new(0);
/// Set when a thread of check 13 has ended, so that a thread that waits at the meeting point stops waiting.
static ENDED: AtomicBool = AtomicBool::new(false);

/// Arrives at the meeting point of round `round`, counted from 1, and waits until the other thread has arrived too.
/// Gives false when the other thread has ended without arriving, so that this thread does not wait for ever.
fn meet(round: usize) -> bool {
    ARRIVALS.fetch_add(1, Ordering::SeqCst);
    let both = round.wrapping_mul(2);
    loop {
        if ARRIVALS.load(Ordering::SeqCst) >= both {
            return true;
        }
        if ENDED.load(Ordering::SeqCst) {
            // The other thread may have arrived and then ended since the load of the count above, so it is read again.
            return ARRIVALS.load(Ordering::SeqCst) >= both;
        }
        spin_loop();
    }
}

/// The routine of the first thread: `work` with one pattern. When `work` returns, the thread has ended, so a thread
/// that waits at the meeting point stops waiting.
unsafe extern "system" fn work_with_one_pattern(_parameter: *mut c_void) -> u32 {
    let code = work(0xA5);
    ENDED.store(true, Ordering::SeqCst);
    code
}

/// The routine of the second thread: `work` with another pattern, and then the same end as the first thread's.
unsafe extern "system" fn work_with_another_pattern(_parameter: *mut c_void) -> u32 {
    let code = work(0x5A);
    ENDED.store(true, Ordering::SeqCst);
    code
}

/// The work of a thread: `ROUNDS` rounds, each on a reservation and pages of its own. A round reserves two pages of
/// address space, allocates two pages and maps them, and writes `pattern` into each page. Then it meets the other
/// thread, so that both patterns are written when either one is read back, and reads its pattern back. Last, it
/// releases the reservation and frees the pages. Gives 0, or the number of the step that failed. Step 6 is a meeting
/// that the other thread ended before.
fn work(pattern: u8) -> u32 {
    for round in 1..=ROUNDS {
        let base = reserve_mappable(TWO_PAGES);
        let Some(numbers) = allocate_pages::<2>() else {
            return 1;
        };
        let next = base.wrapping_add(PAGE);
        if base == 0 || map_row(base, &numbers) != base {
            return 2;
        }
        poke(base, pattern);
        poke(next, pattern);
        if !meet(round) {
            return 6;
        }
        if peek(base) != pattern || peek(next) != pattern {
            return 3;
        }
        // SAFETY: `base` is the base of the reservation, and the call releases all of it, so nothing uses it
        // afterwards.
        if unsafe { VirtualFree(with_exposed_provenance_mut(base), 0, MEM_RELEASE) } == 0 {
            return 4;
        }
        if free_pages(&numbers) != 1 {
            return 5;
        }
    }
    0
}

/// Check 13: two threads run at once, each with reservations and pages of its own. They meet in every round, after
/// each has written its pattern, so both patterns are written before either thread checks. Each returns 0 when all its
/// rounds pass.
fn check_threads() -> bool {
    let first = spawn(work_with_one_pattern);
    if first.is_null() {
        return false;
    }
    let second = spawn(work_with_another_pattern);
    if second.is_null() {
        // The second thread will never meet the first, so the first is told that it has ended, and it is waited
        // for, so that it does not run on after the check has failed.
        ENDED.store(true, Ordering::SeqCst);
        join(first);
        return false;
    }
    let first_code = join(first);
    let second_code = join(second);
    first_code == 0 && second_code == 0
}

/// Frees an address that is no block, which must stop the program.
fn free_default_case() {
    // SAFETY: XMemFreeDefault takes an address and attributes. The address is no block, so the call must stop the
    // program, and nothing reads memory through it.
    unsafe { XMemFreeDefault(without_provenance_mut(NO_BLOCK), 0) };
}

/// A console flag of 1 in `XMemVirtualAlloc`, which must stop the program.
fn flags_case() {
    // SAFETY: the console flag is not understood, so the call stops the program before it reads or writes memory.
    unsafe { XMemVirtualAlloc(null_mut(), PAGE, MEM_COMMIT, 1, PAGE_READWRITE) };
}

/// A type with `MEM_RESET`, which `XMemVirtualAlloc` does not take, so the program must stop.
fn type_case() {
    // SAFETY: as for `flags_case`: the type is not understood, so the call stops the program.
    unsafe { XMemVirtualAlloc(null_mut(), PAGE, MEM_RESERVE | MEM_RESET, 0, PAGE_READWRITE) };
}

/// A protection of two base values, which must stop the program.
fn protect_case() {
    // SAFETY: as for `flags_case`: the protection is not understood, so the call stops the program.
    unsafe {
        XMemVirtualAlloc(
            null_mut(),
            PAGE,
            MEM_COMMIT,
            0,
            PAGE_READWRITE | PAGE_EXECUTE,
        )
    };
}

/// Execute-read for a mappable reservation, whose pages cannot have it, so the program must stop.
fn map_protect_case() {
    // SAFETY: as for `flags_case`: the protection is refused for a mappable reservation, so the call stops the program.
    unsafe {
        XMemVirtualAlloc(
            null_mut(),
            FOUR_PAGES,
            MEM_RESERVE | MEM_64K_PAGES,
            0,
            PAGE_EXECUTE_READ,
        )
    };
}

/// A commit inside a mappable reservation, which must stop the program.
fn commit_inside_case() {
    let base = reserve_mappable(FOUR_PAGES);
    // SAFETY: `base` is a mappable reservation of this program, so the commit inside it stops the program. If the
    // reservation failed, `base` is 0 and the call makes an ordinary block, which this program does not write.
    unsafe {
        XMemVirtualAlloc(
            with_exposed_provenance_mut(base),
            PAGE,
            MEM_COMMIT,
            0,
            PAGE_READWRITE,
        )
    };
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
    // SAFETY: `PAIRS` is an initialised static that nothing writes.
    let [(alloc_default, free_default), (alloc, free)] = unsafe { read_volatile(&raw const PAIRS) };
    // Check 1: the default functions.
    if !check_blocks(alloc_default, free_default) {
        return 1;
    }
    // Check 2: the same through XMemAlloc and XMemFree.
    if !check_blocks(alloc, free) {
        return 2;
    }
    // Check 3: the transfer and the tools.
    if !check_transfer_and_tools() {
        return 3;
    }
    // Checks 4 to 13: the physical pages, `VirtualFree`, and two threads.
    if !check_map_row() {
        return 4;
    }
    if !check_one_page_two_addresses() {
        return 5;
    }
    if !check_bytes_kept_across_unmap() {
        return 6;
    }
    if !check_map_over_map() {
        return 7;
    }
    if !check_scatter() {
        return 8;
    }
    if !check_refusals_change_nothing() {
        return 9;
    }
    if !check_freed_while_mapped() {
        return 10;
    }
    if !check_virtual_free() {
        return 11;
    }
    if !check_free_and_allocate_again() {
        return 12;
    }
    if !check_threads() {
        return 13;
    }
    PASS
}
