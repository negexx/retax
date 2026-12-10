//! The Windows calls of the console memory functions.

use std::ffi::c_void;
use std::ptr::null;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

/// A new block of `size` bytes of zeroed, read-write memory, which starts on the allocation granularity of Windows,
/// 64 KB. Gives null if Windows refuses, as it does for a size of 0 or one that does not fit in memory.
pub(crate) fn allocate_block(size: usize) -> *mut c_void {
    // SAFETY: a null address lets Windows choose the place, so the call reserves and commits memory that nothing uses
    // yet and changes no other memory. Windows judges the size and returns null if it cannot give it.
    unsafe { VirtualAlloc(null(), size, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }
}

/// Gives a block of `allocate_block` back to Windows. The error is the Windows error code.
///
/// # Safety
///
/// `address` is one that `allocate_block` returned and that has not been given back here, and nothing in retax uses
/// the block any more. Memory that other code allocated must not be at `address`.
pub(crate) unsafe fn release_block(address: usize) -> Result<(), u32> {
    let block = std::ptr::with_exposed_provenance_mut(address);
    // SAFETY: the caller says that `address` is a block of `allocate_block`. MEM_RELEASE with a size of zero releases
    // the whole allocation that starts there, and Windows refuses an address that starts none.
    let released = unsafe { VirtualFree(block, 0, MEM_RELEASE) };
    if released == 0 {
        // SAFETY: GetLastError takes no arguments and reads only this thread's last-error value, which the failed
        // call set.
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}
