//! The lower test DLL, `retax_test_lower.dll`. The DLL above it imports it. It has per-thread data, a thread routine (a
//! TLS callback) and a start routine that each print a line, a counter that both DLLs take numbers from, and a log that
//! its own routines and the routines of the DLL above it append to. Like `basic`, it links no C runtime.

#![no_std]

use core::arch::asm;
use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{null_mut, read_volatile, with_exposed_provenance};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

// Windows functions from kernel32.dll. Each signature is the one in Microsoft's documentation of the function.
#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn GetStdHandle(std_handle: u32) -> *mut c_void;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const u8,
        number_of_bytes_to_write: u32,
        number_of_bytes_written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetCurrentThreadId() -> u32;
}

// The linker defines this symbol at the start of the image, so its address is the address the image was loaded at.
#[allow(non_upper_case_globals, reason = "linker-defined name")]
unsafe extern "C" {
    static __ImageBase: u8;
}

/// `STD_OUTPUT_HANDLE`, which is -11 as the `u32` that `GetStdHandle` takes.
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;

/// The reasons that Windows and the loader pass to a start routine and to a TLS callback.
const DLL_PROCESS_DETACH: u32 = 0;
const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

/// The routine ids in the log: this DLL's TLS callback and its start routine. The DLL above uses 3, and the test binary
/// uses 99 for its own callback.
const TLS_ROUTINE: u32 = 1;
const ENTRY_ROUTINE: u32 = 2;

// A pointer in a static. It holds an address, so the linker emits a base relocation for it.
#[repr(transparent)]
struct Pointer(*const u32);
// SAFETY: the loader writes the pointer before the DLL runs, and the DLL only reads it.
unsafe impl Sync for Pointer {}
static TARGET: u32 = 0x5EED_5EED;
static POINTER: Pointer = Pointer(&raw const TARGET);

// The per-thread data. The linker places `.tls` first, the `.tls$M` sections next and `.tls$ZZZ` last. So the data runs
// from `TLS_START` up to `TLS_END`, and `TLS_END` itself is not part of it.
#[unsafe(link_section = ".tls")]
#[used]
static mut TLS_START: u8 = 0;
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_VALUE: u64 = 0x7E57_DA7A_0000_0001;
// This copy of the pointer holds an address too, so the per-thread data needs a base relocation as well.
#[unsafe(link_section = ".tls$M")]
#[used]
static mut TLS_POINTER: Pointer = Pointer(&raw const TARGET);
#[unsafe(link_section = ".tls$ZZZ")]
#[used]
static mut TLS_END: u8 = 0;
// The slot that Windows gives this DLL's per-thread data. Windows, or the loader, writes it here before the DLL runs.
#[used]
static mut TLS_INDEX: u32 = 0;

/// A TLS callback. Windows, and the loader for a DLL it maps itself, call it with a module, a reason and a reserved
/// pointer.
type TlsCallback = unsafe extern "system" fn(*mut c_void, u32, *mut c_void);

/// The TLS directory, `IMAGE_TLS_DIRECTORY64`. Windows and the loader read it from the image, and the DLL never does.
#[repr(C)]
struct TlsDirectory {
    start: *const u8,
    end: *const u8,
    index: *const u32,
    callbacks: *const TlsCallback,
    zero_fill: u32,
    characteristics: u32,
}
// SAFETY: nothing writes the directory once the image is built, so sharing it between threads is sound.
unsafe impl Sync for TlsDirectory {} // read only by Windows and the loader

// The linker gathers the `.CRT$XL*` sections in order. This array is one callback, then the zero that ends it.
#[unsafe(link_section = ".CRT$XLB")]
#[used]
static TLS_CALLBACK: TlsCallback = on_tls_event;
#[unsafe(link_section = ".CRT$XLZ")]
#[used]
static TLS_CALLBACKS_END: usize = 0;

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
    callbacks: &raw const TLS_CALLBACK,
    zero_fill: 0,
    characteristics: 0,
};

/// How many entries the log holds. Later entries are dropped.
const LOG_CAPACITY: usize = 64;

/// One entry of the log: the thread, the routine and the reason of a call.
struct Entry {
    thread: AtomicU32,
    routine: AtomicU32,
    reason: AtomicU32,
    /// Set after the three fields above, so a reader never takes an entry that is half written.
    written: AtomicBool,
}

impl Entry {
    const fn new() -> Self {
        Self {
            thread: AtomicU32::new(0),
            routine: AtomicU32::new(0),
            reason: AtomicU32::new(0),
            written: AtomicBool::new(false),
        }
    }
}

/// The log. A push takes the next slot, so the position in the log is the order of the pushes.
static LOG: [Entry; LOG_CAPACITY] = [const { Entry::new() }; LOG_CAPACITY];
/// The slot that the next push takes. It can run past `LOG_CAPACITY`, and the pushes after the end are dropped.
static LOG_NEXT: AtomicUsize = AtomicUsize::new(0);
/// The last number that `next_sequence` gave.
static SEQUENCE: AtomicU32 = AtomicU32::new(0);

/// The value that the DLL above adds one to.
#[unsafe(no_mangle)]
pub extern "system" fn lower_value() -> u32 {
    0x10E5
}

/// The next number from the counter that this DLL and the DLL above take their sequence numbers from.
#[unsafe(no_mangle)]
pub extern "system" fn lower_next_sequence() -> u32 {
    next_sequence()
}

/// The address of this thread's copy of the per-thread value.
#[unsafe(no_mangle)]
pub extern "system" fn lower_tls_address() -> usize {
    tls(&raw const TLS_VALUE) as usize
}

/// The per-thread value in this thread's copy. A thread starts with `0x7E57_DA7A_0000_0001`.
#[unsafe(no_mangle)]
pub extern "system" fn lower_tls_value() -> u64 {
    // SAFETY: the copy belongs to this thread, and the read is of an aligned field inside it.
    unsafe { read_volatile(tls(&raw const TLS_VALUE)) }
}

/// 1 if the stored pointers read right and the DLL is not at its preferred base, so they were relocated. The pointers are
/// the one in the DLL's data and the one in this thread's copy of the per-thread data. Otherwise 0. The preferred base is
/// the `ImageBase` in the headers as the loader mapped them. retax maps the headers as the file has them, but Windows'
/// own loader writes the real base there after it relocates, so under `LoadLibrary` this always returns 0.
#[unsafe(no_mangle)]
pub extern "system" fn lower_relocated() -> u32 {
    // Volatile reads, so the compiler cannot fold in the values it knows and the reads go through the image's addresses.
    // SAFETY: POINTER is a static of this DLL, and the read is of its eight bytes.
    let stored = unsafe { read_volatile(&raw const POINTER) }.0;
    // SAFETY: the copy belongs to this thread, and the read is of an aligned field inside it.
    let per_thread = unsafe { read_volatile(tls(&raw const TLS_POINTER)) }.0;
    // The value is read only when the pointer is the expected one.
    let reads_right = stored == &raw const TARGET
        && per_thread == &raw const TARGET
        // SAFETY: `stored` is TARGET's address, so it is valid for a four-byte read.
        && unsafe { *stored } == 0x5EED_5EED;
    let base = own_base();
    u32::from(reads_right && base as u64 != preferred_base(base))
}

/// Copies the log to `out`, in order, and returns how many entries it copied. Each entry is the thread id, the routine
/// and the reason of one call of `lower_log_push`. At most `max` entries are copied, and no entry that is still being
/// written.
///
/// # Safety
///
/// `out` must be valid for writes of `max` entries of three `u32`s each.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn lower_log(out: *mut [u32; 3], max: u32) -> u32 {
    let limit = usize::try_from(max).unwrap_or(usize::MAX);
    let mut count: usize = 0;
    for entry in LOG.iter().take(limit) {
        if !entry.written.load(Ordering::SeqCst) {
            break;
        }
        let copy = [
            entry.thread.load(Ordering::SeqCst),
            entry.routine.load(Ordering::SeqCst),
            entry.reason.load(Ordering::SeqCst),
        ];
        // SAFETY: `count` is below `limit`, which is at most `max`, and the caller promises `max` entries of room.
        unsafe { out.add(count).write(copy) };
        count = count.wrapping_add(1);
    }
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// Appends one entry to the log: the id of the thread, the routine that was called and the reason it was called with.
#[unsafe(no_mangle)]
pub extern "system" fn lower_log_push(thread_id: u32, routine: u32, reason: u32) {
    log_push(thread_id, routine, reason);
}

/// The start routine, which is the DLL's entry point. Windows and the loader call it with the DLL's base, a reason and a
/// reserved pointer. The start of the process prints a line and takes the first sequence number, the end of the process
/// prints a line, and the start and the end of a thread go in the log.
#[unsafe(no_mangle)]
extern "system" fn dll_start(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => {
            print(b"retax_test_lower: start\n");
            next_sequence();
        }
        DLL_PROCESS_DETACH => print(b"retax_test_lower: stop\n"),
        DLL_THREAD_ATTACH | DLL_THREAD_DETACH => {
            log_push(current_thread_id(), ENTRY_ROUTINE, reason);
        }
        _ => {}
    }
    1
}

/// The thread routine. The start and the end of the process print a line each, and the start and the end of a thread go
/// in the log.
extern "system" fn on_tls_event(_module: *mut c_void, reason: u32, _reserved: *mut c_void) {
    match reason {
        DLL_PROCESS_ATTACH => print(b"retax_test_lower: tls start\n"),
        DLL_PROCESS_DETACH => print(b"retax_test_lower: tls stop\n"),
        DLL_THREAD_ATTACH | DLL_THREAD_DETACH => {
            log_push(current_thread_id(), TLS_ROUTINE, reason);
        }
        _ => {}
    }
}

/// The next number of the counter. The first number is 1.
fn next_sequence() -> u32 {
    SEQUENCE.fetch_add(1, Ordering::SeqCst).wrapping_add(1)
}

/// Appends an entry to the log. The slot is taken first, so the entries are in the order of the calls.
fn log_push(thread_id: u32, routine: u32, reason: u32) {
    let slot = LOG_NEXT.fetch_add(1, Ordering::SeqCst);
    if let Some(entry) = LOG.get(slot) {
        entry.thread.store(thread_id, Ordering::SeqCst);
        entry.routine.store(routine, Ordering::SeqCst);
        entry.reason.store(reason, Ordering::SeqCst);
        entry.written.store(true, Ordering::SeqCst);
    }
}

/// The id of the calling thread.
fn current_thread_id() -> u32 {
    // SAFETY: GetCurrentThreadId takes no arguments and reads only the calling thread's id.
    unsafe { GetCurrentThreadId() }
}

/// Writes `text` to the standard output in one call, so a line from one thread is not split by a line from another. A
/// process with no standard output makes the write fail, and nothing is written.
fn print(text: &[u8]) {
    let Ok(length) = u32::try_from(text.len()) else {
        return;
    };
    let mut written: u32 = 0;
    // SAFETY: GetStdHandle takes a constant and reads no memory.
    let handle = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    // SAFETY: `text` is readable for `length` bytes, and `written` is a `u32` that the call writes. A null overlapped
    // pointer is allowed for a handle that was not opened for overlapped I/O, and a bad handle makes the call fail.
    unsafe { WriteFile(handle, text.as_ptr(), length, &raw mut written, null_mut()) };
}

/// The address, in this thread's copy of the per-thread data, of the item at `template` in the image. The item must lie in
/// the DLL's per-thread data, and this thread must have a copy of that data.
fn tls<T>(template: *const T) -> *mut T {
    // The slot is read volatile, so the compiler cannot use a value that it saw when it built the DLL.
    // SAFETY: TLS_INDEX is a static of this DLL, and the read is of its four bytes.
    let index = unsafe { read_volatile(&raw const TLS_INDEX) } as usize;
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
    // SAFETY: Windows, or the loader, wrote this DLL's slot into TLS_INDEX, and Windows gave this thread a block for that
    // slot, so the array has an entry for it.
    let block = unsafe { *array.add(index) };
    block
        .wrapping_add((template as usize).wrapping_sub(&raw const TLS_START as usize))
        .cast()
}

/// The address where Windows, or the loader, mapped this image.
fn own_base() -> usize {
    (&raw const __ImageBase) as usize
}

/// The image base that this DLL's optional header names. Windows maps the image elsewhere when this is taken.
fn preferred_base(base: usize) -> u64 {
    let e_lfanew = read_u32(base.wrapping_add(0x3C));
    // The optional header follows e_lfanew, then the 4-byte PE signature and the 20-byte COFF header. ImageBase is at
    // offset 24 in it.
    let optional_header = base.wrapping_add(e_lfanew as usize).wrapping_add(24);
    read_u64(optional_header.wrapping_add(24))
}

/// Reads a `u32` from the image's headers. The address need not be aligned.
fn read_u32(address: usize) -> u32 {
    // SAFETY: every caller passes an address inside the headers of this mapped image, which stay mapped while it runs.
    unsafe { with_exposed_provenance::<u32>(address).read_unaligned() }
}

/// Reads a `u64` from the image's headers. The address need not be aligned.
fn read_u64(address: usize) -> u64 {
    // SAFETY: as for `read_u32`.
    unsafe { with_exposed_provenance::<u64>(address).read_unaligned() }
}

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
