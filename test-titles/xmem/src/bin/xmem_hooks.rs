//! A program that exports the allocation hooks, and checks that `XMemAlloc` and `XMemFree` call them with the arguments the
//! program gave. It makes the same two calls again through `retax_test_xmem.dll`, which calls the same functions, and checks
//! that the hooks saw the same arguments. Every check passes, so the program returns `PASS`.

#![no_std]
#![no_main]

use core::ffi::c_void;
use core::ptr::without_provenance_mut;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

#[path = "../common.rs"]
#[allow(dead_code, reason = "each program uses only part of the shared module")]
mod common;

use common::{Address, PASS, XMemAlloc, XMemFree};

// The two functions of the DLL beside this program. Each calls the same console function as this program does.
#[link(name = "retax_test_xmem", kind = "raw-dylib")]
unsafe extern "system" {
    fn xmem_dll_alloc(size: usize, attributes: u64) -> *mut c_void;
    fn xmem_dll_free(address: *mut c_void, attributes: u64);
}

/// The size and the attributes that every call passes.
const SIZE: usize = 0x1234;
const ATTRIBUTES: u64 = 0x5678_0000_0000_0042;
/// The block that the allocation hook returns. Nothing reads memory through it, because the hook allocates nothing.
const BLOCK: usize = 0x1_0000;

/// How many times the allocation hook ran, and the arguments of its last call.
static ALLOCATIONS: AtomicU32 = AtomicU32::new(0);
static ALLOCATION_SIZE: AtomicUsize = AtomicUsize::new(0);
static ALLOCATION_ATTRIBUTES: AtomicU64 = AtomicU64::new(0);
/// How many times the free hook ran, and the arguments of its last call.
static FREES: AtomicU32 = AtomicU32::new(0);
static FREE_ADDRESS: AtomicUsize = AtomicUsize::new(0);
static FREE_ATTRIBUTES: AtomicU64 = AtomicU64::new(0);

/// The allocation hook. It records its arguments and returns `BLOCK`.
extern "system" fn record_allocation(size: usize, attributes: u64) -> *mut c_void {
    ALLOCATION_SIZE.store(size, Ordering::SeqCst);
    ALLOCATION_ATTRIBUTES.store(attributes, Ordering::SeqCst);
    ALLOCATIONS.fetch_add(1, Ordering::SeqCst);
    without_provenance_mut(BLOCK)
}

/// The free hook. It records its arguments.
extern "system" fn record_free(address: *mut c_void, attributes: u64) {
    FREE_ADDRESS.store(address.addr(), Ordering::SeqCst);
    FREE_ATTRIBUTES.store(attributes, Ordering::SeqCst);
    FREES.fetch_add(1, Ordering::SeqCst);
}

/// The hooks table: the allocate hook, then the free hook.
#[allow(
    non_upper_case_globals,
    reason = "the public documentation names the table this way"
)]
#[unsafe(no_mangle)]
#[used]
pub static __XMemAllocationHooks__: [Address; 2] = [
    Address(record_allocation as *const c_void),
    Address(record_free as *const c_void),
];

/// Whether the allocation hook has run `calls` times in all, and its last call had this program's size and attributes.
fn allocation_seen(calls: u32) -> bool {
    ALLOCATIONS.load(Ordering::SeqCst) == calls
        && ALLOCATION_SIZE.load(Ordering::SeqCst) == SIZE
        && ALLOCATION_ATTRIBUTES.load(Ordering::SeqCst) == ATTRIBUTES
}

/// Whether the free hook has run `calls` times in all, and its last call had the block and this program's attributes.
fn free_seen(calls: u32) -> bool {
    FREES.load(Ordering::SeqCst) == calls
        && FREE_ADDRESS.load(Ordering::SeqCst) == BLOCK
        && FREE_ATTRIBUTES.load(Ordering::SeqCst) == ATTRIBUTES
}

/// The checks run in order, and a failing check returns its number.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    // Check 1: from this program, XMemAlloc calls the allocation hook and returns what the hook returns.
    // SAFETY: XMemAlloc takes a size and attributes. The hook it calls is in this program and touches no memory.
    let block = unsafe { XMemAlloc(SIZE, ATTRIBUTES) };
    if block.addr() != BLOCK || !allocation_seen(1) {
        return 1;
    }
    // Check 2: XMemFree calls the free hook with the block and the attributes.
    // SAFETY: XMemFree takes the block and attributes. The hook it calls only records them.
    unsafe { XMemFree(block, ATTRIBUTES) };
    if !free_seen(1) {
        return 2;
    }
    // Check 3: the DLL's allocation reaches the allocation hook with the same arguments.
    // SAFETY: xmem_dll_alloc takes a size and attributes, as XMemAlloc does. It is in the DLL beside this program.
    let dll_block = unsafe { xmem_dll_alloc(SIZE, ATTRIBUTES) };
    if dll_block.addr() != BLOCK || !allocation_seen(2) {
        return 3;
    }
    // Check 4: the DLL's free reaches the free hook with the same arguments.
    // SAFETY: xmem_dll_free takes the block and attributes, as XMemFree does.
    unsafe { xmem_dll_free(dll_block, ATTRIBUTES) };
    if !free_seen(2) {
        return 4;
    }
    PASS
}
