//! The page functions, `XMemVirtualAlloc` and `VirtualFree`, called as a program calls them.
//!
//! The records are one per process, so each test holds `TURN`. A stop ends the process and the functions are installed
//! once in each process, so each stop case runs this binary again as a child process (`--exact child`).

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the tests add page offsets to the addresses that Windows gave"
)]

use std::env;
use std::ffi::c_void;
use std::mem::size_of;
use std::process::{Command, Output};
use std::ptr::{
    null, null_mut, with_exposed_provenance, with_exposed_provenance_mut, without_provenance_mut,
};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::Duration;

use retax_xmem::{
    PAGE, SECTION_PAGES, install, virtual_free, x_mem_alloc_default, x_mem_allocate_physical_pages,
    x_mem_free_default, x_mem_free_physical_pages, x_mem_map_physical_pages,
    x_mem_map_physical_pages_scatter, x_mem_virtual_alloc,
};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_ADDRESS, ERROR_INVALID_PARAMETER, GetLastError, SetLastError,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_DECOMMIT, MEM_FREE, MEM_LARGE_PAGES, MEM_RELEASE, MEM_RESERVE,
    MEM_RESERVE_PLACEHOLDER, MEMORY_BASIC_INFORMATION, MEMORY_MAPPED_VIEW_ADDRESS,
    PAGE_EXECUTE_READ, PAGE_GRAPHICS_COHERENT, PAGE_GRAPHICS_EXECUTE, PAGE_GRAPHICS_EXECUTE_READ,
    PAGE_GRAPHICS_EXECUTE_READWRITE, PAGE_GRAPHICS_NOACCESS, PAGE_GRAPHICS_NOCACHE,
    PAGE_GRAPHICS_READONLY, PAGE_GRAPHICS_READWRITE, PAGE_GUARD, PAGE_NOCACHE, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOMBINE, UnmapViewOfFile, VirtualAlloc, VirtualQuery,
};

/// The console's `MEM_64K_PAGES`.
const MEM_64K_PAGES: u32 = 0x2040_0000;
/// `MEM_TOP_DOWN`. `windows-sys` gives it only under `Win32_System_SystemServices`, which this crate does not enable.
const MEM_TOP_DOWN: u32 = 0x0010_0000;
/// The variable that names the case of the `child` test, and makes it do its work.
const CASE_VAR: &str = "RETAX_XMEM_SHIMS_CASE";
/// The code that the stop handler of the child ends it with.
const STOP_CODE: i32 = 9;
/// The code that the stop handler ends the child with when it cannot use the records, because their lock is held.
const LOCKED_CODE: i32 = 10;
/// An address that nothing in a test process uses, on a 2 MB boundary.
const PLACE: usize = 0x6_0000_0000;
/// The allocation type of a large-page request.
const LARGE: u32 = MEM_COMMIT | MEM_RESERVE | MEM_LARGE_PAGES;
/// The boundary that large-page memory starts on: 2 MB.
const LARGE_BOUNDARY: usize = 0x20_0000;

/// Held by each test, because they share the records, and some look at an address after its memory is gone.
static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What Windows says about the memory at `address`.
fn query(address: usize) -> MEMORY_BASIC_INFORMATION {
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: `info` is the structure that `VirtualQuery` fills, and it lives until the call returns. The query reads
    // none of the bytes at `address`, so the address may be free.
    let written = unsafe {
        VirtualQuery(
            with_exposed_provenance(address),
            &raw mut info,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    assert_ne!(written, 0, "VirtualQuery describes the address");
    info
}

/// Writes `byte` at `address`, which is in memory that the test has for writing.
fn write(address: usize, byte: u8) {
    // SAFETY: each test passes only an address in a page that it has mapped read-write and not unmapped.
    unsafe { with_exposed_provenance_mut::<u8>(address).write_volatile(byte) };
}

/// The byte at `address`, which is in memory that the test has for reading.
fn read(address: usize) -> u8 {
    // SAFETY: each test passes only an address in a page that it has mapped and not unmapped.
    unsafe { with_exposed_provenance::<u8>(address).read_volatile() }
}

/// The pieces of the `len` bytes from `address`, in order, as (address, length) pairs. A piece ends at the next 64 KB
/// page boundary, or at the end of the bytes, so each piece lies in one page. Each page is a view of its own.
fn pieces(address: usize, len: usize) -> Vec<(usize, usize)> {
    let end = address + len;
    let mut start = address;
    let mut found = Vec::new();
    while start < end {
        let next_boundary = (start / PAGE + 1) * PAGE;
        let stop = next_boundary.min(end);
        found.push((start, stop - start));
        start = stop;
    }
    found
}

/// Writes `byte` over the `len` bytes from `address`, one piece at a time. For each piece, `write` makes the write,
/// given the piece's start, its length and `byte`. A piece lies in one page, so no write crosses from one page into
/// the next.
fn fill(address: usize, len: usize, byte: u8, mut write: impl FnMut(usize, usize, u8)) {
    for (start, piece) in pieces(address, len) {
        write(start, piece, byte);
    }
}

/// Writes `byte` over the `len` bytes from `address`, which `fill` gives as one piece of a page.
fn write_piece(address: usize, len: usize, byte: u8) {
    // SAFETY: each test passes only a range that it has mapped read-write, or allocated, and still has. Each piece that
    // `fill` gives lies in that range and in one page.
    unsafe { with_exposed_provenance_mut::<u8>(address).write_bytes(byte, len) };
}

/// Whether all `len` bytes from `address` are `byte`.
fn holds(address: usize, len: usize, byte: u8) -> bool {
    (0..len).all(|offset| read(address + offset) == byte)
}

fn last_error() -> u32 {
    // SAFETY: GetLastError takes no arguments and reads only this thread's last-error value.
    unsafe { GetLastError() }
}

fn clear_last_error() {
    // SAFETY: SetLastError writes only this thread's last-error value.
    unsafe { SetLastError(0) };
}

/// `XMemVirtualAlloc` with console flags of 0. Gives the address, or 0 for null.
fn virtual_alloc(address: usize, size: usize, allocation_type: u32, protect: u32) -> usize {
    // SAFETY: each test passes 0, an address in a range that it has itself, or one that nothing uses.
    unsafe { x_mem_virtual_alloc(address, size, allocation_type, 0, protect) }.expose_provenance()
}

/// A new mappable reservation of `pages` read-write pages.
fn reserve(pages: usize) -> usize {
    let base = virtual_alloc(0, pages * PAGE, MEM_RESERVE | MEM_64K_PAGES, PAGE_READWRITE);
    assert_ne!(base, 0, "a mappable reservation");
    base
}

/// `count` new pages.
fn allocate(count: usize) -> Vec<usize> {
    allocate_with(MEM_64K_PAGES, count)
}

/// `count` new pages, asked for with `flags` as the first argument.
fn allocate_with(flags: u32, count: usize) -> Vec<usize> {
    let mut given = count;
    let mut numbers = vec![0; count];
    // SAFETY: `given` is a count and `numbers` has room for that many.
    let done =
        unsafe { x_mem_allocate_physical_pages(flags, &raw mut given, numbers.as_mut_ptr()) };
    assert_eq!(done, 1, "{count} pages with {flags:#x}");
    assert_eq!(given, count, "the count stays on success");
    assert!(numbers.iter().all(|&number| number != 0));
    numbers
}

fn free(numbers: &[usize]) -> i32 {
    // SAFETY: `numbers` holds as many numbers as it says.
    unsafe { x_mem_free_physical_pages(numbers.len(), numbers.as_ptr()) }
}

/// `XMemMapPhysicalPages` of `count` pages from `address`. Gives the returned address, or 0 for null.
fn map(address: usize, count: usize, numbers: Option<&[usize]>) -> usize {
    assert!(numbers.is_none_or(|list| list.len() >= count));
    let list = numbers.map_or(null(), <[usize]>::as_ptr);
    // SAFETY: `list` is null or holds at least `count` numbers. The address is only a number to the function, which
    // changes memory only in its own reservations.
    unsafe { x_mem_map_physical_pages(with_exposed_provenance_mut(address), count, list) }
        .expose_provenance()
}

fn scatter(addresses: &[usize], numbers: Option<&[usize]>) -> i32 {
    assert!(numbers.is_none_or(|list| list.len() == addresses.len()));
    let places: Vec<*mut c_void> = addresses
        .iter()
        .map(|&address| with_exposed_provenance_mut(address))
        .collect();
    let list = numbers.map_or(null(), <[usize]>::as_ptr);
    // SAFETY: `places` holds as many addresses as it says, and `list` is null or holds as many numbers.
    unsafe { x_mem_map_physical_pages_scatter(places.as_ptr(), places.len(), list) }
}

/// `VirtualFree`, as the stand-in answers it.
fn release(address: usize, size: usize, free_type: u32) -> i32 {
    // SAFETY: each test passes memory that it has itself and no longer uses, or an address that Windows refuses.
    unsafe { virtual_free(with_exposed_provenance_mut(address), size, free_type) }
}

#[test]
fn fill_makes_writes_that_stay_in_one_page() {
    // Ranges that start inside a page, on a page boundary, and across several pages.
    let ranges = [
        (PAGE - 3, 10),
        (PAGE, PAGE),
        (PAGE + 5, 3 * PAGE - 7),
        (2 * PAGE - 1, 2),
    ];
    for (address, len) in ranges {
        // The closure records each write that `fill` makes, and makes none, so these addresses need no memory.
        let mut writes = Vec::new();
        fill(address, len, 0x5A, |start, piece, _| {
            writes.push((start, piece));
        });
        let mut next = address;
        for (start, piece) in writes {
            assert_eq!(start, next, "the writes follow one another");
            assert_eq!(
                start / PAGE,
                (start + piece - 1) / PAGE,
                "a write of {piece} bytes at {start:#x} crosses a page"
            );
            next = start + piece;
        }
        assert_eq!(next, address + len, "the writes cover the bytes");
    }
}

#[test]
fn mapped_pages_hold_what_is_written_to_them() {
    let _turn = turn();
    let base = reserve(4);
    assert_eq!(base % PAGE, 0);
    let pages = allocate(2);
    assert_eq!(map(base + PAGE, 2, Some(&pages)), base + PAGE);
    for address in [base + PAGE, base + 2 * PAGE] {
        assert_eq!(read(address), 0, "a new page is zeroed");
    }
    write(base + PAGE, 0x11);
    write(base + 3 * PAGE - 1, 0x22);
    assert_eq!(read(base + PAGE), 0x11);
    assert_eq!(read(base + 3 * PAGE - 1), 0x22);
    assert_eq!(query(base).State, MEM_RESERVE);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn one_page_at_two_addresses_holds_the_same_bytes_and_keeps_them_across_unmap() {
    let _turn = turn();
    let first = reserve(2);
    let second = reserve(2);
    let pages = allocate(1);
    assert_eq!(map(first, 1, Some(&pages)), first);
    assert_eq!(map(second + PAGE, 1, Some(&pages)), second + PAGE);
    write(first + 0x10, 0x33);
    assert_eq!(read(second + PAGE + 0x10), 0x33);
    // A null list unmaps, and the call still gives the address.
    assert_eq!(map(first, 1, None), first);
    assert_eq!(map(second + PAGE, 1, None), second + PAGE);
    assert_eq!(query(first).State, MEM_RESERVE);
    assert_eq!(map(first + PAGE, 1, Some(&pages)), first + PAGE);
    assert_eq!(read(first + PAGE + 0x10), 0x33);
    assert_eq!(release(first, 0, MEM_RELEASE), 1);
    assert_eq!(release(second, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn mapping_over_a_mapping_replaces_it() {
    let _turn = turn();
    let base = reserve(1);
    let pages = allocate(2);
    let (old, new) = pages.split_at(1);
    assert_eq!(map(base, 1, Some(old)), base);
    write(base, 0x66);
    assert_eq!(map(base, 1, Some(new)), base);
    assert_eq!(read(base), 0, "the new page is seen");
    write(base, 0x77);
    assert_eq!(map(base, 1, Some(old)), base);
    assert_eq!(read(base), 0x66, "the old page kept its bytes");
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn scatter_maps_and_unmaps() {
    let _turn = turn();
    let base = reserve(4);
    let pages = allocate(2);
    let places = [base + 3 * PAGE, base];
    assert_eq!(scatter(&places, Some(&pages)), 1);
    for address in places {
        assert_eq!(query(address).State, MEM_COMMIT);
        write(address, 0x88);
        assert_eq!(read(address), 0x88);
    }
    // A zero entry unmaps its address.
    assert_eq!(scatter(&places, Some(&[0, pages[1]])), 1);
    assert_eq!(query(places[0]).State, MEM_RESERVE);
    assert_eq!(query(places[1]).State, MEM_COMMIT);
    assert_eq!(scatter(&places, None), 1);
    for address in places {
        assert_eq!(query(address).State, MEM_RESERVE);
    }
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn virtual_free_decommits_and_releases_a_mappable_reservation() {
    let _turn = turn();
    let base = reserve(4);
    let pages = allocate(3);
    assert_eq!(map(base, 3, Some(&pages)), base);
    assert_eq!(release(base + PAGE, PAGE, MEM_DECOMMIT), 1);
    assert_eq!(query(base).State, MEM_COMMIT);
    assert_eq!(query(base + PAGE).State, MEM_RESERVE);
    assert_eq!(query(base + 2 * PAGE).State, MEM_COMMIT);

    // What is not a decommit or a release of the whole reservation is refused, with nothing changed.
    let refused = [
        (base, 0, 0),
        (base, 0, MEM_RELEASE | MEM_DECOMMIT),
        // MEM_RELEASE with MEM_PRESERVE_PLACEHOLDER.
        (base, PAGE, MEM_RELEASE | 0x2),
        (base, PAGE, MEM_RELEASE),
        (base + PAGE, 0, MEM_RELEASE),
        (base + PAGE, 0, MEM_DECOMMIT),
        (base + 3 * PAGE, 2 * PAGE, MEM_DECOMMIT),
    ];
    for (address, size, free_type) in refused {
        clear_last_error();
        assert_eq!(
            release(address, size, free_type),
            0,
            "{size} {free_type:#x}"
        );
        assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    }
    assert_eq!(query(base).State, MEM_COMMIT);

    assert_eq!(release(base, 0, MEM_DECOMMIT), 1);
    assert_eq!(query(base).State, MEM_RESERVE);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    for page in 0..4 {
        assert_eq!(query(base + page * PAGE).State, MEM_FREE, "page {page}");
    }
    assert_eq!(free(&pages), 1);
}

#[test]
fn freed_pages_are_allocated_again_with_zeroes() {
    let _turn = turn();
    let base = reserve(1);
    let pages = allocate(1);
    assert_eq!(map(base, 1, Some(&pages)), base);
    write(base, 0x99);
    assert_eq!(map(base, 1, None), base);
    assert_eq!(free(&pages), 1);
    assert_eq!(allocate(1), pages);
    assert_eq!(map(base, 1, Some(&pages)), base);
    assert_eq!(read(base), 0);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn a_page_freed_while_mapped_keeps_its_bytes_until_it_is_unmapped() {
    let _turn = turn();
    let base = reserve(2);
    let first = allocate(1);
    assert_eq!(map(base, 1, Some(&first)), base);
    write(base, 0xAB);
    assert_eq!(free(&first), 1);
    let second = allocate(1);
    assert_ne!(second, first);
    assert_eq!(read(base), 0xAB);
    assert_eq!(map(base, 1, None), base);
    assert_eq!(allocate(1), first);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    assert_eq!(free(&[first[0], second[0]]), 1);
}

#[test]
fn a_page_number_above_32_bits_is_refused_and_not_cut_short() {
    let _turn = turn();
    let base = reserve(2);
    let pages = allocate(1);
    // Cut to 32 bits, this would be the number of the page above.
    let wide = pages[0] + (1 << 32);
    clear_last_error();
    assert_eq!(map(base, 1, Some(&[wide])), 0);
    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    assert_eq!(scatter(&[base], Some(&[wide])), 0);
    // One bad entry after a good one changes nothing.
    assert_eq!(map(base, 2, Some(&[pages[0], wide])), 0);
    assert_eq!(query(base).State, MEM_RESERVE);
    clear_last_error();
    assert_eq!(free(&[wide]), 0);
    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    assert_eq!(free(&[pages[0], wide]), 0);
    assert_eq!(free(&pages), 1, "the page was still allocated");
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
}

#[test]
fn a_count_above_the_section_fails_before_any_array_is_read() {
    let _turn = turn();
    let base = reserve(1);
    let too_many = SECTION_PAGES as usize + 1;
    // Neither null nor memory: a read or a write through it would end the test process.
    let nowhere = without_provenance_mut::<usize>(8);
    let places = without_provenance_mut::<*mut c_void>(8);

    for count in [too_many, usize::MAX] {
        let mut asked = count;
        clear_last_error();
        // SAFETY: `asked` is a count. The array is not memory, and a count above the section means that it is not used.
        let done = unsafe { x_mem_allocate_physical_pages(MEM_64K_PAGES, &raw mut asked, nowhere) };
        assert_eq!(done, 0);
        assert_eq!(asked, 0, "the count is 0 on failure");
        assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
        // SAFETY: as above, for the arrays of these calls.
        assert_eq!(unsafe { x_mem_free_physical_pages(count, nowhere) }, 0);
        // SAFETY: as above.
        let mapped =
            unsafe { x_mem_map_physical_pages(with_exposed_provenance_mut(base), count, nowhere) };
        assert!(mapped.is_null());
        // SAFETY: as above.
        let done = unsafe { x_mem_map_physical_pages_scatter(places, count, nowhere) };
        assert_eq!(done, 0);
    }
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
}

#[test]
fn a_null_pointer_with_something_to_read_or_write_is_refused() {
    let _turn = turn();
    let base = reserve(1);
    let mut asked = 2;
    // SAFETY: `asked` is a count, and the array is null, which the function must not use.
    let done = unsafe { x_mem_allocate_physical_pages(MEM_64K_PAGES, &raw mut asked, null_mut()) };
    assert_eq!((done, asked), (0, 0));
    clear_last_error();
    // SAFETY: both pointers are null, which the function must not use.
    let done = unsafe { x_mem_allocate_physical_pages(MEM_64K_PAGES, null_mut(), null_mut()) };
    assert_eq!(done, 0);
    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    // SAFETY: the array is null, which the function must not use.
    assert_eq!(unsafe { x_mem_free_physical_pages(1, null()) }, 0);
    // SAFETY: the address array is null, which the function must not use.
    let done = unsafe { x_mem_map_physical_pages_scatter(null(), 1, null()) };
    assert_eq!(done, 0);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
}

#[test]
fn a_count_of_zero_succeeds_with_null_arrays() {
    let _turn = turn();
    let base = reserve(1);
    let mut asked = 0;
    // SAFETY: `asked` is a count of 0, so the null array is not used.
    let done = unsafe { x_mem_allocate_physical_pages(MEM_64K_PAGES, &raw mut asked, null_mut()) };
    assert_eq!((done, asked), (1, 0));
    // SAFETY: a count of 0 uses no array.
    assert_eq!(unsafe { x_mem_free_physical_pages(0, null()) }, 1);
    // SAFETY: as above.
    assert_eq!(
        unsafe { x_mem_map_physical_pages_scatter(null(), 0, null()) },
        1
    );
    assert_eq!(map(base, 0, None), base);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
}

#[test]
fn a_plain_request_is_an_ordinary_allocation_with_the_protection_that_was_asked() {
    let _turn = turn();
    for protect in [
        PAGE_READWRITE | PAGE_NOCACHE,
        PAGE_EXECUTE_READ,
        PAGE_READWRITE,
    ] {
        // With the console's 64 KB flag, which Windows must not get.
        let block = virtual_alloc(0, PAGE, MEM_COMMIT | MEM_RESERVE | MEM_64K_PAGES, protect);
        assert_ne!(block, 0, "{protect:#x}");
        let info = query(block);
        assert_eq!((info.State, info.Protect), (MEM_COMMIT, protect));
        assert_eq!(release(block, 0, MEM_RELEASE), 1);
    }
    // Reserve, then commit in two steps, outside every mappable reservation.
    let reserved = virtual_alloc(0, 2 * PAGE, MEM_RESERVE, PAGE_READWRITE);
    assert_ne!(reserved, 0);
    assert_eq!(
        virtual_alloc(reserved, PAGE, MEM_COMMIT, PAGE_READWRITE),
        reserved
    );
    write(reserved, 1);
    assert_eq!(release(reserved, 0, MEM_RELEASE), 1);
}

#[test]
fn a_request_that_cannot_be_met_gives_null_and_the_reason() {
    let _turn = turn();
    let base = reserve(1);
    // A reservation where one already is: refused by the records, and by Windows.
    clear_last_error();
    assert_eq!(
        virtual_alloc(base, PAGE, MEM_RESERVE | MEM_64K_PAGES, PAGE_READWRITE),
        0
    );
    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    clear_last_error();
    assert_eq!(virtual_alloc(base, PAGE, MEM_RESERVE, PAGE_READWRITE), 0);
    assert_eq!(last_error(), ERROR_INVALID_ADDRESS, "Windows' own reason");
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
}

#[test]
fn virtual_free_of_a_plain_block_reaches_windows() {
    let _turn = turn();
    // SAFETY: a null address lets Windows choose memory that nothing uses.
    let block = unsafe { VirtualAlloc(null(), 2 * PAGE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }
        .expose_provenance();
    assert_ne!(block, 0);
    assert_eq!(release(block, PAGE, MEM_DECOMMIT), 1);
    assert_eq!(query(block).State, MEM_RESERVE);
    clear_last_error();
    assert_eq!(release(block, PAGE, MEM_RELEASE), 0);
    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    assert_eq!(release(block, 0, MEM_RELEASE), 1);
    assert_eq!(query(block).State, MEM_FREE);
    clear_last_error();
    assert_eq!(release(block, 0, MEM_RELEASE), 0);
    assert_eq!(last_error(), ERROR_INVALID_ADDRESS);
}

#[test]
fn a_default_block_that_virtual_free_keeps_can_still_be_freed() {
    let _turn = turn();
    let block = x_mem_alloc_default(1, 0);
    assert_eq!(release(block.addr(), PAGE, MEM_RELEASE), 0);
    assert_eq!(release(block.addr(), 1, MEM_DECOMMIT), 1);
    // A block that was not known any more would stop, which aborts this process.
    // SAFETY: `block` is still a block of `x_mem_alloc_default`: the refused release changed nothing, and the decommit
    // left its record in place. Nothing borrows it.
    unsafe { x_mem_free_default(block, 0) };
    assert_eq!(query(block.addr()).State, MEM_FREE);
}

#[test]
fn a_mapped_page_has_the_protection_of_its_reservation_and_no_cache_flag() {
    let _turn = turn();
    let base = virtual_alloc(
        0,
        PAGE,
        MEM_RESERVE | MEM_64K_PAGES,
        PAGE_READONLY | PAGE_NOCACHE,
    );
    assert_ne!(base, 0, "a read-only mappable reservation");
    let pages = allocate(1);
    assert_eq!(map(base, 1, Some(&pages)), base);
    let info = query(base);
    assert_eq!((info.State, info.Protect), (MEM_COMMIT, PAGE_READONLY));
    assert_eq!(map(base, 1, None), base);
    assert_eq!(release(base, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn a_top_down_reservation_is_placed_high_and_above_a_bottom_up_one() {
    let _turn = turn();
    let low = reserve(1);
    let high = virtual_alloc(
        0,
        PAGE,
        MEM_RESERVE | MEM_64K_PAGES | MEM_TOP_DOWN,
        PAGE_READWRITE,
    );
    assert_ne!(high, 0, "a top-down mappable reservation");
    assert!(high > low, "{high:#x} is above {low:#x}");
    // Windows places a top-down reservation near the top of the user address space, as `pages_windows` also checks.
    assert!(high > 0x7000_0000_0000, "{high:#x}");
    let pages = allocate(1);
    assert_eq!(map(high, 1, Some(&pages)), high);
    write(high, 0x42);
    assert_eq!(read(high), 0x42);
    assert_eq!(release(high, 0, MEM_RELEASE), 1);
    assert_eq!(release(low, 0, MEM_RELEASE), 1);
    assert_eq!(free(&pages), 1);
}

#[test]
fn listed_console_options_are_ignored() {
    let _turn = turn();
    for flags in [0x3, 0x21, 0x23, 0x181, 0x183, 0x283] {
        // SAFETY: an address of 0 lets Windows choose the place.
        let block = unsafe {
            x_mem_virtual_alloc(0, PAGE, MEM_COMMIT | MEM_RESERVE, flags, PAGE_READWRITE)
        }
        .expose_provenance();
        assert_ne!(block, 0, "{flags:#x}");
        write(block, 0x5C);
        assert_eq!(read(block), 0x5C);
        assert_eq!(release(block, 0, MEM_RELEASE), 1);
    }
}

#[test]
fn the_large_page_bit_gives_memory_on_a_2_mb_boundary() {
    let _turn = turn();
    let sizes = [0x1000, PAGE, 0x30_0000];
    let blocks = sizes.map(|size| (virtual_alloc(0, size, LARGE, PAGE_READWRITE), size));
    for (block, size) in blocks {
        assert_ne!(block, 0, "{size:#x}");
        assert_eq!(block % LARGE_BOUNDARY, 0, "{block:#x}");
        write(block, 0x12);
        write(block + size - 1, 0x34);
        assert_eq!((read(block), read(block + size - 1)), (0x12, 0x34));
        assert_eq!(query(block).State, MEM_COMMIT);
    }
    // An address inside the largest block starts no allocation, so Windows refuses it.
    let [_, _, (largest, _)] = blocks;
    clear_last_error();
    assert_eq!(release(largest + 0x1000, 0, MEM_RELEASE), 0);
    assert_eq!(last_error(), ERROR_INVALID_ADDRESS);
    for (block, _) in blocks {
        assert_eq!(release(block, 0, MEM_RELEASE), 1);
        assert_eq!(query(block).State, MEM_FREE);
    }
}

#[test]
fn a_large_page_request_at_an_address_takes_only_a_2_mb_boundary() {
    let _turn = turn();
    clear_last_error();
    assert_eq!(virtual_alloc(PLACE + PAGE, PAGE, LARGE, PAGE_READWRITE), 0);
    assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
    assert_eq!(query(PLACE + PAGE).State, MEM_FREE);
    assert_eq!(virtual_alloc(PLACE, PAGE, LARGE, PAGE_READWRITE), PLACE);
    assert_eq!(query(PLACE).State, MEM_COMMIT);
    assert_eq!(release(PLACE, 0, MEM_RELEASE), 1);
}

#[test]
fn graphics_access_bits_are_removed_before_windows_is_asked() {
    let _turn = turn();
    for bit in [
        PAGE_GRAPHICS_NOACCESS,
        PAGE_GRAPHICS_READONLY,
        PAGE_GRAPHICS_READWRITE,
        PAGE_GRAPHICS_EXECUTE,
        PAGE_GRAPHICS_EXECUTE_READ,
        PAGE_GRAPHICS_EXECUTE_READWRITE,
        PAGE_GRAPHICS_COHERENT,
        PAGE_GRAPHICS_NOCACHE,
    ] {
        for allocation_type in [MEM_COMMIT | MEM_RESERVE, LARGE] {
            for protect in [PAGE_READWRITE, PAGE_READONLY] {
                let block = virtual_alloc(0, PAGE, allocation_type, protect | bit);
                assert_ne!(block, 0, "{allocation_type:#x} {protect:#x} {bit:#x}");
                assert_eq!(
                    query(block).Protect,
                    protect,
                    "{allocation_type:#x} {bit:#x}"
                );
                assert_eq!(release(block, 0, MEM_RELEASE), 1);
            }
        }
        // The large-page rows with the guard and cache modifiers, on PAGE_READWRITE.
        for modifier in [PAGE_GUARD, PAGE_NOCACHE, PAGE_WRITECOMBINE] {
            let protect = PAGE_READWRITE | modifier;
            let block = virtual_alloc(0, PAGE, LARGE, protect | bit);
            assert_ne!(block, 0, "{protect:#x} {bit:#x}");
            assert_eq!(query(block).Protect, protect, "{bit:#x}");
            assert_eq!(release(block, 0, MEM_RELEASE), 1);
        }
        let mappable = MEM_RESERVE | MEM_64K_PAGES;
        let base = virtual_alloc(0, PAGE, mappable, PAGE_READWRITE | bit);
        assert_ne!(base, 0, "a mappable reservation with {bit:#x}");
        let pages = allocate(1);
        assert_eq!(map(base, 1, Some(&pages)), base);
        assert_eq!(query(base).Protect, PAGE_READWRITE, "{bit:#x}");
        assert_eq!(release(base, 0, MEM_RELEASE), 1);
        assert_eq!(free(&pages), 1);
    }
}

#[test]
fn listed_physical_page_flags_give_64_kb_pages() {
    let _turn = turn();
    for flags in [0x180, 0x280, 0x380] {
        let base = reserve(2);
        let pages = allocate_with(flags, 2);
        assert_eq!(map(base, 2, Some(&pages)), base);
        // The two ends of each page of 64 KB.
        for (address, byte) in [(base, 1), (base + PAGE - 1, 2), (base + PAGE, 3)] {
            write(address, byte);
            assert_eq!(read(address), byte, "{flags:#x}");
        }
        write(base + 2 * PAGE - 1, 4);
        assert_eq!(read(base + 2 * PAGE - 1), 4);
        assert_eq!(map(base, 2, None), base);
        assert_eq!(free(&pages), 1);
        assert_eq!(release(base, 0, MEM_RELEASE), 1);
    }
}

/// What one thread does: `rounds` times a reservation, four pages and a default block of its own, filled with bytes
/// that no other thread writes. In each round the thread sends on `to_other` once its bytes are written, then waits for
/// the other thread's message on `from_other`, so the bytes of both threads are written before either one is checked.
/// Each channel fails once the other thread has ended, so a thread that ends first stops the other at its next wait.
fn rounds(
    first_byte: u8,
    rounds: u8,
    to_other: &mpsc::Sender<()>,
    from_other: &mpsc::Receiver<()>,
) {
    const PAGES: usize = 4;
    for round in 0..rounds {
        let byte = first_byte + (round % 100);
        let base = reserve(PAGES);
        let pages = allocate(PAGES);
        assert_eq!(map(base, PAGES, Some(&pages)), base);
        assert!(holds(base, PAGES * PAGE, 0), "new pages are zeroed");
        fill(base, PAGES * PAGE, byte, write_piece);
        let block = x_mem_alloc_default(PAGE, 0);
        assert!(!block.is_null());
        fill(block.addr(), PAGE, byte, write_piece);
        // Each thread receives the other's message after it has written its bytes, so both are written before either
        // is checked.
        to_other
            .send(())
            .expect("the other thread ended before this round");
        from_other
            .recv()
            .expect("the other thread ended before this round");
        assert!(holds(base, PAGES * PAGE, byte), "round {round}");
        assert!(holds(block.addr(), PAGE, byte), "round {round}");
        // SAFETY: `block` is the block that this round allocated, and nothing uses it after this call.
        unsafe { x_mem_free_default(block, 0) };
        assert_eq!(free(&pages), 1);
        assert_eq!(release(base, 0, MEM_RELEASE), 1);
    }
}

#[test]
fn two_threads_keep_their_memory_apart() {
    let _turn = turn();
    // Each thread sends on the channel that the other receives on, so the two threads meet in every round.
    let (to_second, from_first) = mpsc::channel();
    let (to_first, from_second) = mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(move || rounds(1, 200, &to_second, &from_second));
        scope.spawn(move || rounds(101, 200, &to_first, &from_first));
    });
}

/// Runs the `child` test with `case`, and checks that it was stopped with `message`.
fn assert_stops(case: &str, message: &str) {
    let output = run_case(case);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(STOP_CODE), "{stdout}{stderr}");
    assert!(
        stdout.contains(&format!("stopped: {message}")),
        "{stdout}{stderr}"
    );
}

fn run_case(case: &str) -> Output {
    Command::new(env::current_exe().expect("the test binary has a path"))
        .args(["--exact", "child", "--nocapture"])
        .env(CASE_VAR, case)
        .output()
        .expect("the child process starts")
}

#[test]
fn a_commit_inside_a_mappable_reservation_stops_the_program() {
    assert_stops(
        "commit-inside",
        "xmem.dll XMemVirtualAlloc: address 0x600010000 is not understood",
    );
    // A range that starts before the reservation and runs into it.
    assert_stops(
        "commit-into",
        "xmem.dll XMemVirtualAlloc: address 0x5ffff0000 is not understood",
    );
    // A large-page request commits too.
    assert_stops(
        "large-inside",
        "xmem.dll XMemVirtualAlloc: address 0x600000000 is not understood",
    );
    // One page into the reservation, a large-page request is stopped rather than refused for its address.
    assert_stops(
        "large-inside-off-boundary",
        "xmem.dll XMemVirtualAlloc: address 0x600010000 is not understood",
    );
}

#[test]
fn a_value_that_is_not_understood_stops_the_program() {
    assert_stops(
        "type",
        "xmem.dll XMemVirtualAlloc: type 0x0 is not understood",
    );
    assert_stops(
        "console-flags",
        "xmem.dll XMemVirtualAlloc: flags 0x1 is not understood",
    );
    assert_stops(
        "protect",
        "xmem.dll XMemVirtualAlloc: protect 0x0 is not understood",
    );
    assert_stops(
        "allocate-flags",
        "xmem.dll XMemAllocatePhysicalPages: flags 0x400000 is not understood",
    );
    assert_stops(
        "large-reserve",
        "xmem.dll XMemVirtualAlloc: type 0x20002000 is not understood",
    );
    assert_stops(
        "large-commit",
        "xmem.dll XMemVirtualAlloc: type 0x20001000 is not understood",
    );
    assert_stops(
        "large-top-down",
        "xmem.dll XMemVirtualAlloc: type 0x20103000 is not understood",
    );
    assert_stops(
        "placeholder",
        "xmem.dll XMemVirtualAlloc: type 0x42000 is not understood",
    );
    assert_stops(
        "graphics-only",
        "xmem.dll XMemVirtualAlloc: protect 0x2000 is not understood",
    );
    assert_stops(
        "unlisted-flags",
        "xmem.dll XMemVirtualAlloc: flags 0x2 is not understood",
    );
    assert_stops(
        "unlisted-page-flags",
        "xmem.dll XMemAllocatePhysicalPages: flags 0x480 is not understood",
    );
}

#[test]
fn a_windows_refusal_half_way_stops_the_program() {
    // 487 is ERROR_INVALID_ADDRESS.
    assert_stops(
        "unmapped-behind",
        "xmem.dll: UnmapViewOfFile2 failed with error 487",
    );
}

#[test]
fn a_default_block_that_virtual_free_released_is_forgotten() {
    // The block is at an address that the child cannot name in advance, so the end of the message is not checked.
    assert_stops("released", "xmem.dll XMemFreeDefault: address 0x");
    // Windows rounds the address down to its 4 KB page, so this releases the block too.
    assert_stops("released-inside", "xmem.dll XMemFreeDefault: address 0x");
}

/// The stop handler of the child. A stop must be made with the lock of the records free, so it uses the records from
/// another thread first.
fn stop(message: &str) -> ! {
    let (done, wait) = mpsc::channel();
    thread::spawn(move || {
        // SAFETY: `x_mem_alloc_default` gives this block, which is freed once, and nothing else refers to it.
        unsafe { x_mem_free_default(x_mem_alloc_default(1, 0), 0) };
        let _ = done.send(());
    });
    if wait.recv_timeout(Duration::from_secs(20)).is_err() {
        std::process::exit(LOCKED_CODE);
    }
    println!("stopped: {message}");
    std::process::exit(STOP_CODE);
}

/// The work of a child process. It is a test only because the parent runs this binary again with `--exact child`.
/// With no `CASE_VAR` in the environment it does nothing, so a normal run of this file passes it at once.
#[test]
#[allow(clippy::panic, reason = "an unknown case is a bug in this file")]
fn child() {
    let Ok(case) = env::var(CASE_VAR) else {
        return;
    };
    // SAFETY: `install` gets no hooks, so it is given no address to call.
    unsafe { install(None, stop) }.expect("nothing is installed yet");
    let mappable = MEM_RESERVE | MEM_64K_PAGES;
    match case.as_str() {
        "commit-inside" => {
            assert_eq!(
                virtual_alloc(PLACE, 4 * PAGE, mappable, PAGE_READWRITE),
                PLACE
            );
            virtual_alloc(PLACE + PAGE, 0x1000, MEM_COMMIT, PAGE_READWRITE);
        }
        "commit-into" => {
            assert_eq!(
                virtual_alloc(PLACE, 4 * PAGE, mappable, PAGE_READWRITE),
                PLACE
            );
            let both = MEM_COMMIT | MEM_RESERVE;
            virtual_alloc(PLACE - PAGE, 2 * PAGE, both, PAGE_READWRITE);
        }
        "type" => {
            virtual_alloc(0, PAGE, 0, PAGE_READWRITE);
        }
        "console-flags" => {
            // SAFETY: an address of 0 lets Windows choose the place.
            let _ = unsafe { x_mem_virtual_alloc(0, PAGE, MEM_COMMIT, 1, PAGE_READWRITE) };
        }
        "protect" => {
            virtual_alloc(0, PAGE, MEM_COMMIT, 0);
        }
        "allocate-flags" => {
            let mut asked = 1;
            let mut number = 0;
            // SAFETY: `asked` is a count and `number` is room for that one page.
            let _ = unsafe {
                x_mem_allocate_physical_pages(0x0040_0000, &raw mut asked, &raw mut number)
            };
        }
        "large-inside" => {
            assert_eq!(
                virtual_alloc(PLACE, 4 * PAGE, mappable, PAGE_READWRITE),
                PLACE
            );
            virtual_alloc(PLACE, PAGE, LARGE, PAGE_READWRITE);
        }
        "large-inside-off-boundary" => {
            assert_eq!(
                virtual_alloc(PLACE, 4 * PAGE, mappable, PAGE_READWRITE),
                PLACE
            );
            // One page into the reservation, so the address is off the 2 MB boundary.
            virtual_alloc(PLACE + PAGE, PAGE, LARGE, PAGE_READWRITE);
        }
        "large-reserve" => {
            virtual_alloc(0, PAGE, MEM_RESERVE | MEM_LARGE_PAGES, PAGE_READWRITE);
        }
        "large-commit" => {
            virtual_alloc(0, PAGE, MEM_COMMIT | MEM_LARGE_PAGES, PAGE_READWRITE);
        }
        "large-top-down" => {
            virtual_alloc(0, PAGE, LARGE | MEM_TOP_DOWN, PAGE_READWRITE);
        }
        "placeholder" => {
            let placeholder = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
            virtual_alloc(0, PAGE, placeholder, PAGE_READWRITE);
        }
        "graphics-only" => {
            virtual_alloc(0, PAGE, MEM_COMMIT, PAGE_GRAPHICS_READWRITE);
        }
        "unlisted-flags" => {
            // SAFETY: an address of 0 lets Windows choose the place.
            let _ = unsafe { x_mem_virtual_alloc(0, PAGE, MEM_COMMIT, 2, PAGE_READWRITE) };
        }
        "unlisted-page-flags" => {
            let mut asked = 1;
            let mut number = 0;
            // SAFETY: `asked` is a count and `number` is room for that one page.
            let _ =
                unsafe { x_mem_allocate_physical_pages(0x480, &raw mut asked, &raw mut number) };
        }
        "unmapped-behind" => {
            let base = reserve(1);
            let pages = allocate(1);
            assert_eq!(map(base, 1, Some(&pages)), base);
            let view = MEMORY_MAPPED_VIEW_ADDRESS {
                Value: with_exposed_provenance_mut(base),
            };
            // SAFETY: the view at `base` is the one mapped above, and nothing uses it. Unmapping it here makes the
            // unmapping by `XMemMapPhysicalPages` one that Windows refuses.
            assert_ne!(unsafe { UnmapViewOfFile(view) }, 0);
            map(base, 1, None);
        }
        "released" | "released-inside" => {
            let block = x_mem_alloc_default(1, 0);
            let inside = usize::from(case == "released-inside");
            assert_eq!(release(block.addr() + inside, 0, MEM_RELEASE), 1);
            // SAFETY: outside the contract on purpose. `block` was released above, so the records no longer hold it,
            // and the call stops the program before it reads or writes `block`.
            unsafe { x_mem_free_default(block, 0) };
        }
        _ => panic!("unknown case {case}"),
    }
}
