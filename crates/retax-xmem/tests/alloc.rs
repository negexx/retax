//! The default blocks, the other two functions and the stops, in a process where no hooks are installed.
//!
//! A stop ends the process and the functions are installed once in each process, so each stop case runs this binary
//! again as a child process (`--exact child`).

#![allow(
    clippy::expect_used,
    reason = "helpers are not test functions, so clippy.toml's test allowances miss them; setup failures are test bugs"
)]

use std::env;
use std::ffi::c_void;
use std::mem::size_of;
use std::process::{Command, Output};
use std::ptr::{null_mut, with_exposed_provenance, with_exposed_provenance_mut};
use std::sync::{Mutex, MutexGuard, PoisonError};

use retax_xmem::{
    PAGE, install, x_mem_alloc, x_mem_alloc_default, x_mem_free, x_mem_free_default,
    x_mem_is_tools_mem_available, x_mem_transfer_memory,
};
use windows_sys::Win32::System::Memory::{
    MEM_FREE, MEM_RELEASE, MEMORY_BASIC_INFORMATION, VirtualFree, VirtualQuery,
};

/// The variable that names the case of the `child` test, and makes it do its work.
const CASE_VAR: &str = "RETAX_XMEM_ALLOC_CASE";
/// The code that the stop handler of the child ends it with.
const STOP_CODE: i32 = 9;
/// What the stop handler prints before the message.
const STOPPED: &str = "stopped: ";

/// Held by each test that allocates. A test that frees a block and then looks at its address holds it, so that no
/// other test's block takes the address in between.
static ALLOCATING: Mutex<()> = Mutex::new(());

fn allocating() -> MutexGuard<'static, ()> {
    ALLOCATING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether Windows says that the memory at `address` is free.
fn is_free(address: usize) -> bool {
    let mut info = MEMORY_BASIC_INFORMATION::default();
    // SAFETY: `info` is the structure that `VirtualQuery` fills, and it lives until the call returns. The query reads
    // none of the bytes at `address`, so the address may be free.
    let written = unsafe {
        VirtualQuery(
            with_exposed_provenance(address),
            &raw mut info,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    assert_ne!(written, 0, "VirtualQuery describes the address");
    info.State == MEM_FREE
}

/// Writes every byte of the block and reads the first and the last one back.
fn fill(block: *mut c_void, len: usize) {
    let first = block.cast::<u8>();
    let last = first.wrapping_add(len.saturating_sub(1));
    // SAFETY: `block` was just allocated with room for at least `len` bytes, and nothing else uses it.
    unsafe { first.write_bytes(0x5A, len) };
    // SAFETY: the first byte was written above.
    assert_eq!(unsafe { first.read() }, 0x5A);
    // SAFETY: the last of the `len` bytes was written above.
    assert_eq!(unsafe { last.read() }, 0x5A);
}

#[test]
fn blocks_are_on_page_boundaries_writable_and_released() {
    type Functions = (
        extern "system" fn(usize, u64) -> *mut c_void,
        unsafe extern "system" fn(*mut c_void, u64),
    );
    // Without hooks, XMemAlloc and XMemFree do what the default functions do.
    let pairs: [Functions; 2] = [
        (x_mem_alloc_default, x_mem_free_default),
        (x_mem_alloc, x_mem_free),
    ];
    let _allocating = allocating();
    for (allocate, free) in pairs {
        // Size 0 gives a block of 1 byte.
        for (size, usable) in [(0, 1), (1, 1), (100_000, 100_000)] {
            let block = allocate(size, u64::MAX);
            assert!(!block.is_null(), "size {size}");
            assert_eq!(block.addr() % PAGE, 0, "size {size}");
            fill(block, usable);
            // SAFETY: no hook is installed in this process, so only `x_mem_free_default` gets `block`. `block` is one
            // that `allocate` returned, and no call has freed it.
            unsafe { free(block, 0) };
            assert!(is_free(block.addr()), "size {size}");
        }
    }
}

#[test]
fn two_blocks_are_apart() {
    let _allocating = allocating();
    let first = x_mem_alloc_default(1, 0);
    let second = x_mem_alloc_default(1, 0);
    assert_ne!(first, second);
    // SAFETY: `first` is a block that `x_mem_alloc_default` gave above, and nothing has released it.
    unsafe { x_mem_free_default(first, 0) };
    fill(second, 1);
    // SAFETY: `second` is a block that `x_mem_alloc_default` gave above, and nothing has released it.
    unsafe { x_mem_free_default(second, 0) };
}

#[test]
fn a_size_that_windows_cannot_give_is_null() {
    assert!(x_mem_alloc_default(usize::MAX, 0).is_null());
}

#[test]
fn freeing_null_does_nothing() {
    // SAFETY: null is within the contract, and `x_mem_free_default` ignores it, so nothing is read or released.
    unsafe { x_mem_free_default(null_mut(), 0) };
    // SAFETY: no hook is installed in this process, so null goes only to `x_mem_free_default`, which ignores it.
    unsafe { x_mem_free(null_mut(), u64::MAX) };
}

#[test]
fn transfer_succeeds_and_tools_memory_is_not_available() {
    assert_eq!(x_mem_transfer_memory(u32::MAX, usize::MAX), 1);
    assert_eq!(x_mem_is_tools_mem_available(), 0);
}

fn run_case(case: &str) -> Output {
    Command::new(env::current_exe().expect("the test binary has a path"))
        .args(["--exact", "child", "--nocapture"])
        .env(CASE_VAR, case)
        .output()
        .expect("the child process starts")
}

#[test]
fn a_stop_before_install_prints_and_aborts() {
    let output = run_case("unknown-before-install");
    let stderr = String::from_utf8_lossy(&output.stderr);
    // STATUS_STACK_BUFFER_OVERRUN, the code that `std::process::abort` ends a Windows process with.
    assert_eq!(
        output.status.code(),
        Some(0xC000_0409_u32.cast_signed()),
        "{stderr}"
    );
    assert!(
        stderr.contains("error: xmem.dll XMemFreeDefault: address 0x1234 is not understood"),
        "{stderr}"
    );
}

#[test]
fn freeing_an_address_that_is_no_block_stops_the_program() {
    let output = run_case("unknown");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(STOP_CODE), "{stdout}");
    assert!(
        stdout.contains("stopped: xmem.dll XMemFreeDefault: address 0x1234 is not understood"),
        "{stdout}"
    );
}

#[test]
fn a_release_that_windows_refuses_stops_the_program() {
    let output = run_case("released-twice");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(STOP_CODE), "{stdout}");
    // 487 is ERROR_INVALID_ADDRESS.
    assert!(
        stdout.contains("stopped: xmem.dll XMemFreeDefault: VirtualFree failed with error 487"),
        "{stdout}"
    );
}

fn stop(message: &str) -> ! {
    println!("{STOPPED}{message}");
    std::process::exit(STOP_CODE);
}

/// The work of a child process. It is a test only because the parent runs this binary again with `--exact child`.
/// With no `CASE_VAR` in the environment it does nothing, so a normal run of this file passes it at once.
#[test]
#[allow(clippy::panic, reason = "an unknown case is a bug in this file")]
fn child() {
    let Ok(case) = env::var(CASE_VAR) else {
        return;
    };
    let unknown = with_exposed_provenance_mut::<c_void>(0x1234);
    match case.as_str() {
        "unknown-before-install" => {
            // SAFETY: outside the contract on purpose. `unknown` is no block that `x_mem_alloc_default` gave, so the
            // call stops the program before it releases anything, and nothing reads or writes `unknown`.
            unsafe { x_mem_free_default(unknown, 0) };
        }
        "unknown" => {
            // SAFETY: `install` gets no hooks, so it is given no address to call.
            unsafe { install(None, stop) }.expect("nothing is installed yet");
            // SAFETY: outside the contract on purpose. `install` gave no hooks, so `unknown` goes to
            // `x_mem_free_default`, which stops at it before it reads or releases anything.
            unsafe { x_mem_free(unknown, 0) };
        }
        "released-twice" => {
            // SAFETY: `install` gets no hooks, so it is given no address to call.
            unsafe { install(None, stop) }.expect("nothing is installed yet");
            let block = x_mem_alloc_default(1, 0);
            // SAFETY: `block` is a whole allocation that nothing uses. Releasing it here makes the release by
            // `x_mem_free_default` one that Windows refuses.
            let released = unsafe { VirtualFree(block, 0, MEM_RELEASE) };
            assert_ne!(released, 0, "the block is released");
            // SAFETY: outside the contract on purpose. `block` was released by `VirtualFree` above, which retax does
            // not see, so its record is still held. Nothing is at `block` now, so Windows refuses the second release,
            // and the call stops the program.
            unsafe { x_mem_free_default(block, 0) };
        }
        _ => panic!("unknown case {case}"),
    }
}
