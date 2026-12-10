//! A program whose allocate hook points at data in its own image, not at code. The loader refuses it before any of its code
//! runs, so it is not started. If it runs anyway, it returns 1.

#![no_std]
#![no_main]

use core::ffi::c_void;

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::Address;

/// Data in the program's image. The allocate hook points at it.
static DATA: u64 = 0x0DA7_A000;

/// The free hook. The program is refused, so the hook is never called.
extern "system" fn release(_address: *mut c_void, _attributes: u64) {}

/// The hooks table: the address of `DATA`, then the free hook.
#[allow(
    non_upper_case_globals,
    reason = "the public documentation names the table this way"
)]
#[unsafe(no_mangle)]
#[used]
pub static __XMemAllocationHooks__: [Address; 2] = [
    Address((&raw const DATA).cast()),
    Address(release as *const c_void),
];

/// Returns 1, which means that the program ran when it must not have.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    1
}
