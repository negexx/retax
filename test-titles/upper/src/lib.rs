//! The upper test DLL, `retax_test_upper.dll`. It imports the lower DLL, so the lower DLL must start before it, and it
//! answers an import by name, an import by ordinal and a call that gives it a frame of its own. Like `basic`, it links no
//! C runtime.

#![no_std]

use core::ffi::c_void;
use core::panic::PanicInfo;
use core::ptr::{null_mut, read_volatile};
use core::sync::atomic::{AtomicU32, Ordering};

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

// The lower test DLL, which the loader finds beside this one. These are the signatures it exports.
#[link(name = "retax_test_lower", kind = "raw-dylib")]
unsafe extern "system" {
    fn lower_value() -> u32;
    fn lower_next_sequence() -> u32;
    fn lower_log_push(thread_id: u32, routine: u32, reason: u32);
}

/// `STD_OUTPUT_HANDLE`, which is -11 as the `u32` that `GetStdHandle` takes.
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;

/// The reasons that Windows and the loader pass to a start routine.
const DLL_PROCESS_DETACH: u32 = 0;
const DLL_PROCESS_ATTACH: u32 = 1;
const DLL_THREAD_ATTACH: u32 = 2;
const DLL_THREAD_DETACH: u32 = 3;

/// The routine id of this DLL's start routine in the lower DLL's log. The lower DLL's own routines use 1 and 2, and the
/// test binary uses 99 for its own callback.
const ENTRY_ROUTINE: u32 = 3;

/// The sequence number that the start routine took from the lower DLL. It is 0 until the process start.
static SEQUENCE: AtomicU32 = AtomicU32::new(0);

// A pointer in a static. It holds an address, so the linker emits a base relocation for it, and the DLL needs the
// relocation to run anywhere but at its preferred base. `upper_sequence` reads the number through it.
#[repr(transparent)]
struct Pointer(*const AtomicU32);
// SAFETY: the loader writes the pointer before the DLL runs, and the DLL only reads it.
unsafe impl Sync for Pointer {}
static SEQUENCE_POINTER: Pointer = Pointer(&raw const SEQUENCE);

/// The lower DLL's value plus one.
#[unsafe(no_mangle)]
pub extern "system" fn upper_named() -> u32 {
    // SAFETY: lower_value takes no arguments and reads nothing. The lower DLL was started first, because this DLL
    // imports it.
    unsafe { lower_value() }.wrapping_add(1)
}

/// The function that the export table gives ordinal 2 and no name. The link argument in `build.rs` does that.
#[unsafe(no_mangle)]
pub extern "system" fn upper_by_ordinal() -> u32 {
    0x0D02
}

/// The sequence number that this DLL took from the lower DLL when it started.
#[unsafe(no_mangle)]
pub extern "system" fn upper_sequence() -> u32 {
    // Volatile read, so the compiler cannot fold in the address it knows and the read goes through the stored pointer.
    // SAFETY: SEQUENCE_POINTER is a static of this DLL, and the read is of its eight bytes.
    let pointer = unsafe { read_volatile(&raw const SEQUENCE_POINTER) }.0;
    // SAFETY: the pointer was relocated with the image, so it holds the address of SEQUENCE, which lives as long as the
    // DLL.
    unsafe { &*pointer }.load(Ordering::SeqCst)
}

/// Calls `f` and returns what it returns. The call keeps a frame of this function on the stack while `f` runs, so a
/// stack walk that starts inside `f` passes through this DLL.
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "system" fn upper_call(f: extern "system" fn() -> u32) -> u32 {
    // `black_box` uses the result after the call, so the call cannot become a jump that drops this frame.
    core::hint::black_box(f())
}

/// The start routine, which is the DLL's entry point. Windows and the loader call it with the DLL's base, a reason and a
/// reserved pointer. The start of the process prints a line and takes a sequence number from the lower DLL, the end of
/// the process prints a line, and the start and the end of a thread go in the lower DLL's log.
#[unsafe(no_mangle)]
extern "system" fn dll_start(_module: *mut c_void, reason: u32, _reserved: *mut c_void) -> i32 {
    match reason {
        DLL_PROCESS_ATTACH => {
            print(b"retax_test_upper: start\n");
            // SAFETY: lower_next_sequence takes no arguments. The lower DLL was started first, because this DLL
            // imports it.
            SEQUENCE.store(unsafe { lower_next_sequence() }, Ordering::SeqCst);
        }
        DLL_PROCESS_DETACH => print(b"retax_test_upper: stop\n"),
        DLL_THREAD_ATTACH | DLL_THREAD_DETACH => {
            // SAFETY: GetCurrentThreadId takes no arguments and reads only the calling thread's id.
            let thread = unsafe { GetCurrentThreadId() };
            // SAFETY: lower_log_push takes three numbers and appends them to the lower DLL's log. The lower DLL is
            // still mapped, because it was started before this DLL and is stopped after it.
            unsafe { lower_log_push(thread, ENTRY_ROUTINE, reason) };
        }
        _ => {}
    }
    1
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

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
