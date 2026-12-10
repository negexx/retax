//! The console memory library `xmem.dll`, for Windows x64. This crate root holds the constants and the stop handler
//! type that its modules share, and `PageTester`, the test seam of the page records.

#![warn(
    clippy::undocumented_unsafe_blocks,
    clippy::multiple_unsafe_ops_per_block
)]

mod alloc;
mod checks;
mod os;
mod pages;

pub use alloc::{
    install, x_mem_alloc, x_mem_alloc_default, x_mem_free, x_mem_free_default,
    x_mem_is_tools_mem_available, x_mem_transfer_memory,
};
pub use checks::{AllocationHooks, Stop};
pub use pages::Failed;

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
