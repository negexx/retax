//! A program whose hooks table has a null free. The loader refuses it before any of its code runs, so it is not started. If
//! it runs anyway, it returns 1.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::{null, null_mut};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::Address;

/// The allocate hook. The program is refused, so the hook is never called.
extern "system" fn allocate(_size: usize, _attributes: u64) -> *mut c_void {
    null_mut()
}

/// The hooks table: the allocate hook, then a null free.
#[allow(
    non_upper_case_globals,
    reason = "the public documentation names the table this way"
)]
#[unsafe(no_mangle)]
#[used]
pub static __XMemAllocationHooks__: [Address; 2] =
    [Address(allocate as *const c_void), Address(null())];

/// Returns 1, which means that the program ran when it must not have.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    1
}
