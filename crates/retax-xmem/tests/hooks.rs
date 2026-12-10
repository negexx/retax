//! With installed hooks, `XMemAlloc` and `XMemFree` reach the program's functions with the same arguments. The
//! functions are installed once in each process, so this file has one test.

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

use retax_xmem::{
    AllocationHooks, install, x_mem_alloc, x_mem_alloc_default, x_mem_free, x_mem_free_default,
};

/// The arguments of each call that a hook got.
type Calls = Mutex<Vec<(usize, u64)>>;

static ALLOCATED: Calls = Mutex::new(Vec::new());
static FREED: Calls = Mutex::new(Vec::new());
/// The addresses of the blocks that the allocate hook returned.
static HANDED_OUT: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn record(calls: &Calls, first: usize, attributes: u64) {
    calls
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push((first, attributes));
}

fn recorded(calls: &Calls) -> Vec<(usize, u64)> {
    calls.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn handed_out() -> Vec<usize> {
    HANDED_OUT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The program's allocate hook. It calls `XMemAllocDefault`, as a program's hook normally does.
extern "system" fn allocate(size: usize, attributes: u64) -> *mut c_void {
    record(&ALLOCATED, size, attributes);
    let block = x_mem_alloc_default(size, attributes);
    HANDED_OUT
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(block.addr());
    block
}

/// The program's free hook.
extern "system" fn free(address: *mut c_void, attributes: u64) {
    record(&FREED, address.expose_provenance(), attributes);
    // SAFETY: this test calls `x_mem_free` only with null or a block that the allocate hook gave and nothing has
    // released, so `address` is within the contract that `x_mem_free` states for its hook.
    unsafe { x_mem_free_default(address, attributes) };
}

fn no_stop(message: &str) -> ! {
    // A panic here ends the test process, with the message on stderr.
    unreachable!("nothing stops in this test: {message}")
}

#[test]
fn x_mem_alloc_and_x_mem_free_reach_the_hooks_with_the_same_arguments() {
    let hooks = AllocationHooks {
        allocate: allocate as *const () as usize,
        free: free as *const () as usize,
    };
    // SAFETY: `hooks` holds the addresses of `allocate` and `free`, which have the signatures of `XMemAlloc` and
    // `XMemFree` and are part of this test binary.
    unsafe { install(Some(hooks), no_stop) }.expect("nothing is installed yet");
    // SAFETY: `install` gets no hooks, so it is given no address to call.
    let again = unsafe { install(None, no_stop) };
    assert!(again.is_err(), "the functions are installed once");

    let attributes = 0x5678_0000_0000_0042;
    let block = x_mem_alloc(0x1234, attributes);
    assert!(!block.is_null());
    assert_eq!(recorded(&ALLOCATED), [(0x1234, attributes)]);
    // `XMemAlloc` gives the block that the hook returned, and no other.
    assert_eq!(handed_out(), [block.addr()]);

    // SAFETY: `block` is the block that the allocate hook returned, and the free hook passes it to
    // `x_mem_free_default`, which accepts a block that it allocated.
    unsafe { x_mem_free(block, attributes) };
    assert_eq!(recorded(&FREED), [(block.addr(), attributes)]);

    // A null address goes to the hook too, and the default functions go to no hook.
    // SAFETY: the free hook passes null to `x_mem_free_default`, which ignores it.
    unsafe { x_mem_free(std::ptr::null_mut(), 7) };
    assert_eq!(recorded(&FREED), [(block.addr(), attributes), (0, 7)]);
    let direct = x_mem_alloc_default(1, 0);
    // SAFETY: `direct` is a block that `x_mem_alloc_default` gave above, and nothing has released it.
    unsafe { x_mem_free_default(direct, 0) };
    assert_eq!(recorded(&ALLOCATED), [(0x1234, attributes)]);
    assert_eq!(recorded(&FREED).len(), 2);
}
