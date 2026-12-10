//! The console memory library `xmem.dll`, for Windows x64. This crate root holds the constants and the stop handler
//! type that its modules share.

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
