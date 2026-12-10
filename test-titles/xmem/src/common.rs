//! What the `xmem` programs share: the functions of `xmem.dll` that they import, the type of the hooks table that the hooks
//! programs export, the code that a program returns when every check passes, and the panic handler. Each program includes
//! this file as a module and uses only part of it.

use core::ffi::c_void;
use core::panic::PanicInfo;

/// The code that `start` returns when every check of a program passes. A failing check returns its own number instead.
pub const PASS: u32 = 0x600D;

// The console memory library, `xmem.dll`. The signatures are those of the public documentation, except that of
// `XMemTransferMemory`, which comes from a public sample.
#[link(name = "xmem", kind = "raw-dylib")]
unsafe extern "system" {
    pub fn XMemAlloc(size: usize, attributes: u64) -> *mut c_void;
    pub fn XMemFree(address: *mut c_void, attributes: u64);
    pub fn XMemAllocDefault(size: usize, attributes: u64) -> *mut c_void;
    pub fn XMemFreeDefault(address: *mut c_void, attributes: u64);
    pub fn XMemTransferMemory(transfer_type: u32, size: usize) -> i32;
    pub fn XMemIsToolsMemAvailable() -> i32;
}

/// One entry of a hooks table: the address of a function, of data in the program, or null. The linker fills the table
/// in, so each entry is a pointer and not a number.
#[repr(transparent)]
pub struct Address(pub *const c_void);
// SAFETY: nothing writes the table while the program runs, so sharing it between threads is sound.
unsafe impl Sync for Address {}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
