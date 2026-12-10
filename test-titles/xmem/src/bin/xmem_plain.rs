//! A program with no hooks table, so `XMemAlloc` and `XMemFree` do what the default functions do. It checks the default
//! blocks, the same blocks through `XMemAlloc` and `XMemFree`, and the two functions that need no memory. It returns `PASS`,
//! or the number of its first failed check. The variable `RETAX_TEST_XMEM_CASE` names a case. No case exists yet, so a set
//! variable returns `UNKNOWN_CASE`.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::{null_mut, read_volatile, write_volatile};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::{
    PASS, XMemAlloc, XMemAllocDefault, XMemFree, XMemFreeDefault, XMemIsToolsMemAvailable,
    XMemTransferMemory,
};

// A Windows function from kernel32.dll. The signature is the one in Microsoft's documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
}

/// The variable that names a case.
const CASE_VARIABLE: &[u8] = b"RETAX_TEST_XMEM_CASE";
/// The code that `start` returns when the variable names a case that this program does not have.
const UNKNOWN_CASE: u32 = 0x0BAD;
/// Every block starts on a multiple of this.
const BOUNDARY: usize = 0x1_0000;
/// The byte that each block is filled with before it is read back.
const FILL: u8 = 0xA5;

/// An allocation function, such as `XMemAllocDefault`, as `check_blocks` calls it.
type Allocate = unsafe extern "system" fn(usize, u64) -> *mut c_void;
/// A free function, such as `XMemFreeDefault`, as `check_blocks` calls it.
type Free = unsafe extern "system" fn(*mut c_void, u64);

/// Whether `RETAX_TEST_XMEM_CASE` is set. A call with a null buffer and size 0 gives back the size that the value needs,
/// which is 0 when the variable is not set, and it writes nothing.
fn case_is_set() -> bool {
    let mut name = [0u16; 32];
    for (slot, byte) in name.iter_mut().zip(CASE_VARIABLE) {
        *slot = u16::from(*byte);
    }
    // SAFETY: `name` holds the variable's name and ends in a zero, as the call needs. The null buffer of size 0 asks only
    // for the size, so the call writes nothing.
    unsafe { GetEnvironmentVariableW(name.as_ptr(), null_mut(), 0) != 0 }
}

/// Whether `block` is non-null, on a multiple of `BOUNDARY`, and holds the bytes written to it. A block of size 0 holds
/// one byte. The bytes are written and read with volatile accesses, so the loops are not turned into a call to `memset`,
/// which this no-CRT link does not provide.
fn block_works(block: *mut c_void, size: usize) -> bool {
    if block.is_null() || !block.addr().is_multiple_of(BOUNDARY) {
        return false;
    }
    let bytes = block.cast::<u8>();
    let len = size.max(1);
    for offset in 0..len {
        // SAFETY: `offset` is below `len`, and the block holds at least `len` bytes.
        unsafe { write_volatile(bytes.wrapping_add(offset), FILL) };
    }
    for offset in 0..len {
        // SAFETY: as for the write above.
        if unsafe { read_volatile(bytes.wrapping_add(offset)) } != FILL {
            return false;
        }
    }
    true
}

/// Checks the blocks that `allocate` gives. A block of 0 bytes and one of 100 bytes must work, and `free` must ignore null.
fn check_blocks(allocate: Allocate, free: Free) -> bool {
    // SAFETY: `allocate` is one of the allocation functions, which take a size and attributes and read no memory.
    let empty = unsafe { allocate(0, 0) };
    // SAFETY: as above.
    let hundred = unsafe { allocate(100, 0) };
    let works = block_works(empty, 0) && block_works(hundred, 100);
    // SAFETY: `free` ignores null, and each block above was given by `allocate` and is freed once here.
    unsafe {
        free(null_mut(), 0);
        free(empty, 0);
        free(hundred, 0);
    }
    works
}

/// Whether the transfer succeeds and the tools memory is not available.
fn check_transfer_and_tools() -> bool {
    // SAFETY: XMemTransferMemory takes a type and a size and reads no memory. Its arguments do not matter here.
    let transferred = unsafe { XMemTransferMemory(0, BOUNDARY) } != 0;
    // SAFETY: XMemIsToolsMemAvailable takes no arguments.
    let tools = unsafe { XMemIsToolsMemAvailable() };
    transferred && tools == 0
}

/// The checks run in order, and a failing check returns its number. A set `RETAX_TEST_XMEM_CASE` asks for a case, and no
/// case exists yet.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    if case_is_set() {
        return UNKNOWN_CASE;
    }
    // Check 1: the default functions.
    if !check_blocks(XMemAllocDefault, XMemFreeDefault) {
        return 1;
    }
    // Check 2: the same through XMemAlloc and XMemFree.
    if !check_blocks(XMemAlloc, XMemFree) {
        return 2;
    }
    // Check 3: the transfer and the tools.
    if !check_transfer_and_tools() {
        return 3;
    }
    PASS
}
