//! The test DLL `retax_test_xmem.dll`, which sits beside the `xmem` programs. `xmem_dll_alloc` calls `XMemAlloc`, and
//! `xmem_dll_free` calls `XMemFree`. Like the other test DLLs, it links no C runtime.

#![no_std]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::read_volatile;

// The console memory library, `xmem.dll`. Each signature is the one in the public documentation of the function.
#[link(name = "xmem", kind = "raw-dylib")]
unsafe extern "system" {
    fn XMemAlloc(size: usize, attributes: u64) -> *mut c_void;
    fn XMemFree(address: *mut c_void, attributes: u64);
}

/// The DLL's entry point. Windows calls it with the DLL's base, a reason and a reserved pointer. The DLL keeps no state,
/// so it reports success for every reason.
#[unsafe(no_mangle)]
extern "system" fn dll_start(_module: *mut c_void, _reason: u32, _reserved: *mut c_void) -> i32 {
    1
}

/// `XMemAlloc`, as a pointer in a static. `xmem_dll_alloc` reads it with a volatile load, so that the pointer stays in
/// the image and the linker emits a base relocation. The loader refuses an image with none.
static ALLOCATE: unsafe extern "system" fn(usize, u64) -> *mut c_void = XMemAlloc;

/// Allocates a block with `XMemAlloc`, with the same size and attributes, and returns what it returns.
#[unsafe(no_mangle)]
pub extern "system" fn xmem_dll_alloc(size: usize, attributes: u64) -> *mut c_void {
    // SAFETY: `ALLOCATE` is an initialised static that nothing writes.
    let allocate = unsafe { read_volatile(&raw const ALLOCATE) };
    // SAFETY: XMemAlloc takes a size and attributes, and this function passes its own.
    unsafe { allocate(size, attributes) }
}

/// Frees a block with `XMemFree`, with the same address and attributes.
///
/// # Safety
///
/// `address` must be null, or a block that `xmem_dll_alloc` or `XMemAlloc` returned and that has not been freed.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn xmem_dll_free(address: *mut c_void, attributes: u64) {
    // SAFETY: the caller promises that `address` is null or a live block, which is what XMemFree takes.
    unsafe { XMemFree(address, attributes) };
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
