//! The console memory library `xmem.dll`, for Windows x64. This crate root holds the constants and the stop handler
//! type that its modules share, `PageTester`, the test seam of the page records, and the functions that a program calls
//! for virtual memory and physical pages, with its `VirtualFree`.
//!
//! The program's code calls these functions, so none of them panics. They read and write the program's arrays while the
//! lock of the records is free, and make a stop only then.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod alloc;
mod checks;
mod os;
mod pages;

use std::ffi::c_void;
use std::ptr::{null_mut, with_exposed_provenance_mut};

use windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_DECOMMIT, MEM_RELEASE, MEM_RESERVE};

pub use alloc::{
    install, x_mem_alloc, x_mem_alloc_default, x_mem_free, x_mem_free_default,
    x_mem_is_tools_mem_available, x_mem_transfer_memory,
};
pub use checks::{AllocationHooks, Stop};
pub use pages::Failed;

use alloc::{stop, with_memory};
use checks::{LARGE_BOUNDARY, Request, physical_pages_flags, virtual_alloc_request};
use os::WindowsOs;
use pages::Pages;

/// The size of a page: 64 KB. Default blocks and mappable reservations start on this boundary.
pub const PAGE: usize = 0x1_0000;
/// The number of pages in the one physical section: 16 GiB.
pub const SECTION_PAGES: u32 = 1 << 18;
/// The name of the export in which a program installs its allocation hooks.
pub const HOOKS_EXPORT: &str = "__XMemAllocationHooks__";
/// The size of the hooks export: the allocate address, then the free address, each a little-endian `u64`.
pub const HOOKS_LEN: usize = 16;

/// Where a stop goes. It prints the message and ends the program, so it does not return.
pub type StopHandler = fn(&str) -> !;

/// The page records over the real Windows calls, for the tests of this crate. Its methods are those of the records
/// that the page functions use. What they reserve and allocate stays until the process ends.
pub struct PageTester(Pages<WindowsOs>);

impl Default for PageTester {
    /// Records with no page yet. The section is made at the first page allocation.
    fn default() -> Self {
        Self(Pages::new(WindowsOs::default()))
    }
}

impl PageTester {
    /// Allocates `count` pages and gives their numbers, as `XMemAllocatePhysicalPages` does.
    ///
    /// # Errors
    ///
    /// [`Failed::Refused`] when the section has not that many pages, or Windows cannot give their memory.
    pub fn allocate(&mut self, count: usize) -> Result<Vec<u32>, Failed> {
        self.0.allocate(count)
    }

    /// Frees the pages with `numbers`. A mapped page keeps its bytes until it is unmapped.
    ///
    /// # Errors
    ///
    /// [`Failed::Refused`] when a number is not that of an allocated page, with nothing changed.
    pub fn free(&mut self, numbers: &[u32]) -> Result<(), Failed> {
        self.0.free(numbers)
    }

    /// Reserves `size` bytes that pages can be mapped into, with the protection `protect`, and gives the base.
    ///
    /// # Errors
    ///
    /// [`Failed::Refused`] when the request is refused or Windows cannot reserve the range.
    pub fn reserve(
        &mut self,
        address: usize,
        size: usize,
        top_down: bool,
        protect: u32,
    ) -> Result<usize, Failed> {
        self.0.reserve(address, size, top_down, protect)
    }

    /// Maps `count` pages in a row from `address`. A null list, or an entry of 0, unmaps.
    ///
    /// # Errors
    ///
    /// [`Failed::Refused`] for a bad argument, [`Failed::Windows`] when Windows refuses a step.
    pub fn map_row(
        &mut self,
        address: usize,
        count: usize,
        numbers: Option<&[u32]>,
    ) -> Result<(), Failed> {
        self.0.map_row(address, count, numbers)
    }

    /// Maps one page at each of `addresses`. A null list, or an entry of 0, unmaps.
    ///
    /// # Errors
    ///
    /// As [`PageTester::map_row`].
    pub fn map_scatter(
        &mut self,
        addresses: &[usize],
        numbers: Option<&[u32]>,
    ) -> Result<(), Failed> {
        self.0.map_scatter(addresses, numbers)
    }

    /// Unmaps the pages in a range of a reservation, as `VirtualFree` with `MEM_DECOMMIT` does.
    ///
    /// # Errors
    ///
    /// [`Failed::Refused`] for a range that is not in a reservation, [`Failed::Windows`] when Windows refuses a step.
    pub fn decommit(&mut self, address: usize, size: usize) -> Result<(), Failed> {
        self.0.decommit(address, size)
    }

    /// Releases the reservation at `address`, as `VirtualFree` with `MEM_RELEASE` does.
    ///
    /// # Errors
    ///
    /// [`Failed::Refused`] when `address` is no base or `size` is not 0, [`Failed::Windows`] when Windows refuses a
    /// step.
    pub fn release(&mut self, address: usize, size: usize) -> Result<(), Failed> {
        self.0.release(address, size)
    }
}

/// The size of a page of Windows on x64. `VirtualFree` rounds an address down to it, and `allocate_aligned` rounds a
/// size up.
pub(crate) const WINDOWS_PAGE: usize = 0x1000;

/// `XMemVirtualAlloc`. A reservation of 64 KB pages without commit is one that physical pages can be mapped into. A
/// large-page request gets normal pages on a 2 MB boundary: at address 0 Windows chooses one, and an address off that
/// boundary is refused. Every other request goes to `VirtualAlloc`. Windows gets the program's protection less its
/// graphics access bits. A value that is not understood, or a commit inside a mappable reservation, stops the program.
/// Gives null when the request fails, with the last error set.
///
/// # Safety
///
/// `address` is 0 or a place whose memory the program may change: a commit of memory that is already committed can
/// change its protection.
#[must_use]
pub unsafe extern "system" fn x_mem_virtual_alloc(
    address: usize,
    size: usize,
    allocation_type: u32,
    console_flags: u32,
    protect: u32,
) -> *mut c_void {
    let result = virtual_alloc_request(allocation_type, console_flags, protect)
        .map_err(Failed::Stop)
        .and_then(|request| match request {
            Request::Mappable { top_down, protect } => {
                with_memory(|memory| memory.pages.reserve(address, size, top_down, protect))
                    .map(|base| Ok(with_exposed_provenance_mut(base)))
            }
            // The lock is held across the check and the call, so that no reservation is made between them.
            Request::Plain {
                windows_type,
                windows_protect,
            } => with_memory(|memory| {
                let commits = (windows_type & MEM_COMMIT) != 0;
                if commits && address != 0 {
                    check_commit(&memory.pages, address, size)?;
                }
                // SAFETY: the caller says that the program may change the memory at `address`. A commit in a mappable
                // reservation was stopped above, and Windows refuses to reserve over one.
                Ok(unsafe { os::virtual_alloc(address, size, windows_type, windows_protect) })
            }),
            // At address 0 Windows places the block. At an address, a commit in a mappable reservation stops the
            // program first, and only then is an address off the 2 MB boundary refused.
            Request::Large { windows_protect } => with_memory(|memory| {
                if address == 0 {
                    return Ok(os::allocate_aligned(size, windows_protect));
                }
                check_commit(&memory.pages, address, size)?;
                if !address.is_multiple_of(LARGE_BOUNDARY) {
                    return Err(Failed::Refused);
                }
                // SAFETY: the caller says that the program may change the memory at `address`. A commit in a mappable
                // reservation was stopped above, and Windows refuses to reserve over one.
                Ok(unsafe {
                    os::virtual_alloc(address, size, MEM_COMMIT | MEM_RESERVE, windows_protect)
                })
            }),
        });
    match finish(result, Err(ERROR_INVALID_PARAMETER)) {
        Ok(block) => block,
        Err(code) => {
            os::set_last_error(code);
            null_mut()
        }
    }
}

/// Checks a commit of `size` bytes at `address` against the mappable reservations. A commit that overlaps one is a
/// stop, whatever its alignment. The caller holds the lock of the records across this check and the commit after it.
fn check_commit(pages: &Pages<WindowsOs>, address: usize, size: usize) -> Result<(), Failed> {
    if pages.overlaps_mappable(address, size) {
        return Err(Failed::Stop(Stop {
            function: "XMemVirtualAlloc",
            argument: "address",
            // An address has at most 64 bits here, so nothing is lost.
            value: address as u64,
        }));
    }
    Ok(())
}

/// `XMemAllocatePhysicalPages`: puts the numbers of `*count` new pages in `numbers`, all or none. `*count` stays as it
/// is on success and is set to 0 on failure. Flags that are not in `checks::PAGE_FLAGS` stop the program.
///
/// # Safety
///
/// `count` is null or can be read and written. When `*count` is not above [`SECTION_PAGES`], `numbers` is null or has
/// room for `*count` numbers.
#[must_use]
pub unsafe extern "system" fn x_mem_allocate_physical_pages(
    flags: u32,
    count: *mut usize,
    numbers: *mut usize,
) -> i32 {
    if let Err(refused) = physical_pages_flags(flags) {
        return finish(Err(Failed::Stop(refused)), 0);
    }
    if count.is_null() {
        return finish(Err(Failed::Refused), 0);
    }
    // SAFETY: `count` is not null, so the caller says that it can be read.
    let asked = unsafe { count.read_unaligned() };
    let allocated = if asked > SECTION_PAGES as usize || (asked != 0 && numbers.is_null()) {
        Err(Failed::Refused)
    } else {
        with_memory(|memory| memory.pages.allocate(asked))
    };
    match allocated {
        Ok(allocated) => {
            for (position, number) in allocated.into_iter().enumerate() {
                let entry = numbers.wrapping_add(position);
                // SAFETY: `allocate` gave `asked` numbers, so `position` is below `asked`, and the caller says that
                // `numbers` has room for that many.
                unsafe { entry.write_unaligned(number as usize) };
            }
            1
        }
        Err(failed) => {
            // SAFETY: `count` is not null, so the caller says that it can be written.
            unsafe { count.write_unaligned(0) };
            finish(Err(failed), 0)
        }
    }
}

/// `XMemFreePhysicalPages`: frees the `count` pages whose numbers are in `numbers`, all or none. A page that is mapped
/// keeps its bytes until it is unmapped.
///
/// # Safety
///
/// When `count` is not above [`SECTION_PAGES`], `numbers` is null or holds `count` numbers.
#[must_use]
pub unsafe extern "system" fn x_mem_free_physical_pages(
    count: usize,
    numbers: *const usize,
) -> i32 {
    // SAFETY: the caller says what `read_array` asks for.
    let result = unsafe { read_array(numbers, count) }
        .and_then(|values| page_numbers(&values))
        .and_then(|numbers| with_memory(|memory| memory.pages.free(&numbers)));
    finish(result.map(|()| 1), 0)
}

/// `XMemMapPhysicalPages`: maps the `count` pages in `numbers` in a row from `address`, in one mappable reservation. A
/// null list, or an entry of 0, unmaps. Gives `address`, or null when the call fails, with the last error set.
///
/// # Safety
///
/// When `count` is not above [`SECTION_PAGES`], `numbers` is null or holds `count` numbers. Nothing uses the memory of
/// a page that this call unmaps.
#[must_use]
pub unsafe extern "system" fn x_mem_map_physical_pages(
    address: *mut c_void,
    count: usize,
    numbers: *const usize,
) -> *mut c_void {
    // SAFETY: the caller says what `read_page_list` asks for.
    let result = unsafe { read_page_list(numbers, count) }.and_then(|list| {
        with_memory(|memory| memory.pages.map_row(address.addr(), count, list.as_deref()))
    });
    finish(result.map(|()| address), null_mut())
}

/// `XMemMapPhysicalPagesScatter`: maps page `numbers[i]` at `addresses[i]`, for `count` entries. A null list, or an
/// entry of 0, unmaps. Every entry is checked first, so a refused call changes nothing.
///
/// # Safety
///
/// When `count` is not above [`SECTION_PAGES`], `addresses` is null or holds `count` addresses, and `numbers` is null or
/// holds `count` numbers. Nothing uses the memory of a page that this call unmaps.
#[must_use]
pub unsafe extern "system" fn x_mem_map_physical_pages_scatter(
    addresses: *const *mut c_void,
    count: usize,
    numbers: *const usize,
) -> i32 {
    // SAFETY: the caller says what `read_array` asks for.
    let result = unsafe { read_array(addresses, count) }.and_then(|places| {
        let places: Vec<usize> = places.iter().map(|place| place.addr()).collect();
        // SAFETY: the caller says what `read_page_list` asks for.
        let list = unsafe { read_page_list(numbers, count) }?;
        with_memory(|memory| memory.pages.map_scatter(&places, list.as_deref()))
    });
    finish(result.map(|()| 1), 0)
}

/// The `VirtualFree` of a program. In a mappable reservation, `MEM_DECOMMIT` unmaps the pages of the range, and
/// `MEM_RELEASE` unmaps all of them and releases the reservation. Every other address goes to Windows, and a default
/// block that Windows releases is forgotten. An address inside a mappable reservation is refused with any free type
/// other than `MEM_DECOMMIT` or `MEM_RELEASE`, and `MEM_RELEASE` there is refused with a size that is not 0. Gives 0 on
/// failure, with the last error set: `ERROR_INVALID_PARAMETER` for a refusal.
///
/// # Safety
///
/// Nothing uses the memory that the call frees.
#[must_use]
pub unsafe extern "system" fn virtual_free(
    address: *mut c_void,
    size: usize,
    free_type: u32,
) -> i32 {
    let at = address.addr();
    // The lock is held across the call to Windows, so that the address cannot go to a new block or reservation before
    // the records say that it is gone.
    let result = with_memory(|memory| {
        if memory.pages.owns(at) {
            let done = match free_type {
                MEM_DECOMMIT => memory.pages.decommit(at, size),
                MEM_RELEASE => memory.pages.release(at, size),
                _ => Err(Failed::Refused),
            };
            return done.map(Ok);
        }
        // SAFETY: the address is in no mappable reservation, and the caller says that nothing uses what is freed.
        let freed = unsafe { os::virtual_free(address, size, free_type) };
        if freed.is_ok() && free_type == MEM_RELEASE {
            // A block starts on a page, and Windows releases it for any address in that first page.
            memory.blocks.remove(&(at & !(WINDOWS_PAGE - 1)));
        }
        Ok(freed)
    });
    match finish(result, Err(ERROR_INVALID_PARAMETER)) {
        Ok(()) => 1,
        Err(code) => {
            os::set_last_error(code);
            0
        }
    }
}

/// What a call gives the program. A refusal gives `failure`, with the last error set to `ERROR_INVALID_PARAMETER`. A
/// value that is not understood, or a step that Windows refused half-way through a change, stops the program. The lock
/// of the records must be free.
fn finish<T>(result: Result<T, Failed>, failure: T) -> T {
    match result {
        Ok(value) => value,
        Err(Failed::Refused) => {
            os::set_last_error(ERROR_INVALID_PARAMETER);
            failure
        }
        Err(Failed::Stop(refused)) => stop(&refused.to_string()),
        Err(Failed::Windows(call, code)) => {
            stop(&format!("xmem.dll: {call} failed with error {code}"))
        }
    }
}

/// A copy of the program's array of `count` entries. Refused, with nothing read, for a count above the section, or a
/// null array with entries to read.
///
/// # Safety
///
/// When `count` is not above [`SECTION_PAGES`] and `array` is not null, `array` holds `count` values.
unsafe fn read_array<T: Copy>(array: *const T, count: usize) -> Result<Vec<T>, Failed> {
    if count > SECTION_PAGES as usize || (count != 0 && array.is_null()) {
        return Err(Failed::Refused);
    }
    Ok((0..count)
        .map(|position| {
            let entry = array.wrapping_add(position);
            // SAFETY: `position` is below `count`, which is not above the section, and `array` is not null, so the
            // caller says that the entry holds a value.
            unsafe { entry.read_unaligned() }
        })
        .collect())
}

/// The page list of a map call: `None` for a null list, which unmaps.
///
/// # Safety
///
/// As [`read_array`].
unsafe fn read_page_list(array: *const usize, count: usize) -> Result<Option<Vec<u32>>, Failed> {
    if array.is_null() {
        return Ok(None);
    }
    // SAFETY: the caller says what `read_array` asks for.
    let values = unsafe { read_array(array, count) }?;
    page_numbers(&values).map(Some)
}

/// The page numbers of the records, from the program's `ULONG_PTR` values. A value that does not fit is refused.
fn page_numbers(values: &[usize]) -> Result<Vec<u32>, Failed> {
    values
        .iter()
        .map(|&value| u32::try_from(value).map_err(|_| Failed::Refused))
        .collect()
}
