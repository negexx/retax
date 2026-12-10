//! A program that reads its per-thread data from slot 0 without looking at its index, as an executable may. It checks the
//! data on its main thread, on a thread that it starts and on a thread-pool thread. Like `basic`, it links no C runtime.

#![no_std]
#![no_main]

use core::arch::asm;
use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{null, null_mut, read_volatile, write_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

/// A function that `CreateThread` starts a thread with.
type ThreadStart = unsafe extern "system" fn(*mut c_void) -> u32;
/// A function that a thread-pool thread calls, with the callback instance and the context.
type PoolCallback = unsafe extern "system" fn(*mut c_void, *mut c_void);

// Windows functions from kernel32.dll. Each signature is the one in Microsoft's documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateEventW(
        event_attributes: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> *mut c_void;
    fn SetEvent(event: *mut c_void) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn CreateThread(
        thread_attributes: *const c_void,
        stack_size: usize,
        start_address: ThreadStart,
        parameter: *mut c_void,
        creation_flags: u32,
        thread_id: *mut u32,
    ) -> *mut c_void;
    fn TrySubmitThreadpoolCallback(
        callback: PoolCallback,
        context: *mut c_void,
        environment: *mut c_void,
    ) -> i32;
}

// A pointer in a static. It holds an address, so the linker emits a base relocation for it.
#[repr(transparent)]
struct Pointer(*const u32);
static TARGET: u32 = 0x5EED_5EED;

/// The bytes of zero fill that the directory asks for after the data.
const ZERO_FILL: u32 = 32;

// The per-thread data. The linker places `.tls` first, the `.tls$M` sections next and `.tls$ZZZ` last. So the data runs
// from `TLS_START` up to `TLS_END`, and `TLS_END` itself is not part of it.
#[unsafe(link_section = ".tls")]
#[used]
static mut TLS_START: u8 = 0;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_VALUE: u64 = 0x0123_4567_89AB_CDEF;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_ZERO: u64 = 0;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_POINTER: Pointer = Pointer(&raw const TARGET);
#[unsafe(link_section = ".tls$ZZZ")]
#[used]
static mut TLS_END: u8 = 0;
// The slot of the per-thread data. The loader writes 0 here, since the data is in slot 0. It starts as another value, so
// that a loader that does not write it is seen. The program does not use it to find its data.
#[used]
static mut TLS_INDEX: u32 = u32::MAX;

/// The TLS directory, `IMAGE_TLS_DIRECTORY64`. The loader reads it from the image, and the program never does.
#[repr(C)]
struct TlsDirectory {
    start: *const u8,
    end: *const u8,
    index: *const u32,
    callbacks: *const c_void,
    zero_fill: u32,
    characteristics: u32,
}
// SAFETY: nothing writes the directory once the image is built, so sharing it between threads is sound.
unsafe impl Sync for TlsDirectory {} // read only by the loader

// The linker reads the TLS directory from `_tls_used`, so the name is fixed.
#[allow(
    non_upper_case_globals,
    reason = "the linker sets the TLS directory from this exact name"
)]
#[unsafe(no_mangle)]
#[used]
static _tls_used: TlsDirectory = TlsDirectory {
    start: &raw const TLS_START,
    end: &raw const TLS_END,
    index: &raw const TLS_INDEX,
    callbacks: null(),
    zero_fill: ZERO_FILL,
    characteristics: 0,
};

/// What `start` returns when every check passes.
const PASS: u32 = 0x5107;

/// How long the main thread waits for another thread's checks, in milliseconds.
const WAIT_MS: u32 = 10_000;

/// What `check` found on the thread that `CreateThread` started, and on the thread-pool thread. Each is stored before
/// the thread sets its event.
static STARTED_RESULT: AtomicU32 = AtomicU32::new(0);
static POOL_RESULT: AtomicU32 = AtomicU32::new(0);

// A failing check returns its own code: 1 to 4 on the main thread, 11 to 14 on the started thread and 21 to 24 on the
// pool thread. 5 means that the index is not 0, and 6 that the thread's slot array or its block in slot 0 is null, which
// are 16 and 26 on the other two threads. 10 and 20 mean that the thread could not be started, and 15 and 25 that it did
// not finish in time.
#[unsafe(no_mangle)]
pub extern "system" fn start() -> u32 {
    let block = slot_zero();
    let failed = check(block);
    if failed != 0 {
        return failed;
    }
    // Read volatile, so the compiler cannot use the value that it saw when it built the program.
    // SAFETY: TLS_INDEX is a static of this program, and the loader wrote it before the program ran.
    if unsafe { read_volatile(&raw const TLS_INDEX) } != 0 {
        return 5;
    }
    // The other threads must still find the first value, in blocks of their own.
    // SAFETY: `check` has read the value at this place in this thread's block, and no other thread uses the block.
    unsafe { write_volatile(in_block(block, &raw const TLS_VALUE), 0xAAAA_AAAA_AAAA_AAAA) };

    // SAFETY: no attributes and no name. The event resets itself and starts unset.
    let started = unsafe { CreateEventW(null(), 0, 0, null()) };
    // SAFETY: as above.
    let pooled = unsafe { CreateEventW(null(), 0, 0, null()) };
    if started.is_null() || pooled.is_null() {
        return 10;
    }
    // SAFETY: `started_thread` has the signature that CreateThread takes, and its parameter is the event it sets. A null
    // thread id is allowed.
    let thread = unsafe { CreateThread(null(), 0, started_thread, started, 0, null_mut()) };
    if thread.is_null() {
        return 10;
    }
    // SAFETY: `started` is the open event.
    if unsafe { WaitForSingleObject(started, WAIT_MS) } != 0 {
        return 15;
    }
    let failed = STARTED_RESULT.load(Ordering::SeqCst);
    if failed != 0 {
        return failed.wrapping_add(10);
    }
    // SAFETY: `pool_callback` has the signature of a simple callback, and its context is the event it sets. A null
    // environment selects the default pool.
    if unsafe { TrySubmitThreadpoolCallback(pool_callback, pooled, null_mut()) } == 0 {
        return 20;
    }
    // SAFETY: `pooled` is the open event.
    if unsafe { WaitForSingleObject(pooled, WAIT_MS) } != 0 {
        return 25;
    }
    let failed = POOL_RESULT.load(Ordering::SeqCst);
    if failed != 0 {
        return failed.wrapping_add(20);
    }
    PASS
}

/// This thread's block in slot 0: the first entry of the TLS array that the TEB names. It is null if the TEB's array is
/// null, or if the entry is.
fn slot_zero() -> *mut u8 {
    let array: *const *mut u8;
    // SAFETY: the mov reads this thread's TLS array pointer from the TEB, at gs:[0x58]. It writes no memory and leaves
    // the flags alone.
    unsafe {
        asm!(
            "mov {}, gs:[0x58]",
            out(reg) array,
            options(nostack, readonly, preserves_flags),
        );
    }
    if array.is_null() {
        return null_mut();
    }
    // SAFETY: the array is not null, and this program has per-thread data, so the array has an entry for slot 0.
    unsafe { read_volatile(array) }
}

/// The address in `block` of the item at `template` in the image.
fn in_block<T>(block: *mut u8, template: *const T) -> *mut T {
    block
        .wrapping_add((template as usize).wrapping_sub(&raw const TLS_START as usize))
        .cast()
}

/// Checks that `block` holds the first value of the per-thread data. Returns 0, or the number of the first check that
/// fails: 1 the value, 2 the zero, 3 the pointer into the program, 4 the zero fill, and 6 that `block` is null.
fn check(block: *mut u8) -> u32 {
    if block.is_null() {
        return 6;
    }
    // SAFETY: `block` is not null, and it is the calling thread's block in slot 0. Each read is of an aligned field inside
    // it.
    if unsafe { read_volatile(in_block(block, &raw const TLS_VALUE)) } != 0x0123_4567_89AB_CDEF {
        return 1;
    }
    // SAFETY: as above.
    if unsafe { read_volatile(in_block(block, &raw const TLS_ZERO)) } != 0 {
        return 2;
    }
    // SAFETY: as above.
    if unsafe { read_volatile(in_block(block, &raw const TLS_POINTER)) }.0 != &raw const TARGET {
        return 3;
    }
    let fill = in_block(block, &raw const TLS_END);
    for at in 0..ZERO_FILL as usize {
        // SAFETY: the zero fill follows the data in the block, so these bytes are inside it.
        if unsafe { read_volatile(fill.wrapping_add(at)) } != 0 {
            return 4;
        }
    }
    0
}

/// The thread that `start` creates. `event` is the event that it sets when its checks are done.
unsafe extern "system" fn started_thread(event: *mut c_void) -> u32 {
    STARTED_RESULT.store(check(slot_zero()), Ordering::SeqCst);
    // SAFETY: `event` is the open event that `start` passed.
    unsafe { SetEvent(event) };
    0
}

/// The callback that a thread-pool thread runs. `event` is the event that it sets when its checks are done.
unsafe extern "system" fn pool_callback(_instance: *mut c_void, event: *mut c_void) {
    POOL_RESULT.store(check(slot_zero()), Ordering::SeqCst);
    // SAFETY: `event` is the open event that `start` passed.
    unsafe { SetEvent(event) };
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
