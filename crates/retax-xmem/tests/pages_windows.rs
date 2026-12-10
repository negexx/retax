//! The page records over the real Windows calls: what is seen in memory after each page operation.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]
#![allow(
    clippy::arithmetic_side_effects,
    reason = "the tests add page offsets to the addresses that Windows gave"
)]

use std::mem::size_of;
use std::ptr::{null, with_exposed_provenance, with_exposed_provenance_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};

use retax_xmem::{Failed, PAGE, PageTester};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS,
    PAGE_READONLY, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualQuery,
};

/// Held by each test. A test that unmaps or releases memory and then looks at its address holds it, so that no other
/// test takes the address in between.
static ADDRESSES: Mutex<()> = Mutex::new(());

fn addresses() -> MutexGuard<'static, ()> {
    ADDRESSES.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Writes `byte` at `address`.
///
/// # Safety
///
/// `address` is in a page that the test has mapped read-write and not unmapped.
unsafe fn write(address: usize, byte: u8) {
    // SAFETY: the caller says that the page at `address` is mapped read-write, so the write stays in that memory.
    unsafe { with_exposed_provenance_mut::<u8>(address).write_volatile(byte) };
}

/// The byte at `address`.
///
/// # Safety
///
/// `address` is in a page that the test has mapped and not unmapped.
unsafe fn read(address: usize) -> u8 {
    // SAFETY: the caller says that the page at `address` is mapped, so the read stays in that memory.
    unsafe { with_exposed_provenance::<u8>(address).read_volatile() }
}

/// An address that nothing in this process uses: the address that Windows gives a reservation, which is released again.
fn free_address() -> usize {
    // SAFETY: a null address lets Windows choose a place that nothing uses, and the reservation takes no memory in use.
    let probe = unsafe { VirtualAlloc(null(), PAGE, MEM_RESERVE, PAGE_NOACCESS) };
    assert!(!probe.is_null(), "Windows reserves a page");
    // SAFETY: `probe` is the reservation that was just made, which nothing else uses, and a size of 0 releases all of it.
    let released = unsafe { VirtualFree(probe, 0, MEM_RELEASE) };
    assert_ne!(released, 0, "Windows releases the reservation");
    probe.addr()
}

/// A new reservation of `pages` read-write pages, which Windows places.
fn reservation(tester: &mut PageTester, pages: usize) -> usize {
    tester
        .reserve(0, pages * PAGE, false, PAGE_READWRITE)
        .expect("Windows reserves the placeholders")
}

#[test]
fn mapped_pages_hold_what_is_written_to_them() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 4);
    assert_eq!(base % PAGE, 0);
    let pages = tester.allocate(2).expect("two pages");
    // In the middle of the reservation, so that its placeholder is split on both sides.
    assert_eq!(tester.map_row(base + PAGE, 2, Some(&pages)), Ok(()));
    for address in [base + PAGE, base + 2 * PAGE] {
        // SAFETY: the two pages are mapped by the call above, and nothing has unmapped them.
        assert_eq!(unsafe { read(address) }, 0, "a new page is zeroed");
    }
    // SAFETY: the pages at these addresses are mapped read-write by the call above, and nothing has unmapped them.
    unsafe { write(base + PAGE, 0x11) };
    // SAFETY: as above.
    unsafe { write(base + 2 * PAGE - 1, 0x12) };
    // SAFETY: as above.
    unsafe { write(base + 2 * PAGE, 0x21) };
    // SAFETY: as above.
    unsafe { write(base + 3 * PAGE - 1, 0x22) };
    // SAFETY: as above.
    assert_eq!(unsafe { read(base + PAGE) }, 0x11);
    // SAFETY: as above.
    assert_eq!(unsafe { read(base + 2 * PAGE - 1) }, 0x12);
    // SAFETY: as above.
    assert_eq!(unsafe { read(base + 2 * PAGE) }, 0x21);
    // SAFETY: as above.
    assert_eq!(unsafe { read(base + 3 * PAGE - 1) }, 0x22);
    assert_eq!(query(base).State, MEM_RESERVE);
    assert_eq!(query(base + 3 * PAGE).State, MEM_RESERVE);
}

#[test]
fn pages_of_a_later_allocation_are_committed_too() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 1);
    tester.allocate(2).expect("the first two pages");
    let later = tester.allocate(1).expect("a third page");
    assert_eq!(tester.map_row(base, 1, Some(&later)), Ok(()));
    // A page that was not committed shows as reserved, and a write to it would end the test process.
    assert_eq!(query(base).State, MEM_COMMIT);
    // SAFETY: the page at `base` is mapped read-write by the call above, and the commit gave it memory.
    unsafe { write(base, 0x23) };
    // SAFETY: as above.
    assert_eq!(unsafe { read(base) }, 0x23);
}

#[test]
fn one_page_at_two_addresses_holds_the_same_bytes() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let first = reservation(&mut tester, 2);
    let second = reservation(&mut tester, 2);
    let pages = tester.allocate(1).expect("one page");
    assert_eq!(tester.map_row(first, 1, Some(&pages)), Ok(()));
    assert_eq!(tester.map_row(second + PAGE, 1, Some(&pages)), Ok(()));
    // SAFETY: the page at `first` is mapped read-write above, and the same page is mapped at `second + PAGE`.
    unsafe { write(first + 0x10, 0x33) };
    // SAFETY: the page at `second + PAGE` is mapped above, and nothing has unmapped it.
    assert_eq!(unsafe { read(second + PAGE + 0x10) }, 0x33);
    // SAFETY: the page at `second + PAGE` is mapped read-write above.
    unsafe { write(second + PAGE + 0x20, 0x44) };
    // SAFETY: the page at `first` is mapped above, and it is the same page.
    assert_eq!(unsafe { read(first + 0x20) }, 0x44);
}

#[test]
fn bytes_stay_across_unmap_and_map() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 2);
    let pages = tester.allocate(1).expect("one page");
    assert_eq!(tester.map_row(base, 1, Some(&pages)), Ok(()));
    // SAFETY: the page at `base` is mapped read-write above.
    unsafe { write(base, 0x55) };
    assert_eq!(tester.map_row(base, 1, None), Ok(()));
    assert_eq!(query(base).State, MEM_RESERVE);
    assert_eq!(tester.map_row(base + PAGE, 1, Some(&pages)), Ok(()));
    // SAFETY: the page at `base + PAGE` is mapped above, with the bytes that were written at `base`.
    assert_eq!(unsafe { read(base + PAGE) }, 0x55);
}

#[test]
fn mapping_over_a_mapping_replaces_it() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 1);
    let pages = tester.allocate(2).expect("two pages");
    let (old, new) = pages.split_at(1);
    assert_eq!(tester.map_row(base, 1, Some(old)), Ok(()));
    // SAFETY: the page at `base` is mapped read-write above.
    unsafe { write(base, 0x66) };
    assert_eq!(tester.map_row(base, 1, Some(new)), Ok(()));
    // SAFETY: the page at `base` is mapped above.
    assert_eq!(unsafe { read(base) }, 0, "the new page is seen");
    // SAFETY: the page at `base` is mapped read-write above.
    unsafe { write(base, 0x77) };
    assert_eq!(tester.map_row(base, 1, Some(old)), Ok(()));
    // SAFETY: the page at `base` is mapped above.
    assert_eq!(unsafe { read(base) }, 0x66, "the old page kept its bytes");
}

#[test]
fn scatter_maps_and_unmaps() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 4);
    let pages = tester.allocate(2).expect("two pages");
    let places = [base + 3 * PAGE, base];
    assert_eq!(tester.map_scatter(&places, Some(&pages)), Ok(()));
    for address in places {
        assert_eq!(query(address).State, MEM_COMMIT);
        // SAFETY: the page at `address` is mapped read-write by the scatter above.
        unsafe { write(address, 0x88) };
        // SAFETY: as above.
        assert_eq!(unsafe { read(address) }, 0x88);
    }
    assert_eq!(tester.map_scatter(&places, None), Ok(()));
    for address in places {
        assert_eq!(query(address).State, MEM_RESERVE);
    }
}

#[test]
fn decommit_unmaps_and_release_frees_the_range() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 4);
    let pages = tester.allocate(3).expect("three pages");
    assert_eq!(tester.map_row(base, 3, Some(&pages)), Ok(()));
    assert_eq!(tester.decommit(base + PAGE, PAGE), Ok(()));
    assert_eq!(query(base).State, MEM_COMMIT);
    assert_eq!(query(base + PAGE).State, MEM_RESERVE);
    assert_eq!(query(base + 2 * PAGE).State, MEM_COMMIT);
    assert_eq!(tester.release(base, 0), Ok(()));
    for page in 0..4 {
        assert_eq!(query(base + page * PAGE).State, MEM_FREE, "page {page}");
    }
}

#[test]
fn a_reservation_that_was_never_split_is_released() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 4);
    assert_eq!(tester.release(base, 0), Ok(()));
    assert_eq!(query(base).State, MEM_FREE);
}

#[test]
fn freed_pages_are_allocated_again_with_zeroes() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 1);
    let pages = tester.allocate(1).expect("one page");
    assert_eq!(tester.map_row(base, 1, Some(&pages)), Ok(()));
    // SAFETY: the page at `base` is mapped read-write above.
    unsafe { write(base, 0x99) };
    // SAFETY: the page at `base + PAGE - 1` is in the same page, which is mapped read-write above.
    unsafe { write(base + PAGE - 1, 0x9A) };
    assert_eq!(tester.map_row(base, 1, None), Ok(()));
    assert_eq!(tester.free(&pages), Ok(()));
    assert_eq!(tester.allocate(1), Ok(pages.clone()));
    assert_eq!(tester.map_row(base, 1, Some(&pages)), Ok(()));
    // SAFETY: the page at `base` is mapped above.
    assert_eq!(unsafe { read(base) }, 0);
    // SAFETY: the page at `base + PAGE - 1` is the same page, which is mapped above.
    assert_eq!(unsafe { read(base + PAGE - 1) }, 0);
}

#[test]
fn a_page_freed_while_mapped_keeps_its_bytes_until_it_is_unmapped() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let base = reservation(&mut tester, 2);
    let first = tester.allocate(1).expect("one page");
    assert_eq!(tester.map_row(base, 1, Some(&first)), Ok(()));
    // SAFETY: the page at `base` is mapped read-write above.
    unsafe { write(base, 0xAB) };
    assert_eq!(tester.free(&first), Ok(()));
    // The freed page is not handed out, so nothing zeroes it.
    let second = tester.allocate(1).expect("another page");
    assert_ne!(second, first);
    // SAFETY: the page at `base` is still mapped, since a freed page keeps its bytes until it is unmapped.
    assert_eq!(unsafe { read(base) }, 0xAB);
    assert_eq!(tester.map_row(base, 1, None), Ok(()));
    assert_eq!(tester.allocate(1), Ok(first));
}

#[test]
fn mapped_pages_get_the_protection_of_their_reservation() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let pages = tester.allocate(1).expect("one page");
    for protect in [PAGE_NOACCESS, PAGE_READONLY, PAGE_READWRITE] {
        let base = tester
            .reserve(0, PAGE, false, protect)
            .expect("a reservation");
        assert_eq!(
            tester.map_row(base, 1, Some(&pages)),
            Ok(()),
            "{protect:#x}"
        );
        let info = query(base);
        assert_eq!(info.State, MEM_COMMIT, "{protect:#x}");
        assert_eq!(info.Protect, protect);
    }
}

#[test]
fn a_top_down_reservation_is_placed_high_and_one_with_an_address_is_placed_there() {
    let _addresses = addresses();
    let mut tester = PageTester::default();
    let high = tester
        .reserve(0, PAGE, true, PAGE_READWRITE)
        .expect("a top-down reservation");
    // Windows places other allocations far below this, and top-down ones near the top of the user address space.
    assert!(high > 0x7000_0000_0000, "{high:#x}");
    // An address that Windows gave a reservation, and which is free again, so nothing in the process uses it.
    let place = free_address();
    assert_eq!(tester.reserve(place, PAGE, true, PAGE_READWRITE), Ok(place));
}

#[test]
fn a_reservation_over_memory_that_is_in_use_is_refused() {
    let _addresses = addresses();
    let mut first = PageTester::default();
    let mut second = PageTester::default();
    let base = reservation(&mut first, 1);
    // The second records do not know of the first reservation, so only Windows refuses.
    assert_eq!(
        second.reserve(base, PAGE, false, PAGE_READWRITE),
        Err(Failed::Refused)
    );
}
